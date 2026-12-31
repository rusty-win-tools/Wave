use crate::jobs::Progress;
use anyhow::{Context, Result, ensure};
use std::ops::Range;

pub const SAMPLE_LIMIT: usize = 128 * 1024 * 1024;
const BLOCK: usize = 64;
const FANOUT: usize = 8;

pub fn clock(frames: usize, rate: u32) -> String {
    let ms = (frames as u64 * 1000 + rate as u64 / 2) / rate as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

pub fn db(amplitude: f32) -> String {
    if amplitude < 1e-7 {
        "−∞".into()
    } else {
        format!("{:.1}", amplitude.log10() * 20.)
    }
}

pub fn amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
}

impl Format {
    pub fn check(self, samples: usize) -> Result<()> {
        ensure!(
            (8000..=192_000).contains(&self.rate),
            "Unsupported rate: {} Hz. Use 8,000–192,000 Hz.",
            self.rate
        );
        ensure!(
            (1..=2).contains(&self.channels),
            "This track has {} channels. Choose mono or stereo audio.",
            self.channels
        );
        ensure!(
            samples.is_multiple_of(self.channels),
            "The audio ends inside a frame"
        );
        ensure!(
            samples <= SAMPLE_LIMIT,
            "The decoded audio would exceed 512 MiB. Choose a shorter clip or a lower rate."
        );
        Ok(())
    }

    pub fn layout(self) -> &'static str {
        if self.channels == 1 { "Mono" } else { "Stereo" }
    }

    pub fn describe(self) -> String {
        format!("{} Hz  ·  {}", self.rate, self.layout())
    }

    pub fn allocate(self, frames: usize) -> Result<Vec<f32>> {
        let len = frames.saturating_mul(self.channels);
        self.check(len)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .context("Not enough memory for this edit")?;
        Ok(data)
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Levels {
    pub peak: f32,
    pub rms: f32,
    pub overs: usize,
}

#[derive(Clone, Copy)]
pub struct Peak {
    pub min: f32,
    pub max: f32,
}

impl Peak {
    const EMPTY: Self = Self {
        min: f32::INFINITY,
        max: f32::NEG_INFINITY,
    };

    fn include(&mut self, sample: f32) {
        self.min = self.min.min(sample);
        self.max = self.max.max(sample);
    }

    fn merge(&mut self, other: Self) {
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }
}

pub struct Clip {
    pub format: Format,
    data: Box<[f32]>,
    pub levels: [Levels; 2],
    // Each layer is interleaved just like the samples. One entry summarizes
    // 64 frames at the bottom, then 512, 4096, … up to the whole file.
    peaks: Vec<Vec<Peak>>,
}

impl Clip {
    pub fn new(format: Format, data: Vec<f32>, progress: &Progress) -> Result<Self> {
        format.check(data.len())?;
        progress.begin("Building waveform")?;
        let channels = format.channels;
        let frames = data.len() / channels;
        let mut levels = [Levels::default(); 2];
        let mut energy = [0f64; 2];
        let mut base = Vec::with_capacity(frames.div_ceil(BLOCK) * channels);
        for (block, chunk) in data.chunks(BLOCK * channels).enumerate() {
            if block.is_multiple_of(1024) {
                progress.step(block * BLOCK, frames)?;
            }
            let mut peaks = [Peak::EMPTY; 2];
            for frame in chunk.chunks_exact(channels) {
                for (ch, &value) in frame.iter().enumerate() {
                    ensure!(value.is_finite(), "Invalid non-finite audio samples");
                    peaks[ch].include(value);
                    energy[ch] += f64::from(value).powi(2);
                    levels[ch].peak = levels[ch].peak.max(value.abs());
                    levels[ch].overs += usize::from(value.abs() > 1.);
                }
            }
            base.extend_from_slice(&peaks[..channels]);
        }
        for ch in 0..channels {
            levels[ch].rms = (energy[ch] / frames.max(1) as f64).sqrt() as f32;
        }
        let mut peaks = vec![base];
        while let Some(layer) = peaks.last()
            && layer.len() > channels
        {
            let mut next = Vec::with_capacity(layer.len().div_ceil(FANOUT * channels) * channels);
            for chunk in layer.chunks(FANOUT * channels) {
                let mut row = [Peak::EMPTY; 2];
                for pair in chunk.chunks_exact(channels) {
                    for ch in 0..channels {
                        row[ch].merge(pair[ch]);
                    }
                }
                next.extend_from_slice(&row[..channels]);
            }
            peaks.push(next);
        }
        progress.step(frames, frames)?;
        Ok(Self {
            format,
            data: data.into_boxed_slice(),
            levels,
            peaks,
        })
    }

    pub fn frames(&self) -> usize {
        self.data.len() / self.format.channels
    }

    pub fn samples(&self, range: Range<usize>) -> &[f32] {
        let ch = self.format.channels;
        &self.data[range.start * ch..range.end * ch]
    }

    pub fn at(&self, frame: usize, channel: usize) -> f32 {
        self.data[frame * self.format.channels + channel]
    }

    pub fn peak(&self) -> f32 {
        self.levels[0].peak.max(self.levels[1].peak)
    }

    pub fn overs(&self) -> usize {
        self.levels[0].overs + self.levels[1].overs
    }

    pub fn envelope(&self, mut range: Range<usize>, channel: usize) -> Peak {
        let mut result = Peak::EMPTY;
        let channels = self.format.channels;
        // Only the non-aligned edges of a pixel column need individual samples.
        while !range.is_empty() && !range.start.is_multiple_of(BLOCK) {
            result.include(self.at(range.start, channel));
            range.start += 1;
        }
        while !range.is_empty() && !range.end.is_multiple_of(BLOCK) {
            range.end -= 1;
            result.include(self.at(range.end, channel));
        }
        let mut lo = range.start / BLOCK;
        let mut hi = range.end / BLOCK;
        for layer in &self.peaks {
            if lo == hi {
                break;
            }
            while lo < hi && !lo.is_multiple_of(FANOUT) {
                result.merge(layer[lo * channels + channel]);
                lo += 1;
            }
            while lo < hi && !hi.is_multiple_of(FANOUT) {
                hi -= 1;
                result.merge(layer[hi * channels + channel]);
            }
            lo /= FANOUT;
            hi /= FANOUT;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_preserves_transients_and_signed_channel_extrema_at_every_zoom() -> Result<()> {
        let fmt = Format {
            rate: 44_100,
            channels: 2,
        };
        let mut data = vec![0.1; 2 * 30_023];
        data[2 * 13_815 + 1] = -1.2;
        data[2 * 511] = 0.75;
        let clip = Clip::new(fmt, data, &Progress::default())?;
        for range in [0..30_023, 512..13_815, 200..14_000, 13_815..13_816, 64..512] {
            for ch in 0..2 {
                let mut expected = Peak::EMPTY;
                for i in range.clone() {
                    expected.include(clip.at(i, ch));
                }
                let got = clip.envelope(range.clone(), ch);
                assert_eq!((got.min, got.max), (expected.min, expected.max));
            }
        }
        assert_eq!(clip.overs(), 1);
        assert_eq!(clip.levels[0].peak, 0.75);
        Ok(())
    }
}
