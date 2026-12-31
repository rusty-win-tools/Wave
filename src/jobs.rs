use anyhow::{Result, bail, ensure};
use pulse_ui::egui::Context;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

#[derive(Default)]
pub struct Progress {
    stop: AtomicBool,
    fraction: AtomicUsize,
    stage: std::sync::Mutex<&'static str>,
}

impl Progress {
    pub fn begin(&self, stage: &'static str) -> Result<()> {
        *self.stage.lock().unwrap() = stage;
        self.step(0, 0)
    }

    pub fn step(&self, done: usize, total: usize) -> Result<()> {
        ensure!(!self.cancelled(), "Cancelled");
        let fraction = if total == 0 {
            0
        } else {
            (done as f64 * 1000. / total as f64).min(1000.) as usize
        };
        self.fraction.store(fraction, Ordering::Relaxed);
        Ok(())
    }

    pub fn snapshot(&self) -> (&'static str, f32) {
        let label = *self.stage.lock().unwrap();
        (label, self.fraction.load(Ordering::Relaxed) as f32 / 1000.)
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

pub struct Job<T> {
    pub progress: Arc<Progress>,
    result: Receiver<Result<T>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(
        ctx: &Context,
        work: impl FnOnce(&Progress) -> Result<T> + Send + 'static,
    ) -> Result<Self> {
        let (send, result) = mpsc::channel();
        let progress = Arc::new(Progress::default());
        let ctx = ctx.clone();
        let token = progress.clone();
        thread::Builder::new()
            .name("Wave processing".into())
            .spawn(move || {
                let _ = send.send(work(&token));
                ctx.request_repaint();
            })?;
        Ok(Self { progress, result })
    }

    pub fn poll(&self) -> Result<Option<T>> {
        match self.result.try_recv() {
            Ok(value) => value.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                bail!("Audio processing stopped unexpectedly. No edits were applied.")
            }
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}
