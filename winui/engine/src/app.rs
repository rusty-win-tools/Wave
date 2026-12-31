use anyhow::{Context, Result, anyhow, bail, ensure};
use rusty_wave_engine::{
    audio::{self, Clip, Format},
    codec::{self, Encoding, Export},
    dsp::Effect,
    edit::{Clipboard, Edit, Focus, History, Revision},
    jobs::Progress,
    noise::{self, Profile, Settings},
    player::{Mode, Player},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    ops::Range,
    path::{Component, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
};

#[derive(Default)]
pub struct Engine {
    session: Option<File>,
    document: Option<Document>,
    clipboard: Option<Clipboard>,
    player: Player,
    job: Option<Job>,
    revision: u64,
}

struct Document {
    source: PathBuf,
    codec: String,
    history: History,
    print: Option<Arc<Profile>>,
    last_export: Option<Receipt>,
}

struct Receipt {
    path: PathBuf,
    spec: Export,
    report: codec::Report,
}

struct Job {
    progress: Arc<Progress>,
    worker: JoinHandle<Result<Finished>>,
}

enum Finished {
    Open(Document),
    Edited(Revision, Option<Clipboard>),
    Learned(Profile),
    Preview(Clip, usize),
    Saved(Receipt, bool),
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.player.pause();
        if let Some(job) = self.job.take() {
            job.progress.cancel();
            let _ = job.worker.join();
        }
    }
}

#[derive(Deserialize)]
struct Location {
    cursor: usize,
    start: usize,
    end: usize,
}

impl Location {
    fn focus(self, frames: usize) -> Result<Focus> {
        ensure!(
            self.start <= self.end && self.end <= frames && self.cursor <= frames,
            "Selection is outside the clip. End is exclusive."
        );
        Ok(Focus {
            cursor: self.cursor,
            selection: self.start..self.end,
        })
    }
}

fn numeric(request: &Value, key: &str, min: f32, max: f32) -> Result<f32> {
    let value = request[key].as_f64().context("Enter a numeric setting.")? as f32;
    ensure!(
        (min..=max).contains(&value),
        "{key} must be between {min} and {max}."
    );
    Ok(value)
}

fn effect(request: &Value, print: Option<Arc<Profile>>) -> Result<Effect> {
    let setting = |name, min, max| numeric(request, name, min, max);
    let kind = request["kind"].as_str().context("Choose an effect.")?;
    Ok(match kind {
        "gain" => Effect::Gain(setting("amount", -48., 24.)?),
        "normalize" => Effect::Normalize(setting("amount", -24., 0.)?),
        "in" | "out" => Effect::Fade {
            out: kind == "out",
            curved: request["curved"] == true,
        },
        "highpass" => Effect::HighPass(setting("amount", 20., 1000.)?),
        "rumble" => Effect::HighPass(70.),
        "notch" => Effect::Notch(setting("amount", 40., 400.)?),
        "compress" => Effect::Compressor {
            threshold: setting("amount", -48., 0.)?,
            ratio: setting("ratio", 1., 12.)?,
            makeup: setting("makeup", 0., 18.)?,
        },
        "dc" => Effect::RemoveDc,
        "reverse" => Effect::Reverse,
        "silence" => Effect::Silence,
        "invert" => Effect::Invert,
        "swap" => Effect::Swap,
        "noise" => {
            let profile = if request["usePrint"] == true {
                Some(print.context("Learn a noise print from a selection first.")?)
            } else {
                None
            };
            Effect::Reduce(
                profile,
                Settings {
                    reduction: setting("amount", 0., 36.)?,
                    sensitivity: setting("sensitivity", -12., 18.)?,
                    smoothing: request["smoothing"]
                        .as_u64()
                        .filter(|&bins| bins <= 8)
                        .context("Choose 0–8 smoothing bins.")?
                        as usize,
                },
            )
        }
        _ => bail!("Unknown effect."),
    })
}

