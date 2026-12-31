use crate::{
    audio::{Format, amplitude},
    jobs::Progress,
    noise::{self, Profile, Settings},
};
use anyhow::{Result, ensure};
use std::{borrow::Cow, f32::consts::FRAC_PI_2, sync::Arc};

#[derive(Clone)]
pub enum Effect {
    Gain(f32),
    Normalize(f32),
    Fade {
        out: bool,
        curved: bool,
    },
    HighPass(f32),
    Notch(f32),
    Compressor {
        threshold: f32,
        ratio: f32,
        makeup: f32,
    },
    RemoveDc,
    Reverse,
    Silence,
    Invert,
    Swap,
    Reduce(Option<Arc<Profile>>, Settings),
}

impl Effect {
    pub fn label(&self) -> String {
        match self {
            Self::Gain(db) => format!("Gain {db:+.1} dB"),
            Self::Normalize(db) => format!("Normalize to {db:.1} dBFS"),
            Self::Fade { out, .. } => if *out { "Fade out" } else { "Fade in" }.into(),
            Self::HighPass(hz) => format!("High-pass {hz:.0} Hz"),
            Self::Notch(hz) => format!("Notch {hz:.0} Hz"),
            Self::Compressor { ratio, .. } => format!("Compress {ratio:.1}:1"),
            Self::RemoveDc => "Remove DC offset".into(),
            Self::Reverse => "Reverse".into(),
            Self::Silence => "Silence".into(),
            Self::Invert => "Invert polarity".into(),
            Self::Swap => "Swap channels".into(),
            Self::Reduce(_, settings) => format!("Noise reduction {:.0} dB", settings.reduction),
        }
    }

    pub fn apply(&self, data: &mut [f32], format: Format, progress: &Progress) -> Result<()> {
        let channels = format.channels;
        let frames = data.len() / channels;
        ensure!(frames > 0, "Select some audio first");
        progress.begin("Processing audio")?;
        let mut offsets = [0f64; 2];
        let mut gain = 1.;
        match *self {
            Self::Reduce(ref profile, settings) => {
                let estimate;
                let noise = if let Some(profile) = profile {
                    profile.as_ref()
                } else {
                    estimate = noise::learn(data, format, true, progress)?;
                    &estimate
                };
                return noise::reduce(data, format, noise, settings, progress);
            }
            Self::Reverse => {
                for i in 0..frames / 2 {
                    if i.is_multiple_of(8192) {
                        progress.step(i, frames / 2)?;
                    }
                    for ch in 0..channels {
                        data.swap(i * channels + ch, (frames - i - 1) * channels + ch);
                    }
                }
                return Ok(());
            }
            Self::Swap => ensure!(channels == 2, "Swap channels needs stereo audio"),
            Self::Fade { .. } => ensure!(frames >= 2, "Select at least two frames for a fade"),
            Self::Gain(db) => gain = amplitude(db),
            Self::Normalize(db) => {
                progress.begin("Measuring peak")?;
                let mut peak = 0f32;
                for (i, chunk) in data.chunks(8192).enumerate() {
                    progress.step(i * 8192, data.len())?;
                    peak = chunk.iter().fold(peak, |level, s| level.max(s.abs()));
                }
                ensure!(peak > 0., "Cannot normalize silence");
                gain = amplitude(db) / peak;
                progress.begin("Normalizing peak")?;
            }
            Self::Invert => gain = -1.,
            Self::Silence => gain = 0.,
            Self::RemoveDc => {
                progress.begin("Measuring DC offset")?;
                for (i, frame) in data.chunks_exact(channels).enumerate() {
                    if i.is_multiple_of(8192) {
                        progress.step(i, frames)?;
                    }
                    for ch in 0..channels {
                        offsets[ch] += f64::from(frame[ch]);
                    }
                }
                for offset in &mut offsets {
                    *offset /= frames as f64;
                }
                progress.begin("Centering channels")?;
            }
            Self::HighPass(hz) | Self::Notch(hz) => {
                return filter(data, format, hz, matches!(self, Self::Notch(_)), progress);
            }
            Self::Compressor { .. } => {}
        }
        let (attack, release) = (
            (-1. / (0.005 * format.rate as f32)).exp(),
            (-1. / (0.120 * format.rate as f32)).exp(),
        );
        let mut reduction = 0.;
        for (i, frame) in data.chunks_exact_mut(channels).enumerate() {
            if i.is_multiple_of(8192) {
                progress.step(i, frames)?;
            }
            match *self {
                Self::Fade { out, curved } => {
                    let phase = i as f32 / (frames - 1) as f32;
                    let ramp = if out { 1. - phase } else { phase };
                    gain = if curved {
                        (FRAC_PI_2 * ramp).sin()
                    } else {
                        ramp
                    };
                }
                Self::Compressor {
                    threshold,
                    ratio,
                    makeup,
                } => {
                    let peak = frame.iter().fold(1e-8f32, |v, s| v.max(s.abs()));
                    let target = (20. * peak.log10() - threshold).max(0.) * (1. - 1. / ratio);
                    let smooth = if target > reduction { attack } else { release };
                    reduction = reduction * smooth + target * (1. - smooth);
                    gain = amplitude(makeup - reduction);
                }
                Self::Swap => frame.swap(0, 1),
                _ => {}
            }
            for (ch, sample) in frame.iter_mut().enumerate() {
                *sample = (*sample - offsets[ch] as f32) * gain;
            }
        }
        Ok(())
    }
}

