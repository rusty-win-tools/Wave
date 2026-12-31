use crate::{
    audio::{Format, amplitude},
    jobs::Progress,
};
use anyhow::{Result, ensure};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{f32::consts::TAU, sync::Arc};

pub struct Profile {
    pub format: Format,
    pub rms: f32,
    power: Vec<Vec<f32>>,
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub reduction: f32,
    pub sensitivity: f32,
    pub smoothing: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            reduction: 18.,
            sensitivity: 6.,
            smoothing: 2,
        }
    }
}

struct Analyzer {
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

fn size(rate: u32) -> usize {
    (rate as usize / 32).next_power_of_two().clamp(512, 8192)
}

impl Analyzer {
    fn new(rate: u32) -> Self {
        let n = size(rate);
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(n);
        let ifft = planner.plan_fft_inverse(n);
        let scratch_len = fft
            .get_inplace_scratch_len()
            .max(ifft.get_inplace_scratch_len());
        let window = (0..n)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos())
            .collect();
        Self {
            window,
            fft,
            ifft,
            bins: vec![Complex32::default(); n],
            scratch: vec![Complex32::default(); scratch_len],
        }
    }

    fn analyze(&mut self, data: &[f32], channels: usize, ch: usize, start: isize) {
        for (i, bin) in self.bins.iter_mut().enumerate() {
            let frame = (start + i as isize) as usize;
            let sample = if frame < data.len() / channels {
                data[frame * channels + ch]
            } else {
                0.
            };
            *bin = Complex32::new(sample * self.window[i], 0.);
        }
        self.fft
            .process_with_scratch(&mut self.bins, &mut self.scratch);
    }
}

pub fn learn(
    data: &[f32],
    format: Format,
    automatic: bool,
    progress: &Progress,
) -> Result<Profile> {
    progress.begin(if automatic {
        "Finding quiet passages"
    } else {
        "Learning noise print"
    })?;
    let n = size(format.rate);
    let channels = format.channels;
    let frames = data.len() / channels;
    ensure!(
        frames >= n,
        "Select at least {n} frames ({:.0} ms) to measure noise.",
        (n as f32 * 1000. / format.rate as f32).ceil()
    );
    // Spread the observations across the interval, even on a long recording.
    let count = (1 + (frames - n) / (n / 2)).min(2048);
    let mut windows = Vec::with_capacity(count);
    for i in 0..count {
        progress.step(i, count * 2)?;
        let start = (frames - n) * i / (count - 1).max(1);
        let region = &data[start * channels..(start + n) * channels];
        let energy = region.iter().map(|s| s * s).sum::<f32>() / region.len() as f32;
        if energy > 1e-15 {
            windows.push((energy, start));
        }
    }
    ensure!(
        !windows.is_empty(),
        "This region is silent. Select a section of audible background noise."
    );
    if automatic {
        windows.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        windows.truncate(windows.len().div_ceil(6));
    }
    let mut analyzer = Analyzer::new(format.rate);
    let mut power = vec![vec![0.; n / 2 + 1]; channels];
    let mut energy = 0.;
    for (i, &(level, start)) in windows.iter().enumerate() {
        progress.step(windows.len() + i, windows.len() * 2)?;
        energy += level;
        for (ch, noise) in power.iter_mut().enumerate() {
            analyzer.analyze(data, channels, ch, start as isize);
            for (sum, bin) in noise.iter_mut().zip(&analyzer.bins) {
                *sum += bin.norm_sqr() / windows.len() as f32;
            }
        }
    }
    Ok(Profile {
        format,
        rms: (energy / windows.len() as f32).sqrt(),
        power,
    })
}

