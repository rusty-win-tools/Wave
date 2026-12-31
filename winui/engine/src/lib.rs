#[path = r"..\..\..\src"]
mod wave {
    pub mod audio;
    pub mod codec;
    pub mod dsp;
    pub mod edit;
    pub mod native;
    pub mod noise;
    pub mod player;
}
use wave::native;
pub use wave::{audio, codec, dsp, edit, noise, player};

pub mod jobs {
    use anyhow::{Result, ensure};
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    #[derive(Default)]
    pub struct Progress {
        stop: AtomicBool,
        status: Mutex<(&'static str, f64)>,
    }

    impl Progress {
        pub fn begin(&self, stage: &'static str) -> Result<()> {
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = (stage, 0.);
            self.step(0, 0)
        }

        pub fn step(&self, done: usize, total: usize) -> Result<()> {
            ensure!(!self.cancelled(), "Cancelled");
            let fraction = if total == 0 {
                0.
            } else {
                (done as f64 / total as f64).min(1.)
            };
            self.status.lock().unwrap_or_else(|e| e.into_inner()).1 = fraction;
            Ok(())
        }

        pub fn status(&self) -> (&'static str, f64) {
            *self.status.lock().unwrap_or_else(|e| e.into_inner())
        }

        pub fn cancel(&self) {
            self.stop.store(true, Ordering::Release);
        }

        pub fn cancelled(&self) -> bool {
            self.stop.load(Ordering::Acquire)
        }
    }
}