fn filter(
    data: &mut [f32],
    format: Format,
    hz: f32,
    notch: bool,
    progress: &Progress,
) -> Result<()> {
    ensure!(
        hz > 0. && hz < format.rate as f32 * 0.5,
        "Frequency must be below half the sample rate"
    );
    let (s, c) = (std::f64::consts::TAU * f64::from(hz) / f64::from(format.rate)).sin_cos();
    let alpha = s
        / (2.
            * if notch {
                25.
            } else {
                std::f64::consts::FRAC_1_SQRT_2
            });
    let a0 = 1. + alpha;
    let a1 = -2. * c / a0;
    let a2 = (1. - alpha) / a0;
    let b0 = if notch { 1. } else { (1. + c) * 0.5 } / a0;
    let b1 = if notch { a1 } else { -2. * b0 };
    let mut state = [[0f64; 2]; 2];
    let count = data.len() / format.channels;
    for (i, frame) in data.chunks_exact_mut(format.channels).enumerate() {
        if i.is_multiple_of(8192) {
            progress.step(i, count)?;
        }
        for (ch, sample) in frame.iter_mut().enumerate() {
            let x = *sample as f64;
            let y = b0 * x + state[ch][0];
            state[ch][0] = b1 * x - a1 * y + state[ch][1];
            state[ch][1] = b0 * x - a2 * y;
            *sample = y as f32;
        }
    }
    Ok(())
}

pub fn rescaled(frames: usize, from: u32, to: u32) -> usize {
    ((frames as u64 * to as u64 + from as u64 / 2) / from as u64) as usize
}

