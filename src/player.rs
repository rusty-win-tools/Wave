use crate::{
    audio::{Clip, amplitude},
    native,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Media::Audio::*,
    System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Play,
    Preview(usize),
    Scrub,
}

pub struct Position {
    pub frame: usize,
    pub levels: [f32; 2],
    pub finished: bool,
    pub mode: Mode,
}

struct Route {
    bounds: Range<usize>,
    start: usize,
    repeat: bool,
}

impl Route {
    fn position(&self, offset: usize) -> usize {
        let frame = self.start + offset;
        if frame < self.bounds.end {
            frame
        } else if self.repeat {
            self.bounds.start + (frame - self.bounds.end) % self.bounds.len()
        } else {
            self.bounds.end
        }
    }

    fn available(&self, written: usize, capacity: usize) -> usize {
        if self.repeat {
            capacity
        } else {
            capacity.min(self.bounds.end - self.start - written)
        }
    }

    fn mix(&self, clip: &Clip, written: usize, out: &mut [f32], volume: f32) -> [f32; 2] {
        let mut peaks = [0f32; 2];
        for (i, pair) in out.chunks_exact_mut(clip.format.channels).enumerate() {
            let frame = self.position(written + i);
            for (ch, sample) in pair.iter_mut().enumerate() {
                let value = clip.at(frame, ch) * volume;
                peaks[ch] = peaks[ch].max(value.abs());
                *sample = value.clamp(-1., 1.);
            }
        }
        peaks
    }
}

struct Control {
    stop: AtomicBool,
    cursor: AtomicUsize,
    gain: AtomicU32,
    levels: [AtomicU32; 2],
}

struct Request {
    control: Arc<Control>,
    clip: Arc<Clip>,
    route: Route,
    result: Sender<Result<()>>,
}

struct Active {
    control: Arc<Control>,
    result: Receiver<Result<()>>,
    mode: Mode,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
    }
}

pub struct Player {
    pub volume_db: f32,
    pub looping: bool,
    commands: Option<Sender<Request>>,
    active: Option<Active>,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            volume_db: -6.,
            looping: false,
            commands: None,
            active: None,
        }
    }
}

impl Player {
    pub fn mode(&self) -> Option<Mode> {
        self.active.as_ref().map(|a| a.mode)
    }

    pub fn pause(&mut self) {
        self.active = None;
    }

    pub fn start(
        &mut self,
        clip: Arc<Clip>,
        bounds: Range<usize>,
        from: usize,
        mode: Mode,
    ) -> Result<()> {
        ensure!(
            bounds.end <= clip.frames() && bounds.contains(&from),
            "No audio at this position"
        );
        self.pause();
        if self.commands.is_none() {
            let (send, recv) = mpsc::channel::<Request>();
            thread::Builder::new()
                .name("Wave output".into())
                .spawn(move || {
                    while let Ok(job) = recv.recv() {
                        if job.control.stop.load(Ordering::Acquire) {
                            continue;
                        }
                        let result = native::apartment(|| render(&job)).context(
                            "Cannot play audio. Check the default Windows output and its format.",
                        );
                        let _ = job.result.send(result);
                    }
                })?;
            self.commands = Some(send);
        }
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            cursor: AtomicUsize::new(from),
            gain: AtomicU32::new(amplitude(self.volume_db).to_bits()),
            levels: Default::default(),
        });
        let (send, result) = mpsc::channel();
        let request = Request {
            control: control.clone(),
            clip,
            route: Route {
                bounds,
                start: from,
                repeat: self.looping && mode == Mode::Play,
            },
            result: send,
        };
        if self.commands.as_ref().unwrap().send(request).is_err() {
            self.commands = None;
            bail!("Audio output was interrupted. Press Play to retry.");
        }
        self.active = Some(Active {
            control,
            result,
            mode,
        });
        Ok(())
    }

    pub fn tick(&mut self) -> Result<Option<Position>> {
        let Some(active) = &self.active else {
            return Ok(None);
        };
        let result = active.result.try_recv();
        let control = &active.control;
        control
            .gain
            .store(amplitude(self.volume_db).to_bits(), Ordering::Relaxed);
        let position = Position {
            mode: active.mode,
            frame: control.cursor.load(Ordering::Relaxed),
            levels: std::array::from_fn(|i| {
                f32::from_bits(control.levels[i].load(Ordering::Relaxed))
            }),
            finished: result.is_ok(),
        };
        match result {
            Ok(done) => {
                self.pause();
                done?;
            }
            Err(TryRecvError::Disconnected) => {
                self.pause();
                self.commands = None;
                bail!("Playback interrupted");
            }
            Err(TryRecvError::Empty) => {}
        }
        Ok(Some(position))
    }
}