pub fn reduce(
    data: &mut [f32],
    format: Format,
    profile: &Profile,
    settings: Settings,
    progress: &Progress,
) -> Result<()> {
    ensure!(
        profile.format == format,
        "The sample rate or layout changed. Learn a new noise print."
    );
    progress.begin("Reducing background noise")?;
    let channels = format.channels;
    let frames = data.len() / channels;
    let n = size(format.rate);
    let hop = n / 4;
    let floor = amplitude(-settings.reduction);
    let sensitivity = amplitude(settings.sensitivity).powi(2);
    let mut analyzer = Analyzer::new(format.rate);
    let mut overlap = vec![0.; n];
    let mut power = vec![0.; n / 2 + 1];
    let mut gains = vec![1.; power.len()];
    for (ch, noise) in profile.power.iter().enumerate() {
        overlap.fill(0.);
        gains.fill(1.);
        let mut start = hop as isize - n as isize;
        while start < frames as isize {
            progress.step(ch * frames + start.max(0) as usize, frames * channels)?;
            analyzer.analyze(data, channels, ch, start);
            for (value, freq) in power.iter_mut().zip(&analyzer.bins) {
                *value = freq.norm_sqr();
            }
            // Subtract measured noise power per band. Link neighboring bins and
            // smooth closing gains to avoid isolated, rapidly flickering tones.
            for (k, gain) in gains.iter_mut().enumerate() {
                let band = k.saturating_sub(settings.smoothing)
                    ..(k + settings.smoothing + 1).min(power.len());
                let signal = power[band.clone()].iter().sum::<f32>();
                let threshold = noise[band].iter().sum::<f32>() * sensitivity;
                let target = (1. - threshold / signal.max(1e-20)).max(floor);
                *gain = if start < 0 || target > *gain {
                    target
                } else {
                    *gain * 0.55 + target * 0.45
                };
                analyzer.bins[k] *= *gain;
                if k != 0 && k != n / 2 {
                    analyzer.bins[n - k] *= *gain;
                }
            }
            analyzer
                .ifft
                .process_with_scratch(&mut analyzer.bins, &mut analyzer.scratch);
            // Four overlapping periodic Hann windows squared sum to 3/2.
            // Emit only the hop no future FFT can read; no second clip needed.
            for (i, value) in overlap.iter_mut().enumerate() {
                *value += analyzer.bins[i].re * analyzer.window[i] / (1.5 * n as f32);
            }
            if start >= 0 {
                let offset = start as usize;
                for i in 0..hop.min(frames - offset) {
                    data[(offset + i) * channels + ch] = overlap[i];
                }
            }
            overlap.copy_within(hop.., 0);
            overlap[n - hop..].fill(0.);
            start += hop as isize;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_print_removes_hum_but_preserves_an_unrelated_tone() -> Result<()> {
        let p = Progress::default();
        let format = Format {
            rate: 16_000,
            channels: 1,
        };
        let tone = |i: usize, hz: f32| (i as f32 * TAU * hz / 16_000.).sin();
        let noise: Vec<_> = (0..16_000).map(|i| 0.1 * tone(i, 250.)).collect();
        let profile = learn(&noise, format, false, &p)?;
        let mut mixed: Vec<_> = noise
            .iter()
            .enumerate()
            .map(|(i, v)| v + 0.4 * tone(i, 2000.))
            .collect();
        let original = mixed.clone();
        reduce(&mut mixed, format, &profile, Settings::default(), &p)?;
        let measure =
            |hz| (1024..14_336).map(|i| mixed[i] * tone(i, hz)).sum::<f32>() * 2. / 13_312.;
        assert!(measure(250.).abs() < 0.02);
        assert!((measure(2000.) - 0.4).abs() < 0.015);
        let mut dry = original.clone();
        reduce(
            &mut dry,
            format,
            &profile,
            Settings {
                reduction: 0.,
                ..Default::default()
            },
            &p,
        )?;
        assert!(original.iter().zip(&dry).all(|(a, b)| (a - b).abs() < 1e-5));
        Ok(())
    }

    #[test]
    fn auto_profile_uses_quiet_non_silent_windows_and_rejects_bad_prints() -> Result<()> {
        let p = Progress::default();
        let format = Format {
            rate: 16_000,
            channels: 2,
        };
        let mut data = vec![0.5; 16_000];
        data[..4000].fill(0.01);
        data[..1024].fill(0.);
        assert!((learn(&data, format, true, &p)?.rms - 0.01).abs() < 0.002);
        assert!(learn(&data[..1024], format, false, &p).is_err());
        assert!(learn(&data[..20], format, true, &p).is_err());
        Ok(())
    }
}