fn output_format(request: &Value) -> Result<Format> {
    let format = Format {
        rate: serde_json::from_value(request["rate"].clone())?,
        channels: serde_json::from_value(request["channels"].clone())?,
    };
    format.check(0)?;
    Ok(format)
}

fn one_input(request: &Value) -> Result<PathBuf> {
    let path = if let Some(paths) = request.get("paths") {
        let [path] = paths
            .as_array()
            .context("Choose a local audio file.")?
            .as_slice()
        else {
            bail!("Wave opens one audio file at a time. Choose exactly one file.");
        };
        path
    } else {
        &request["path"]
    };
    let path = PathBuf::from(path.as_str().context("Choose one audio file.")?);
    ensure!(
        crate::store::local(&path) && !path.components().any(|c| c == Component::ParentDir),
        "Choose a file on a local drive."
    );
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    ensure!(
        codec::INPUTS.iter().any(|e| ext.eq_ignore_ascii_case(e)),
        "Choose a supported audio file."
    );
    Ok(path)
}

fn scrub_range(frame: usize, frames: usize, rate: u32) -> Result<Range<usize>> {
    ensure!(frames > 0 && frame <= frames, "Choose a point in the clip.");
    let size = rate as usize / 8;
    let from = frame.min(frames.saturating_sub(size));
    Ok(from..(from + size).min(frames))
}

fn destination(request: &Value, encoding: Encoding) -> Result<PathBuf> {
    let folder = PathBuf::from(
        request["folder"]
            .as_str()
            .context("Choose an output folder.")?,
    );
    let stem = request["name"].as_str().unwrap_or_default().trim();
    ensure!(
        crate::store::local(&folder) && !folder.components().any(|c| c == Component::ParentDir),
        "Choose a local output folder."
    );
    ensure!(
        !stem.is_empty()
            && !stem.ends_with('.')
            && stem.len() <= 220
            && !stem.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
            && !stem.chars().any(char::is_control),
        "Use a single valid filename without the extension."
    );
    let base = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let port = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    ensure!(
        !matches!(
            base.as_str(),
            "AUX" | "CON" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
        ) && !port.is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s)),
        "Choose a filename that is not reserved by Windows."
    );
    let path = folder.join(format!("{stem}.{}", encoding.extension()));
    ensure!(
        path.parent() == Some(folder.as_path()),
        "Output must stay in the selected folder."
    );
    Ok(path)
}