struct Output(IAudioClient);

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}

fn render(job: &Request) -> Result<()> {
    let control = &job.control;
    let channels = job.clip.format.channels;
    let rate = job.clip.format.rate;
    let format = WAVEFORMATEX {
        wFormatTag: 3, // IEEE float
        nChannels: channels as u16,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * channels as u32 * 4,
        nBlockAlign: channels as u16 * 4,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let endpoint = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            500_000,
            0,
            &format,
            None,
        )?;
        let capacity = client.GetBufferSize()? as usize;
        ensure!(capacity > 0, "No output buffer available");
        let sink: IAudioRenderClient = client.GetService()?;
        let output = Output(client);
        let mut buffer = vec![0f32; capacity * channels];
        let mut written = 0usize;
        let mut previous = 0;
        let mut advanced = Instant::now();
        while !control.stop.load(Ordering::Acquire) {
            let pending = output.0.GetCurrentPadding()? as usize;
            // Position follows frames consumed by the device, not queued frames.
            let played = written.saturating_sub(pending);
            control
                .cursor
                .store(job.route.position(played), Ordering::Relaxed);
            if played != previous {
                previous = played;
                advanced = Instant::now();
            }
            ensure!(
                advanced.elapsed() < Duration::from_secs(5),
                "The output device stopped advancing"
            );
            let frames = job
                .route
                .available(written, capacity.saturating_sub(pending));
            if frames > 0 {
                let gain = f32::from_bits(control.gain.load(Ordering::Relaxed));
                let data = &mut buffer[..frames * channels];
                let peaks = job.route.mix(&job.clip, written, data, gain);
                for (meter, peak) in control.levels.iter().zip(peaks) {
                    meter.store(peak.to_bits(), Ordering::Relaxed);
                }
                let dest = sink.GetBuffer(frames as u32)?;
                ensure!(!dest.is_null(), "Missing Windows render buffer");
                std::ptr::copy_nonoverlapping(
                    data.as_ptr().cast::<u8>(),
                    dest,
                    std::mem::size_of_val(data),
                );
                sink.ReleaseBuffer(frames as u32, 0)?;
                if written == 0 {
                    if control.stop.load(Ordering::Acquire) {
                        break;
                    }
                    output.0.Start()?;
                }
                written += frames;
            } else if pending == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::Format, jobs::Progress};

    #[test]
    fn render_loop_wraps_inside_a_buffer_and_single_shot_stops_at_selection() -> Result<()> {
        let clip = Clip::new(
            Format {
                rate: 16_000,
                channels: 2,
            },
            vec![0., 0., 0.2, -0.2, 0.8, -0.8, 0., 0.],
            &Progress::default(),
        )?;
        let mut route = Route {
            bounds: 1..3,
            start: 2,
            repeat: true,
        };
        let mut data = [0.; 6];
        let peaks = route.mix(&clip, 0, &mut data, 2.);
        assert_eq!(data, [1., -1., 0.4, -0.4, 1., -1.]);
        assert_eq!(peaks, [1.6, 1.6]);
        route.mix(&clip, 3, &mut data, 0.5);
        assert_eq!(data, [0.1, -0.1, 0.4, -0.4, 0.1, -0.1]);
        route.repeat = false;
        assert_eq!(route.available(0, 128), 1);
        assert_eq!(route.available(1, 128), 0);
        assert_eq!(route.position(1), 3);
        Ok(())
    }
}
