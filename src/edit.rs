use crate::{
    audio::{Clip, Format, SAMPLE_LIMIT},
    dsp::{self, Effect},
    jobs::Progress,
};
use anyhow::{Result, ensure};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Focus {
    pub cursor: usize,
    pub selection: Range<usize>,
}

impl Focus {
    pub fn at(frame: usize) -> Self {
        Self {
            cursor: frame,
            selection: frame..frame,
        }
    }

    pub fn select(&mut self, anchor: usize, end: usize) {
        self.cursor = end;
        self.selection = anchor.min(end)..anchor.max(end);
    }

    pub fn anchor(&self) -> usize {
        if self.selection.is_empty() {
            self.cursor
        } else if self.cursor <= self.selection.start {
            self.selection.end
        } else {
            self.selection.start
        }
    }

    pub fn move_to(&mut self, frame: usize, extend: bool) {
        if extend {
            self.select(self.anchor(), frame);
        } else {
            *self = Self::at(frame);
        }
    }

    pub fn active(&self, frames: usize) -> Range<usize> {
        if self.selection.is_empty() {
            0..frames
        } else {
            self.selection.clone()
        }
    }

    pub fn insertion(&self) -> Range<usize> {
        if self.selection.is_empty() {
            self.cursor..self.cursor
        } else {
            self.selection.clone()
        }
    }
}

#[derive(Clone)]
pub struct Clipboard {
    source: Arc<Clip>,
    range: Range<usize>,
}

impl Clipboard {
    pub fn new(rev: &Revision) -> Result<Self> {
        ensure!(
            !rev.focus.selection.is_empty(),
            "Drag across the waveform to select audio first."
        );
        Ok(Self {
            source: rev.clip.clone(),
            range: rev.focus.selection.clone(),
        })
    }

    pub fn frames(&self) -> usize {
        self.range.len()
    }

    pub fn format(&self) -> Format {
        self.source.format
    }
}

#[derive(Clone)]
pub struct Revision {
    pub clip: Arc<Clip>,
    pub focus: Focus,
    pub label: String,
    pub saved: bool,
}

impl Revision {
    pub fn preview(&self, effect: &Effect, progress: &Progress) -> Result<(Clip, usize)> {
        let range = self.focus.active(self.clip.frames());
        ensure!(!range.is_empty(), "Select some audio first");
        let format = self.clip.format;
        let length = format.rate as usize * 8;
        let start = if range.contains(&self.focus.cursor) && self.focus.cursor > range.start {
            self.focus.cursor
        } else if matches!(effect, Effect::Fade { out: true, .. }) {
            range.end.saturating_sub(length).max(range.start)
        } else {
            range.start
        };
        let end = (start + length).min(range.end);
        // Render the actual scope before extracting the audition: normalizing,
        // fades, filters and noise estimation depend on the surrounding audio.
        let mut data = format.allocate(range.len())?;
        data.extend_from_slice(self.clip.samples(range.clone()));
        effect.apply(&mut data, format, progress)?;
        let from = (start - range.start) * format.channels;
        let to = (end - range.start) * format.channels;
        Ok((Clip::new(format, data[from..to].to_vec(), progress)?, start))
    }
}

pub struct History {
    pub revisions: Vec<Revision>,
    pub index: usize,
}

impl History {
    pub fn new(clip: Clip) -> Self {
        let original = Revision {
            clip: Arc::new(clip),
            focus: Focus::default(),
            label: "Open original".into(),
            saved: true,
        };
        Self {
            revisions: vec![original],
            index: 0,
        }
    }

    pub fn current(&self) -> &Revision {
        &self.revisions[self.index]
    }

    pub fn current_mut(&mut self) -> &mut Revision {
        &mut self.revisions[self.index]
    }

    pub fn commit(&mut self, revision: Revision) {
        self.revisions.truncate(self.index + 1);
        self.revisions.push(revision);
        let mut samples = 0;
        let mut keep = 0;
        for rev in self.revisions.iter().rev() {
            samples += rev.clip.frames() * rev.clip.format.channels;
            if samples > SAMPLE_LIMIT * 2 || keep == 33 {
                break;
            }
            keep += 1;
        }
        self.revisions.drain(..self.revisions.len() - keep);
        self.index = keep - 1;
    }

    pub fn go(&mut self, index: usize) -> Result<()> {
        ensure!(
            index < self.revisions.len(),
            "No more edits in this direction"
        );
        self.index = index;
        Ok(())
    }
}

pub enum Edit {
    Delete,
    Cut,
    Trim,
    Paste(Clipboard),
    InsertSilence(usize),
    Effect(Effect),
    Convert(Format),
}