pub fn convert<'a>(
    data: &'a [f32],
    source: Format,
    target: Format,
    progress: &Progress,
) -> Result<Cow<'a, [f32]>> {
    progress.begin("Converting channels and rate")?;
    source.check(data.len())?;
    target.check(0)?;
    if source == target || data.is_empty() {
        return Ok(Cow::Borrowed(data));
    }
    let frames = data.len() / source.channels;
    let count = rescaled(frames, source.rate, target.rate).max(1);
    let mut output = target.allocate(count)?;
    let mut emit = |pair: [f32; 2]| {
        if target.channels == 1 {
            output.push(if source.channels == 1 {
                pair[0]
            } else {
                (pair[0] + pair[1]) * 0.5
            });
        } else {
            output.push(pair[0]);
            output.push(pair[source.channels - 1]);
        }
    };
    if target.rate == source.rate {
        for (i, frame) in data.chunks_exact(source.channels).enumerate() {
            if i.is_multiple_of(8192) {
                progress.step(i, count)?;
            }
            emit([frame[0], frame[source.channels - 1]]);
        }
    } else {
        const PHASES: usize = 512;
        // Polyphase Blackman-windowed sinc. Narrowing the passband and
        // lengthening the kernel on downsampling suppresses folded frequencies.
        let ratio = (target.rate as f64 / source.rate as f64).min(1.);
        let radius = (20. / ratio).ceil() as usize;
        let taps = radius * 2;
        let mut coefficients = vec![0f32; taps * (PHASES + 1)];
        for (phase, kernel) in coefficients.chunks_exact_mut(taps).enumerate() {
            let mut sum = 0.;
            for (i, weight) in kernel.iter_mut().enumerate() {
                let x = i as f64 - (radius - 1) as f64 - phase as f64 / PHASES as f64;
                let v = x * std::f64::consts::PI;
                let w = v / radius as f64;
                let window = 0.42 + 0.5 * w.cos() + 0.08 * (2. * w).cos();
                let arg = v * ratio * 0.94;
                *weight = (window * if arg == 0. { 1. } else { arg.sin() / arg }) as f32;
                sum += *weight;
            }
            for weight in kernel {
                *weight /= sum;
            }
        }
        let rate = target.rate as usize;
        for i in 0..count {
            if i.is_multiple_of(1024) {
                progress.step(i, count)?;
            }
            let position = i * source.rate as usize;
            let phase = ((position % rate) * PHASES + rate / 2) / rate;
            let kernel = &coefficients[phase * taps..(phase + 1) * taps];
            let mut pair = [0.; 2];
            let center = position / rate;
            for (tap, &weight) in kernel.iter().enumerate() {
                let index =
                    (center + tap).saturating_sub(radius - 1).min(frames - 1) * source.channels;
                pair[0] += data[index] * weight;
                if source.channels == 2 {
                    pair[1] += data[index + 1] * weight;
                }
            }
            emit(pair);
        }
    }
    Ok(Cow::Owned(output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const STEREO: Format = Format {
        rate: 48_000,
        channels: 2,
    };

    #[test]
    fn narrow_hum_notch_preserves_the_other_channel_at_high_rates() -> Result<()> {
        let format = Format {
            rate: 192_000,
            channels: 2,
        };
        let mut data: Vec<_> = (0..format.rate)
            .flat_map(|i| {
                let t = i as f32 * TAU / format.rate as f32;
                [(t * 50.).sin(), (t * 800.).sin()]
            })
            .collect();
        Effect::Notch(50.).apply(&mut data, format, &Progress::default())?;
        let tail = data.as_chunks::<2>().0.iter().skip(160_000);
        assert!(tail.clone().all(|pair| pair[0].abs() < 0.01));
        assert!(tail.map(|pair| pair[1] * pair[1]).sum::<f32>() > 15_500.);
        Ok(())
    }

    #[test]
    fn resampling_preserves_time_and_dc_and_rejects_aliases() -> Result<()> {
        let target = Format {
            rate: 16_000,
            channels: 1,
        };
        let source: Vec<_> = (0..4800)
            .flat_map(|i| {
                let high = (TAU * i as f32 * 18_000. / 48_000.).sin() * 0.2;
                [high + 0.75, high - 0.25]
            })
            .collect();
        let p = Progress::default();
        let mono = convert(&source, STEREO, target, &p)?;
        assert_eq!(mono.len(), 1600);
        assert!(mono[20..1580].iter().all(|v| (v - 0.25).abs() < 0.001));
        let stereo = convert(&mono, target, STEREO, &p)?;
        assert_eq!(stereo.len(), 9600);
        assert!(stereo.as_chunks::<2>().0.iter().all(|p| p[0] == p[1]));
        Ok(())
    }

    #[test]
    fn effects_keep_stereo_pairs_and_float_headroom() -> Result<()> {
        let p = Progress::default();
        let mut samples = [1., -0.5, 0.5, -0.25, 0.25, -0.125];
        Effect::Gain(6.).apply(&mut samples, STEREO, &p)?;
        assert!(samples[0] > 1.9);
        Effect::Normalize(0.).apply(&mut samples, STEREO, &p)?;
        Effect::Reverse.apply(&mut samples, STEREO, &p)?;
        Effect::Fade {
            out: false,
            curved: false,
        }
        .apply(&mut samples, STEREO, &p)?;
        assert_eq!(samples, [0., 0., 0.25, -0.125, 1., -0.5]);
        Effect::RemoveDc.apply(&mut samples, STEREO, &p)?;
        for ch in 0..2 {
            assert!(samples.iter().skip(ch).step_by(2).sum::<f32>().abs() < 1e-6);
        }
        Ok(())
    }
}