fn envelope(clip: &Clip, range: Range<usize>, columns: usize) -> Result<Value> {
    ensure!(
        !range.is_empty() && range.end <= clip.frames(),
        "Zoom range is outside the clip."
    );
    let count = range.len().min(columns.clamp(1, 4096));
    let lanes: Vec<_> = (0..clip.format.channels)
        .map(|ch| {
            (0..count)
                .map(|i| {
                    let left = range.start + i * range.len() / count;
                    let right = range.start + (i + 1) * range.len() / count;
                    let peak = clip.envelope(left..right, ch);
                    [peak.min, peak.max]
                })
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(json!(lanes))
}

impl Engine {
    fn document(&self) -> Result<&Document> {
        self.document.as_ref().context("Open audio first.")
    }

    fn current_mut(&mut self) -> Result<&mut Revision> {
        Ok(self
            .document
            .as_mut()
            .context("Open audio first.")?
            .history
            .current_mut())
    }

    fn state(&self, message: &str, warning: bool) -> Value {
        let clip = self.document.as_ref().map(|doc| {
            let rev = doc.history.current();
            let clip = &rev.clip;
            let levels: Vec<_> = clip.levels[..clip.format.channels].iter().enumerate().map(|(index,level)| {
                let lane = if clip.format.channels == 1 { "Mono" } else if index == 0 { "Left" } else { "Right" };
                format!("{lane} · Peak {} dBFS · RMS {} dBFS", audio::db(level.peak), audio::db(level.rms))
            }).collect();
            let history: Vec<_> = doc.history.revisions.iter().map(|r| {
                format!("{} · {} · {}{}", r.label, audio::clock(r.clip.frames(), r.clip.format.rate),
                    r.clip.format.describe(), if r.saved { " · Saved" } else { "" })
            }).collect();
            json!({
                "source": doc.source, "codec": doc.codec, "rate": clip.format.rate,
                "channels": clip.format.channels, "frames": clip.frames(), "overs": clip.overs(),
                "levels": levels, "cursor": rev.focus.cursor, "start": rev.focus.selection.start, "end": rev.focus.selection.end,
                "saved": rev.saved, "history": history, "index": doc.history.index,
                "clipboard": self.clipboard.as_ref().map(|c| format!("{} · {}", audio::clock(c.frames(), c.format().rate), c.format().describe())),
                "noise": doc.print.as_ref().map(|p| audio::db(p.rms)),
                "lastExport":doc.last_export.as_ref().map(|saved| json!({
                    "path": saved.path, "format": format!("{} · {}", saved.spec.encoding.name(), saved.spec.format.describe()),
                    "bytes": saved.report.bytes, "frames": saved.report.frames, "clipped": saved.report.clipped
                })),
                "revision": self.revision
            })
        });
        json!({"pending": false, "message": message, "warning": warning, "clip": clip, "playing": self.player.mode().is_some()})
    }

    fn launch(
        &mut self,
        work: impl FnOnce(&Progress) -> Result<Finished> + Send + 'static,
    ) -> Result<Value> {
        self.player.pause();
        let progress = Arc::new(Progress::default());
        let token = progress.clone();
        let worker = thread::Builder::new()
            .name("Wave processing".into())
            .spawn(move || work(&token))?;
        self.job = Some(Job { progress, worker });
        Ok(json!({"pending": true, "stage": "Preparing audio", "fraction": 0.}))
    }

    fn poll(&mut self) -> Result<Value> {
        let job = self.job.as_ref().context("No audio job in progress.")?;
        if !job.worker.is_finished() {
            let (stage, fraction) = job.progress.status();
            return Ok(json!({"pending": true, "stage": stage, "fraction": fraction}));
        }
        let job = self.job.take().context("Processing finished.")?;
        let outcome = job
            .worker
            .join()
            .map_err(|_| anyhow!("Audio processing stopped unexpectedly."))?;
        if job.progress.cancelled() && !matches!(outcome, Ok(Finished::Saved(..))) {
            return Ok(self.state("Cancelled. The timeline was not changed.", false));
        }
        let mut warning = false;
        let message = match outcome? {
            Finished::Open(document) => {
                self.document = Some(document);
                "Audio opened. Drag across the waveform to select audio.".to_string()
            }
            Finished::Edited(revision, cut) => {
                let doc = self.document.as_mut().context("Open audio first.")?;
                if doc.history.current().clip.format != revision.clip.format {
                    doc.print = None;
                }
                let label = revision.label.clone();
                doc.history.commit(revision);
                if let Some(cut) = cut {
                    self.clipboard = Some(cut);
                }
                format!("{label} applied. Undo is available in History.")
            }
            Finished::Learned(profile) => {
                let doc = self.document.as_mut().context("Open audio first.")?;
                doc.print = Some(Arc::new(profile));
                let focus = &mut doc.history.current_mut().focus;
                *focus = Focus::at(focus.selection.start);
                "Noise print learned. Selection cleared; select a new region or reduce the whole clip.".into()
            }
            Finished::Preview(clip, from) => {
                let frames = clip.frames();
                self.player
                    .start(Arc::new(clip), 0..frames, 0, Mode::Preview(from))?;
                "Playing preview. No edit has been committed.".into()
            }
            Finished::Saved(receipt, whole) => {
                if whole {
                    self.current_mut()?.saved = true;
                }
                let report = &receipt.report;
                warning = report.clipped > 0;
                let message = format!(
                    "Saved {} frames ({} bytes) to {}. {} samples clipped.",
                    report.frames,
                    report.bytes,
                    receipt.path.display(),
                    report.clipped
                );
                self.document
                    .as_mut()
                    .context("Open audio first.")?
                    .last_export = Some(receipt);
                message
            }
        };
        self.revision += 1;
        Ok(self.state(&message, warning))
    }

    fn tick(&mut self, request: &Value) -> Result<Value> {
        self.player.volume_db = numeric(request, "monitor", -60., 0.)?;
        if let Some(pos) = self.player.tick()? {
            let rev = self.current_mut()?;
            let frame = match pos.mode {
                Mode::Preview(from) if pos.finished => from,
                Mode::Preview(from) => from + pos.frame,
                Mode::Scrub => rev.focus.cursor,
                Mode::Play => pos.frame,
            };
            rev.focus.cursor = frame.min(rev.clip.frames());
            return Ok(json!({
                "cursor": rev.focus.cursor, "playing": !pos.finished,
                "peaks":pos.levels,
                "peak": audio::db(pos.levels[0].max(pos.levels[1]))
            }));
        }
        Ok(json!({"playing": false, "cursor": self.document()?.history.current().focus.cursor}))
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("Select a Wave command.")?;
        if op == "poll" {
            return self.poll();
        }
        if op == "cancel" {
            if let Some(job) = &self.job {
                job.progress.cancel();
            }
            return Ok(json!(true));
        }
        ensure!(self.job.is_none(), "Finish or cancel processing first.");
        if op == "open" {
            let path = one_input(request)?;
            ensure!(
                self.document
                    .as_ref()
                    .is_none_or(|d| d.history.current().saved)
                    || request["discard"] == true,
                "Confirm discarding unsaved edits first."
            );
            if self.session.is_none() {
                let session = File::options()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(crate::data_dir()?.join("session.lock"))?;
                session
                    .try_lock()
                    .context("Another Wave preview is open. Use its window or close it first.")?;
                self.session = Some(session);
            }
            return self.launch(move |progress| {
                let (clip, codec) = codec::open(&path, progress)?;
                Ok(Finished::Open(Document {
                    source: path,
                    codec,
                    history: History::new(clip),
                    print: None,
                    last_export: None,
                }))
            });
        }
        if op == "tick" {
            return self.tick(request);
        }
        if matches!(op, "pause" | "stop") {
            self.player.pause();
            if op == "stop" {
                let focus = &mut self.current_mut()?.focus;
                focus.cursor = if focus.selection.is_empty() {
                    0
                } else {
                    focus.selection.start
                };
            }
            return Ok(json!({"cursor": self.document()?.history.current().focus.cursor}));
        }
        ensure!(
            request["revision"] == self.revision,
            "The clip changed. Try again."
        );
        if op == "waveform" {
            let from = serde_json::from_value(request["from"].clone())?;
            let to = serde_json::from_value(request["to"].clone())?;
            let columns = request["columns"].as_u64().unwrap_or(1024) as usize;
            return envelope(&self.document()?.history.current().clip, from..to, columns);
        }
        if op == "scrub" {
            ensure!(
                request["consent"] == true,
                "Allow scrubbing through the default output first."
            );
            ensure!(
                matches!(self.player.mode(), None | Some(Mode::Scrub)),
                "Pause playback before scrubbing."
            );
            let frame = serde_json::from_value(request["frame"].clone())?;
            let clip = self.document()?.history.current().clip.clone();
            let range = scrub_range(frame, clip.frames(), clip.format.rate)?;
            self.player.volume_db = numeric(request, "monitor", -60., 0.)?;
            self.player.tick()?;
            self.player
                .start(clip, range.clone(), range.start, Mode::Scrub)?;
            self.current_mut()?.focus = Focus::at(frame);
            return Ok(json!(true));
        }
        if op == "endScrub" {
            if self.player.mode() == Some(Mode::Scrub) {
                let result = self.player.tick();
                self.player.pause();
                result?;
            }
            return Ok(json!(true));
        }
        ensure!(
            self.player.mode().is_none(),
            "Pause playback before editing."
        );
        let location: Location = serde_json::from_value(request["location"].clone())?;
        let current = self.current_mut()?;
        current.focus = location.focus(current.clip.frames())?;
        let rev = current.clone();
        match op {
            "play" | "preview" => {
                ensure!(
                    request["consent"] == true,
                    "Confirm playback through the default output first."
                );
                self.player.volume_db = numeric(request, "monitor", -60., 0.)?;
                self.player.looping = request["repeat"] == true;
                if op == "preview" {
                    let effect = effect(&request["effect"], self.document()?.print.clone())?;
                    return self.launch(move |p| {
                        let (clip, from) = rev.preview(&effect, p)?;
                        Ok(Finished::Preview(clip, from))
                    });
                }
                let range = rev.focus.active(rev.clip.frames());
                let start = if range.contains(&rev.focus.cursor) {
                    rev.focus.cursor
                } else {
                    range.start
                };
                self.player.start(rev.clip, range, start, Mode::Play)?;
                Ok(self.state("", false))
            }
            "history" => {
                let index: usize = serde_json::from_value(request["index"].clone())?;
                let doc = self.document.as_mut().context("Open audio first.")?;
                doc.history.go(index)?;
                if rev.clip.format != doc.history.current().clip.format {
                    doc.print = None;
                }
                self.revision += 1;
                Ok(self.state("", false))
            }
            "copy" => {
                self.clipboard = Some(Clipboard::new(&rev)?);
                Ok(self.state("Copied to Wave’s in-memory audio clipboard.", false))
            }
            "learn" => {
                ensure!(
                    !rev.focus.selection.is_empty(),
                    "Select a section of background noise first."
                );
                self.launch(move |p| {
                    let data = rev.clip.samples(rev.focus.selection);
                    Ok(Finished::Learned(noise::learn(
                        data,
                        rev.clip.format,
                        false,
                        p,
                    )?))
                })
            }
            "save" => {
                let index: usize = serde_json::from_value(request["encoding"].clone())?;
                let encoding = *Encoding::ALL.get(index).context("Choose an encoding.")?;
                let spec = Export {
                    encoding,
                    format: output_format(request)?,
                    dither: request["dither"] == true,
                    kbps: serde_json::from_value(request["kbps"].clone())?,
                };
                let path = destination(request, encoding)?;
                let whole = !request["selection"]
                    .as_bool()
                    .context("Choose an export range.")?;
                let range = if whole {
                    0..rev.clip.frames()
                } else {
                    rev.focus.selection
                };
                ensure!(!range.is_empty(), "Select some audio to export.");
                self.launch(move |p| {
                    let report = codec::save(&path, &rev.clip, range, spec, p)?;
                    Ok(Finished::Saved(Receipt { path, report, spec }, whole))
                })
            }
            "edit" => {
                let edit = match request["action"].as_str().context("Choose an edit.")? {
                    "cut" => Edit::Cut,
                    "trim" => Edit::Trim,
                    "delete" => Edit::Delete,
                    "silence" => {
                        ensure!(
                            !rev.focus.selection.is_empty(),
                            "Select some audio to silence."
                        );
                        Edit::Effect(Effect::Silence)
                    }
                    "paste" => Edit::Paste(
                        self.clipboard
                            .clone()
                            .context("Copy or cut some audio first.")?,
                    ),
                    "insert" => {
                        let seconds = request["seconds"]
                            .as_f64()
                            .filter(|n| (0.001..=600.).contains(n))
                            .context("Insert between 0.001 and 600 seconds of silence.")?;
                        Edit::InsertSilence((seconds * rev.clip.format.rate as f64).round() as usize)
                    }
                    "convert" => Edit::Convert(output_format(request)?),
                    "effect" => {
                        Edit::Effect(effect(&request["effect"], self.document()?.print.clone())?)
                    }
                    _ => bail!("Unknown edit."),
                };
                let cut = matches!(edit, Edit::Cut)
                    .then(|| Clipboard::new(&rev))
                    .transpose()?;
                self.launch(move |p| Ok(Finished::Edited(edit.run(&rev, p)?, cut)))
            }
            _ => bail!("Unknown Wave command."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(engine: &mut Engine, request: Value) -> Result<Value> {
        let mut reply = engine.handle(&request)?;
        for _ in 0..1000 {
            if reply["pending"] == false {
                return Ok(reply);
            }
            thread::sleep(std::time::Duration::from_millis(2));
            reply = engine.handle(&json!({"op":"poll"}))?;
        }
        bail!("Synthetic Wave operation did not finish.")
    }

    fn fixture() -> Result<Engine> {
        let clip = Clip::new(
            Format {
                rate: 8000,
                channels: 1,
            },
            vec![0.5, -0.2, 0.7, 0.8],
            &Progress::default(),
        )?;
        Ok(Engine {
            session: None,
            document: Some(Document {
                source: "tones.wav".into(),
                codec: "PCM".into(),
                history: History::new(clip),
                print: None,
                last_export: None,
            }),
            clipboard: None,
            player: Player::default(),
            job: None,
            revision: 0,
        })
    }

    #[test]
    fn envelope_and_half_open_selection_keep_exact_frame_boundaries() -> Result<()> {
        let mut engine = fixture()?;
        let rows = engine.handle(&json!({"op":"waveform", "revision":0,"from":1,"to":3}))?;
        assert_eq!(rows[0].as_array().unwrap().len(), 2);
        assert!(rows[0][0][0].as_f64().unwrap() < 0.);
        let state = engine
            .handle(&json!({"op":"copy","revision":0,"location":{"start":1,"end":3,"cursor":3}}))?;
        assert_eq!(state["clip"]["end"], 3);
        assert_eq!(engine.clipboard.as_ref().unwrap().frames(), 2);
        assert!(
            engine
                .handle(
                    &json!({"op":"copy","revision":0,"location":{"start":1,"end":5,"cursor":3}})
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn editor_silence_requires_a_selection_and_revision_navigation_restores_samples() -> Result<()>
    {
        let mut engine = fixture()?;
        let mut request = json!({"op":"edit", "action":"silence", "revision":0,
            "location":{"start":1, "end":1, "cursor":1}});
        assert!(engine.handle(&request).is_err());
        request["location"]["end"] = json!(3);
        let state = complete(&mut engine, request.clone())?;
        assert_eq!(state["clip"]["saved"], false);
        let samples = |engine: &Engine| {
            engine
                .document()
                .unwrap()
                .history
                .current()
                .clip
                .samples(0..4)
                .to_vec()
        };
        assert_eq!(samples(&engine), [0.5, 0., 0., 0.8]);
        assert!(engine.handle(&request).is_err());
        let mut go =
            json!({"op":"history","revision":1, "index":0, "location":request["location"]});
        assert_eq!(engine.handle(&go)?["clip"]["saved"], true);
        assert_eq!(samples(&engine), [0.5, -0.2, 0.7, 0.8]);
        go["index"] = json!(1);
        go["revision"] = json!(2);
        engine.handle(&go)?;
        assert_eq!(samples(&engine), [0.5, 0., 0., 0.8]);
        Ok(())
    }

    #[test]
    fn selection_export_receipt_keeps_the_whole_edit_unsaved() -> Result<()> {
        let mut engine = fixture()?;
        engine.current_mut()?.saved = false;
        let folder = std::env::current_dir()?;
        let stem = format!(".wave-selection-test-{}", std::process::id());
        let path = folder.join(format!("{stem}.wav"));
        let request = json!({"op":"save", "selection":true, "revision":0,
            "location":{"start":1,"end":3,"cursor":1}, "folder":folder,"name":stem,
            "encoding":0, "rate":8000,"channels":1,"kbps":128,"dither":false});
        let state = complete(&mut engine, request)?;
        let metadata = path.metadata()?;
        std::fs::remove_file(&path)?;
        let receipt = &state["clip"]["lastExport"];
        assert_eq!(receipt["frames"], 2);
        assert_eq!(receipt["path"], json!(path));
        assert_eq!(receipt["bytes"], metadata.len());
        assert_eq!(state["clip"]["saved"], false);
        Ok(())
    }

    #[test]
    fn handoff_decodes_before_replacing_a_draft_and_preserves_audio_clipboard() -> Result<()> {
        let mut engine = fixture()?;
        let local = std::env::current_dir()?;
        let lock = tempfile::NamedTempFile::new_in(&local)?;
        engine.session = Some(lock.reopen()?);
        let stem = format!(".wave-handoff-{}", std::process::id());
        let location = json!({"start":1,"end":3,"cursor":1});
        engine.handle(&json!({"op":"copy","revision":0,"location":location}))?;
        let saved = complete(
            &mut engine,
            json!({
                "op":"save", "selection":true, "revision":0, "location":location, "folder":local,
                "name":stem, "encoding":0, "rate":8000, "channels":1, "kbps":128, "dither":false
            }),
        )?;
        let path = local.join(format!("{stem}.wav"));
        let result = complete(&mut engine, json!({"op":"open","paths":[path]}));
        std::fs::remove_file(path)?;
        let opened = result?;
        assert_eq!(
            opened["clip"]["source"],
            saved["clip"]["lastExport"]["path"]
        );
        assert_eq!(opened["clip"]["frames"], 2);
        assert_eq!(opened["playing"], false);
        assert_eq!(engine.clipboard.as_ref().unwrap().frames(), 2);
        engine.current_mut()?.saved = false;
        let invalid = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile_in(&local)?;
        assert!(
            complete(
                &mut engine,
                json!({"op":"open","paths":[invalid.path()],"discard":true})
            )
            .is_err()
        );
        assert!(!engine.current_mut()?.saved);
        assert_eq!(engine.current_mut()?.clip.frames(), 2);
        Ok(())
    }

    #[test]
    fn preview_and_playback_never_touch_a_device_without_consent() -> Result<()> {
        let mut engine = fixture()?;
        for op in ["preview", "play", "scrub"] {
            assert!(engine.handle(&json!({"op":op, "revision":0, "monitor":-10, "location":{"start":0,"end":4,"cursor":1}})).is_err());
        }
        assert!(engine.job.is_none() && engine.player.mode().is_none());
        Ok(())
    }

    #[test]
    fn scrub_bursts_fit_the_clip_even_at_the_right_boundary() -> Result<()> {
        assert_eq!(scrub_range(400, 8_000, 8_000)?, 400..1400);
        assert_eq!(scrub_range(8_000, 8_000, 8_000)?, 7_000..8_000);
        assert_eq!(scrub_range(3, 4, 8_000)?, 0..4);
        assert!(scrub_range(5, 4, 8_000).is_err());
        assert!(scrub_range(0, 0, 8_000).is_err());
        Ok(())
    }

    #[test]
    fn handoff_rejects_entire_invalid_selection_before_replacing_edits() -> Result<()> {
        let mut engine = fixture()?;
        engine.current_mut()?.saved = false;
        for paths in [
            json!([]),
            json!([r"C:\a.wav", r"C:\b.wav"]),
            json!([r"\\server\x.wav"]),
            json!([r"C:\input.exe"]),
            json!([r"C:\input.wav:stream.wav"]),
        ] {
            assert!(
                engine
                    .handle(&json!({"op":"open","paths": paths, "discard":true}))
                    .is_err()
            );
        }
        assert!(
            engine
                .handle(&json!({"op":"open","paths":[r"C:\test.WAV"]}))
                .is_err()
        );
        assert!(engine.job.is_none());
        assert!(!engine.current_mut()?.saved);
        Ok(())
    }

    #[test]
    fn export_is_confined_to_user_folder_and_invalid_settings_fail() {
        for name in [r"..\other", "a:b", ".", "", "Nul", "LPT1.notes", "Com²"] {
            assert!(
                destination(&json!({"folder":r"C:\Audio", "name":name}), Encoding::Wav16).is_err()
            );
        }
        assert!(
            effect(
                &json!({"kind":"noise","usePrint":true,"amount":18,"sensitivity":6,"smoothing":2}),
                None
            )
            .is_err()
        );
        assert!(effect(&json!({"kind":"gain","amount":999}), None).is_err());
    }
}