impl Edit {
    pub fn run(self, rev: &Revision, progress: &Progress) -> Result<Revision> {
        progress.begin("Editing waveform")?;
        let clip = &rev.clip;
        let format = clip.format;
        let frames = clip.frames();
        let span = rev.focus.insertion();
        ensure!(
            span.start <= span.end && span.end <= frames,
            "The selection is outside the clip"
        );
        let (label, output, data, focus) = match self {
            Self::Delete | Self::Cut | Self::Trim => {
                ensure!(!span.is_empty(), "Select some audio first");
                if matches!(self, Self::Trim) {
                    ensure!(span.len() < frames, "The entire clip is already selected");
                    let mut data = format.allocate(span.len())?;
                    data.extend_from_slice(clip.samples(span));
                    ("Trim to selection".into(), format, data, Focus::default())
                } else {
                    let mut data = format.allocate(frames - span.len())?;
                    data.extend_from_slice(clip.samples(0..span.start));
                    data.extend_from_slice(clip.samples(span.end..frames));
                    let label = if matches!(self, Self::Cut) {
                        "Cut"
                    } else {
                        "Delete"
                    };
                    (label.into(), format, data, Focus::at(span.start))
                }
            }
            Self::Paste(buffer) => {
                let source = buffer.source.samples(buffer.range);
                let converted = dsp::convert(source, buffer.source.format, format, progress)?;
                let count = converted.len() / format.channels;
                let mut data = format.allocate(frames - span.len() + count)?;
                data.extend_from_slice(clip.samples(0..span.start));
                data.extend_from_slice(&converted);
                data.extend_from_slice(clip.samples(span.end..frames));
                let end = span.start + count;
                (
                    "Paste".into(),
                    format,
                    data,
                    Focus {
                        cursor: end,
                        selection: span.start..end,
                    },
                )
            }
            Self::InsertSilence(count) => {
                ensure!(count > 0, "Silence must be at least one frame");
                let cursor = rev.focus.cursor;
                let mut data = format.allocate(frames.saturating_add(count))?;
                data.extend_from_slice(clip.samples(0..cursor));
                data.resize((cursor + count) * format.channels, 0.);
                data.extend_from_slice(clip.samples(cursor..frames));
                let end = cursor + count;
                (
                    "Insert silence".into(),
                    format,
                    data,
                    Focus {
                        cursor: end,
                        selection: cursor..end,
                    },
                )
            }
            Self::Effect(effect) => {
                let mut data = format.allocate(frames)?;
                data.extend_from_slice(clip.samples(0..frames));
                let range = rev.focus.active(frames);
                let target = &mut data[range.start * format.channels..range.end * format.channels];
                effect.apply(target, format, progress)?;
                (effect.label(), format, data, rev.focus.clone())
            }
            Self::Convert(output) => {
                ensure!(
                    output != format,
                    "Choose a different sample rate or channel layout"
                );
                let data =
                    dsp::convert(clip.samples(0..frames), format, output, progress)?.into_owned();
                let scaled = |frame| dsp::rescaled(frame, format.rate, output.rate);
                let focus = Focus {
                    cursor: scaled(rev.focus.cursor),
                    selection: scaled(span.start)..scaled(span.end),
                };
                (
                    format!("Convert · {}", output.describe()),
                    output,
                    data,
                    focus,
                )
            }
        };
        Ok(Revision {
            clip: Arc::new(Clip::new(output, data, progress)?),
            focus,
            label,
            saved: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<History> {
        Ok(History::new(Clip::new(
            Format {
                rate: 16_000,
                channels: 2,
            },
            vec![0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4],
            &Progress::default(),
        )?))
    }

    #[test]
    fn preview_uses_actual_fade_length_without_mutating_source() -> Result<()> {
        let progress = Progress::default();
        let mut history = History::new(Clip::new(
            Format {
                rate: 8000,
                channels: 1,
            },
            vec![1.; 100_000],
            &progress,
        )?);
        history.current_mut().focus.select(1000, 97_000);
        let fade = Effect::Fade {
            out: true,
            curved: false,
        };
        let (preview, start) = history.current().preview(&fade, &progress)?;
        let applied = Edit::Effect(fade).run(history.current(), &progress)?;
        assert_eq!(start, 33_000);
        assert_eq!(
            preview.samples(0..64_000),
            applied.clip.samples(33_000..97_000)
        );
        assert_eq!(history.current().clip.at(96_999, 0), 1.);
        Ok(())
    }

    #[test]
    fn cut_paste_trim_undo_and_branch_are_sample_accurate() -> Result<()> {
        let p = Progress::default();
        let mut history = fixture()?;
        history.current_mut().focus.select(3, 1);
        let buffer = Clipboard::new(history.current())?;
        history.commit(Edit::Cut.run(history.current(), &p)?);
        assert_eq!(history.current().clip.samples(0..2), [0.1, -0.1, 0.4, -0.4]);
        assert_eq!(history.current().focus, Focus::at(1));
        history.commit(Edit::Paste(buffer).run(history.current(), &p)?);
        assert_eq!(
            history.current().clip.samples(0..4),
            history.revisions[0].clip.samples(0..4)
        );
        history.commit(Edit::Trim.run(history.current(), &p)?);
        assert_eq!(history.current().clip.samples(0..2), [0.2, -0.2, 0.3, -0.3]);
        history.go(1)?;
        history.go(2)?;
        assert_eq!(history.current().focus.selection, 1..3);
        history.go(1)?;
        history.current_mut().focus.select(0, 1);
        history.commit(Edit::Effect(Effect::Silence).run(history.current(), &p)?);
        assert!(history.go(3).is_err());
        assert_eq!(history.current().clip.samples(0..2), [0., 0., 0.4, -0.4]);
        Ok(())
    }

    #[test]
    fn empty_timeline_accepts_resampled_clipboard_and_failures_leave_baseline_intact() -> Result<()>
    {
        let mut editor = fixture()?;
        let p = Progress::default();
        assert!(Edit::Delete.run(editor.current(), &p).is_err());
        editor.current_mut().focus.select(0, 4);
        let buffer = Clipboard::new(editor.current())?;
        editor.commit(Edit::Delete.run(editor.current(), &p)?);
        assert_eq!(editor.current().clip.frames(), 0);
        editor.commit(
            Edit::Convert(Format {
                rate: 48_000,
                channels: 1,
            })
            .run(editor.current(), &p)?,
        );
        editor.commit(Edit::Paste(buffer).run(editor.current(), &p)?);
        assert_eq!(editor.current().clip.frames(), 12);
        assert_eq!(editor.current().clip.peak(), 0.);
        p.cancel();
        assert!(Edit::Delete.run(editor.current(), &p).is_err());
        assert_eq!(editor.current().clip.frames(), 12);
        Ok(())
    }
}
