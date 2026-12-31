use crate::{
    timeline::Timeline,
    tools::{EXPORT, Inspector, PAGES, Receipt, Tools},
};
use anyhow::{Context as _, Result, bail, ensure};
use pulse_ui::{self as kit, Palette, Shell, eframe, egui::*};
use std::{path::PathBuf, sync::Arc, time::Duration};
use wave::{
    audio::{Clip, Format},
    codec::{self, INPUTS},
    dsp::Effect,
    edit::{Clipboard, Edit, Focus, History, Revision},
    jobs::{Job, Progress},
    noise::{self, Profile},
    player::{Mode, Player},
};

#[derive(Default)]
pub enum Action {
    #[default]
    None,
    Open,
    ShowExport,
    Export,
    Reveal,
    Play,
    Stop,
    Scrub(usize),
    All,
    Clear,
    Copy,
    Paste,
    Undo,
    Redo,
    Restore(usize),
    Edit(Edit),
    Learn,
    Preview(Effect),
}

enum Intent {
    Open(PathBuf),
    Close,
}

enum Completed {
    Open(PathBuf, Clip, String),
    Edit(Revision, Option<Clipboard>),
    Learned(Profile),
    Preview(Clip, usize),
    Export(Receipt, bool),
}

struct Document {
    path: PathBuf,
    codec: String,
    history: History,
    timeline: Timeline,
    tools: Tools,
}

impl Document {
    fn new(path: PathBuf, clip: Clip, codec: String) -> Self {
        Self {
            path,
            codec,
            tools: Tools::new(clip.format),
            timeline: Timeline::new(clip.frames()),
            history: History::new(clip),
        }
    }

    fn refresh(&mut self, before: Format, old_frames: usize) {
        let rev = self.history.current();
        let frames = rev.clip.frames();
        if rev.clip.format != before {
            self.tools.changed_format(rev.clip.format);
        }
        if rev.focus.selection.is_empty() {
            self.tools.selection_only = false;
        }
        if frames != old_frames || rev.clip.format.rate != before.rate {
            self.timeline.visible = 0..frames;
        } else {
            self.timeline.reveal(rev.focus.cursor, frames);
        }
    }

    fn panels(
        &mut self,
        ui: &mut Ui,
        t: Palette,
        player: &mut Player,
        clipboard: Option<&Clipboard>,
        page: usize,
        action: &mut Action,
    ) {
        let available = ui.available_size();
        let height = available.y.max(425.);
        let stacked = available.x < 628.;
        let mut panels = |ui: &mut Ui| {
            let width = ui.available_width();
            let side = if stacked {
                width
            } else {
                (width * 0.325).clamp(232., 300.)
            };
            let left = if stacked { width } else { width - side - 12. };
            let mut draw = |ui: &mut Ui| {
                ui.allocate_ui_with_layout(
                    vec2(left, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        self.timeline.show(
                            ui,
                            t,
                            self.history.current_mut(),
                            player,
                            height,
                            action,
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(side, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        self.tools.show(
                            ui,
                            t,
                            Inspector {
                                history: &self.history,
                                clipboard,
                                page,
                                height,
                            },
                            action,
                        );
                    },
                );
            };
            if stacked {
                draw(ui);
            } else {
                ui.spacing_mut().item_spacing.x = 12.;
                ui.horizontal_top(draw);
            }
        };
        if stacked || available.y < height {
            ScrollArea::vertical().id_salt("studio").show(ui, panels);
        } else {
            panels(ui);
        }
    }
}

pub struct Wave {
    shell: Shell,
    page: usize,
    doc: Option<Document>,
    clipboard: Option<Clipboard>,
    player: Player,
    paste_sent: bool,
    job: Option<Job<Completed>>,
    error: Option<String>,
    confirm: Option<Intent>,
    closing: bool,
    allow_close: bool,
}

impl Wave {
    pub fn new(shell: Shell) -> Self {
        Self {
            shell,
            page: 0,
            doc: None,
            clipboard: None,
            player: Player::default(),
            paste_sent: false,
            job: None,
            error: None,
            confirm: None,
            closing: false,
            allow_close: false,
        }
    }

    fn dirty(&self) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|doc| !doc.history.current().saved)
    }

    fn fail(&mut self, error: impl std::fmt::Display) {
        self.error = Some(format!("{error:#}"));
    }

    fn work(
        &mut self,
        ctx: &Context,
        run: impl FnOnce(&Progress) -> Result<Completed> + Send + 'static,
    ) -> Result<()> {
        ensure!(
            self.job.is_none(),
            "Wait for the current operation or cancel it first."
        );
        self.player.pause();
        self.error = None;
        self.job = Some(Job::start(ctx, run)?);
        ctx.request_repaint();
        Ok(())
    }

    fn request(&mut self, ctx: &Context, intent: Intent) -> Result<()> {
        self.player.pause();
        if self.dirty() {
            self.confirm = Some(intent);
            Ok(())
        } else {
            self.proceed(ctx, intent)
        }
    }

    fn proceed(&mut self, ctx: &Context, intent: Intent) -> Result<()> {
        match intent {
            Intent::Open(path) => self.work(ctx, move |progress| {
                let (clip, codec) = codec::open(&path, progress)
                    .with_context(|| format!("Cannot open {}", path.display()))?;
                Ok(Completed::Open(path, clip, codec))
            }),
            Intent::Close => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                Ok(())
            }
        }
    }

    fn poll(&mut self, ctx: &Context) -> Result<()> {
        if let Some(pos) = self.player.tick()?
            && let Some(doc) = &mut self.doc
        {
            let rev = doc.history.current_mut();
            doc.timeline.levels = pos.levels;
            let cursor = match pos.mode {
                Mode::Play => Some(pos.frame),
                Mode::Preview(start) => Some(if pos.finished {
                    start
                } else {
                    start + pos.frame
                }),
                Mode::Scrub => None,
            };
            if let Some(point) = cursor {
                rev.focus.cursor = point.min(rev.clip.frames());
                if doc.timeline.follow {
                    doc.timeline.reveal(rev.focus.cursor, rev.clip.frames());
                }
            }
            if !pos.finished {
                ctx.request_repaint_after(Duration::from_millis(24));
            }
        }
        let Some(job) = &self.job else { return Ok(()) };
        let done = job.poll();
        if matches!(done, Ok(None)) {
            ctx.request_repaint_after(Duration::from_millis(65));
            return Ok(());
        }
        let cancelled = job.progress.cancelled();
        self.job = None;
        if cancelled && !matches!(done, Ok(Some(Completed::Export(..)))) {
            self.shell
                .notice("Cancelled · The timeline was not changed.");
            return Ok(());
        }
        match done?.unwrap() {
            Completed::Open(path, clip, codec) => {
                self.doc = Some(Document::new(path, clip, codec));
            }
            Completed::Edit(revision, cut) => {
                let doc = self.doc.as_mut().unwrap();
                let prior = doc.history.current().clip.clone();
                self.shell
                    .notice(format!("{} · Ctrl+Z to undo", revision.label));
                doc.history.commit(revision);
                doc.refresh(prior.format, prior.frames());
                if let Some(cut) = cut {
                    self.clipboard = Some(cut);
                }
            }
            Completed::Learned(profile) => {
                let doc = self.doc.as_mut().unwrap();
                doc.tools.profile = Some(Arc::new(profile));
                doc.tools.use_print = true;
                let focus = &mut doc.history.current_mut().focus;
                *focus = Focus::at(focus.selection.start);
                self.shell.notice("Print learned. Selection cleared; reduce the whole clip or select a new region.");
            }
            Completed::Preview(clip, start) => {
                let frames = clip.frames();
                self.player
                    .start(Arc::new(clip), 0..frames, 0, Mode::Preview(start))?;
                ctx.request_repaint();
            }
            Completed::Export(receipt, whole) => {
                let doc = self.doc.as_mut().unwrap();
                if whole {
                    doc.history.current_mut().saved = true;
                }
                let message = if receipt.report.clipped > 0 {
                    format!(
                        "Saved · {} samples clipped. Normalize and export again if needed.",
                        receipt.report.clipped
                    )
                } else {
                    format!(
                        "Saved {} · {}",
                        receipt.spec.encoding.name(),
                        kit::bytes(receipt.report.bytes)
                    )
                };
                self.shell.notice(message);
                doc.tools.last_export = Some(receipt);
            }
        }
        Ok(())
    }

    fn export(&mut self, ctx: &Context) -> Result<()> {
        let Some(doc) = &self.doc else {
            bail!("Open audio first")
        };
        self.player.pause();
        let revision = doc.history.current();
        let clip = revision.clip.clone();
        let spec = doc.tools.export;
        let selection = doc.tools.selection_only;
        let range = if selection {
            revision.focus.selection.clone()
        } else {
            0..clip.frames()
        };
        ensure!(!range.is_empty(), "There is no audio in the chosen range");
        self.page = EXPORT;
        let ext = spec.encoding.extension();
        let source = doc.path.file_stem().unwrap_or_default().to_string_lossy();
        let suffix = if selection { "selection" } else { "edit" };
        let mut dialog = rfd::FileDialog::new()
            .set_title("Export a new audio file")
            .set_file_name(format!("{source}-{suffix}.{ext}"))
            .add_filter(spec.encoding.name(), &[ext]);
        if let Some(parent) = doc.path.parent() {
            dialog = dialog.set_directory(parent);
        }
        if let Some(path) = dialog.save_file() {
            let path = spec.encoding.destination(path)?;
            self.work(ctx, move |progress| {
                let report = codec::save(&path, &clip, range, spec, progress)
                    .with_context(|| format!("Cannot export {}", path.display()))?;
                Ok(Completed::Export(
                    Receipt { path, spec, report },
                    !selection,
                ))
            })?;
        }
        Ok(())
    }

    fn dispatch(&mut self, ctx: &Context, action: Action) -> Result<()> {
        if matches!(action, Action::None) {
            return Ok(());
        }
        if matches!(action, Action::Open) {
            self.player.pause();
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Open audio in Rusty Wave")
                .add_filter("Audio", INPUTS)
                .pick_file()
            {
                self.request(ctx, Intent::Open(path))?;
            }
            return Ok(());
        }
        let Some(doc) = &mut self.doc else {
            return Ok(());
        };
        let rev = doc.history.current_mut();
        let clip = &rev.clip;
        let total = clip.frames();
        let focus = &mut rev.focus;
        match action {
            Action::None | Action::Open => unreachable!(),
            Action::ShowExport => self.page = EXPORT,
            Action::Export => return self.export(ctx),
            Action::Reveal => {
                if let Some(last) = &doc.tools.last_export {
                    kit::native::reveal(&last.path).context("Cannot show this file in Explorer")?;
                }
            }
            Action::Play => {
                if self.player.mode().is_some() {
                    self.player.pause();
                } else {
                    let bounds = focus.active(total);
                    let start = if bounds.contains(&focus.cursor) {
                        focus.cursor
                    } else {
                        bounds.start
                    };
                    self.player.start(clip.clone(), bounds, start, Mode::Play)?;
                }
            }
            Action::Stop => {
                self.player.pause();
                focus.cursor = focus.active(total).start;
                doc.timeline.reveal(focus.cursor, total);
            }
            Action::Scrub(frame) => {
                let size = clip.format.rate as usize / 8;
                let start = frame.min(total.saturating_sub(size));
                self.player.start(
                    clip.clone(),
                    start..(start + size).min(total),
                    start,
                    Mode::Scrub,
                )?;
            }
            Action::All => {
                self.player.pause();
                focus.select(0, total);
            }
            Action::Clear => {
                self.player.pause();
                *focus = Focus::at(focus.cursor);
            }
            Action::Copy => {
                let buffer = Clipboard::new(rev)?;
                self.shell
                    .notice(format!("Copied {} frames to Wave.", buffer.frames()));
                self.clipboard = Some(buffer);
            }
            Action::Paste => {
                let buffer = self
                    .clipboard
                    .clone()
                    .context("Select and copy audio in Wave first.")?;
                return self.dispatch(ctx, Action::Edit(Edit::Paste(buffer)));
            }
            Action::Undo | Action::Redo | Action::Restore(_) => {
                self.player.pause();
                let before = clip.format;
                let index = match action {
                    Action::Undo => doc
                        .history
                        .index
                        .checked_sub(1)
                        .context("Nothing to undo")?,
                    Action::Redo => doc.history.index + 1,
                    Action::Restore(index) => index,
                    _ => unreachable!(),
                };
                doc.history.go(index)?;
                doc.refresh(before, total);
                self.error = None;
            }
            Action::Edit(edit) => {
                let cut = if matches!(edit, Edit::Cut) {
                    Some(Clipboard::new(rev)?)
                } else {
                    None
                };
                let rev = rev.clone();
                self.work(ctx, move |p| Ok(Completed::Edit(edit.run(&rev, p)?, cut)))?;
            }
            Action::Learn => {
                let clip = clip.clone();
                let range = focus.selection.clone();
                self.work(ctx, move |p| {
                    let profile = noise::learn(clip.samples(range), clip.format, false, p)?;
                    Ok(Completed::Learned(profile))
                })?;
            }
            Action::Preview(effect) => {
                let rev = rev.clone();
                self.work(ctx, move |p| {
                    let (clip, start) = rev.preview(&effect, p)?;
                    Ok(Completed::Preview(clip, start))
                })?;
            }
        }
        ctx.request_repaint();
        Ok(())
    }

    fn keyboard(&mut self, ctx: &Context, paste: bool) -> Action {
        if ctx.wants_keyboard_input()
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || Popup::is_any_open(ctx)
        {
            return Action::None;
        }
        let key = |mods, key| ctx.input_mut(|i| i.consume_key(mods, key));
        let ctrl = Modifiers::CTRL;
        let plain = Modifiers::NONE;
        if key(ctrl, Key::O) {
            return Action::Open;
        }
        let Some(doc) = &mut self.doc else {
            return Action::None;
        };
        let rev = doc.history.current_mut();
        let total = rev.clip.frames();
        let cursor = rev.focus.cursor;
        if key(ctrl | Modifiers::SHIFT, Key::Z) || key(ctrl, Key::Y) {
            Action::Redo
        } else if key(ctrl, Key::Z) {
            Action::Undo
        } else if key(ctrl, Key::S) {
            Action::Export
        } else if key(ctrl, Key::E) {
            Action::ShowExport
        } else if key(ctrl, Key::A) {
            Action::All
        } else if key(ctrl, Key::T) {
            Action::Edit(Edit::Trim)
        } else if key(ctrl, Key::C) || ctx.input(|i| i.events.contains(&Event::Copy)) {
            Action::Copy
        } else if key(ctrl, Key::X) || ctx.input(|i| i.events.contains(&Event::Cut)) {
            Action::Edit(Edit::Cut)
        } else if key(ctrl, Key::V) || paste {
            Action::Paste
        } else if key(plain, Key::Delete) || key(plain, Key::Backspace) {
            Action::Edit(Edit::Delete)
        } else if key(plain, Key::Escape) {
            Action::Clear
        } else if key(plain, Key::Space) {
            Action::Play
        } else {
            let extend = ctx.input(|i| i.modifiers.shift);
            let mods = if extend { Modifiers::SHIFT } else { plain };
            let point = if key(mods, Key::Home) {
                Some(0)
            } else if key(mods, Key::End) {
                Some(total)
            } else if key(mods, Key::ArrowLeft) {
                Some(cursor.saturating_sub(1))
            } else if key(mods, Key::ArrowRight) {
                Some((cursor + 1).min(total))
            } else {
                None
            };
            if let Some(point) = point {
                self.player.pause();
                rev.focus.move_to(point, extend);
                doc.timeline.reveal(point, total);
            } else if key(plain, Key::Minus) {
                doc.timeline.zoom(0.5, cursor, total);
            } else if key(mods, Key::Plus) || key(mods, Key::Equals) {
                doc.timeline.zoom(2., cursor, total);
            } else if key(plain, Key::Num0) {
                doc.timeline.visible = 0..total;
            }
            Action::None
        }
    }

    fn dialog(&mut self, ctx: &Context) {
        let Some(intent) = &self.confirm else { return };
        let discard = if matches!(intent, Intent::Open(_)) {
            "Discard & open"
        } else {
            "Discard & exit"
        };
        let t = self.shell.t;
        let mut proceed = false;
        let done = kit::dialog(ctx, t, "Unexported edits", |ui| {
            ui.label("This timeline has edits that haven’t been exported. The original file is unchanged.");
            ui.horizontal_wrapped(|ui| {
                if kit::primary(ui, t, "Review export").clicked() {
                    self.page = EXPORT;
                    return true;
                }
                if ui.button(discard).clicked() {
                    proceed = true;
                    return true;
                }
                ui.button("Cancel").clicked()
            })
            .inner
        });
        if done {
            let intent = self.confirm.take().unwrap();
            if proceed && let Err(error) = self.proceed(ctx, intent) {
                self.fail(error);
            }
        }
    }

    fn header(&self, ui: &mut Ui, action: &mut Action) {
        let t = self.shell.t;
        let Some(doc) = &self.doc else {
            kit::header(ui, PAGES[self.page].1, |ui| {
                if ui.button("Open audio…").on_hover_text("Ctrl+O").clicked() {
                    *action = Action::Open;
                }
            });
            return;
        };
        let rev = doc.history.current();
        let name = doc.path.file_name().unwrap_or_default().to_string_lossy();
        let state = if !rev.saved {
            "Edited"
        } else if doc.history.index == 0 {
            "Loaded"
        } else {
            "Exported"
        };
        let detail = format!(
            "{}  ·  {}  ·  {state}",
            doc.codec,
            rev.clip.format.describe()
        );
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 335.).max(100.);
            ui.allocate_ui_with_layout(vec2(width, 48.), Layout::top_down(Align::Min), |ui| {
                ui.set_min_width(width);
                ui.spacing_mut().item_spacing.y = 2.;
                ui.add(Label::new(RichText::new(name).font(kit::bold(21.))).truncate())
                    .on_hover_text(doc.path.display().to_string());
                ui.add(Label::new(kit::small(t, &detail)).truncate())
                    .on_hover_text(detail);
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let export = self.page == EXPORT;
                if kit::primary(ui, t, if export { "Save copy…" } else { "Export" })
                    .on_hover_text(if export {
                        "Ctrl+S · Save to a new file"
                    } else {
                        "Ctrl+E · Choose conversion and export settings"
                    })
                    .clicked()
                {
                    *action = if export {
                        Action::Export
                    } else {
                        Action::ShowExport
                    };
                }
                if ui
                    .add_enabled(
                        doc.history.index + 1 < doc.history.revisions.len(),
                        Button::new("Redo"),
                    )
                    .on_hover_text("Ctrl+Y")
                    .clicked()
                {
                    *action = Action::Redo;
                }
                if ui
                    .add_enabled(doc.history.index > 0, Button::new("Undo"))
                    .on_hover_text("Ctrl+Z")
                    .clicked()
                {
                    *action = Action::Undo;
                }
                if ui.button("Open…").on_hover_text("Ctrl+O").clicked() {
                    *action = Action::Open;
                }
            });
        });
    }

    fn status(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        if let Some(job) = &self.job {
            let (stage, part) = job.progress.snapshot();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if job.progress.cancelled() {
                    "Cancelling…"
                } else {
                    stage
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(!job.progress.cancelled(), Button::new("Cancel"))
                        .clicked()
                    {
                        job.progress.cancel();
                    }
                    if part > 0. {
                        ui.add(ProgressBar::new(part).show_percentage());
                    }
                });
            });
        }
        if let Some(message) = &self.error {
            let close = Frame::NONE
                .fill(t.panel)
                .inner_margin(9)
                .corner_radius(8)
                .stroke(Stroke::new(1_f32, t.danger))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        let dismiss = ui.small_button("Dismiss").clicked();
                        ScrollArea::vertical()
                            .id_salt("error")
                            .max_height(76.)
                            .show(ui, |ui| {
                                ui.add(
                                    Label::new(RichText::new(message).color(t.danger))
                                        .wrap()
                                        .selectable(true),
                                );
                            });
                        dismiss
                    })
                    .inner
                })
                .inner;
            if close {
                self.error = None;
            }
        }
    }

    fn inputs(&mut self, ctx: &Context) -> Result<Action> {
        let paste = ctx.input(|i| audio_paste(&mut self.paste_sent, &i.events));
        if let Some(path) = incoming(ctx)? {
            ensure!(
                self.job.is_none() && self.confirm.is_none(),
                "Finish or cancel the current operation, then drop your file."
            );
            self.request(ctx, Intent::Open(path))?;
            return Ok(Action::None);
        }
        if self.confirm.is_none() && self.job.is_none() && !self.allow_close {
            return Ok(self.keyboard(ctx, paste));
        }
        Ok(Action::None)
    }
}

fn incoming(ctx: &Context) -> Result<Option<PathBuf>> {
    let mut files = pulse_ui::dropped(ctx);
    ensure!(
        files.len() <= 1,
        "Open one audio file at a time. To combine files, copy a selection, open the next file, and paste."
    );
    Ok(files.pop())
}

// egui-winit consumes Ctrl+V presses, but emits Paste only for nonempty
// system text. Use the release as a fallback for Wave's own audio clipboard.
fn audio_paste(sent: &mut bool, events: &[Event]) -> bool {
    let mut paste = false;
    for event in events {
        match event {
            Event::Paste(_) => {
                *sent = true;
                paste = true;
            }
            Event::Key {
                key: Key::V,
                pressed: false,
                modifiers,
                ..
            } => {
                paste |= !*sent && modifiers.ctrl;
                *sent = false;
            }
            Event::WindowFocused(false) => *sent = false,
            _ => {}
        }
    }
    paste
}

fn welcome(ui: &mut Ui, t: Palette, page: usize, action: &mut Action) {
    let title = [
        "Edit a waveform",
        "Clean a recording",
        "Shape your sound",
        "Convert a local file",
        "Review editing history",
    ][page];
    let guide = [
        "Drag across the waveform to select. Type exact frame numbers, trim, paste or make a loop.",
        "Learn a print from background noise, or estimate noise from quieter passages. Preview before applying.",
        "Use gain, normalization, fades, compression and filters on a selection or an entire clip.",
        "Choose the output format, sample rate and channel layout. Save the whole clip or a selection.",
        "Open audio and make an edit. Each change is a step you can revisit, undo or redo.",
    ][page];
    ScrollArea::vertical().id_salt("welcome").show(ui, |ui| {
        kit::panel(ui, t, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(22.);
                ui.label(
                    RichText::new(PAGES[page].0)
                        .font(kit::symbol(38.))
                        .color(t.accent),
                );
                ui.heading(title);
                ui.label("Drop one audio file here or choose a file on this PC.");
                if kit::primary(ui, t, "Open audio…")
                    .on_hover_text("Ctrl+O")
                    .clicked()
                {
                    *action = Action::Open;
                }
                ui.label(kit::small(
                    t,
                    "WAV  ·  FLAC  ·  AIFF  ·  MP3  ·  Ogg Vorbis  ·  AAC  ·  M4A  ·  CAF",
                ));
                ui.add_space(22.);
            });
        });
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Getting started"));
            ui.label(guide);
            ui.label(kit::small(
                t,
                "Edits stay in memory. Export creates a new file and leaves the source untouched.",
            ));
            ui.label(kit::small(
                t,
                "Open Worksets → Guide for shortcuts, format details and limits.",
            ));
        });
    });
}

impl eframe::App for Wave {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        if let Err(error) = self.poll(ctx) {
            self.fail(error);
        }

        if !self.allow_close && ctx.input(|i| i.viewport().close_requested()) {
            self.player.pause();
            if self.job.is_none() && !self.dirty() {
                return;
            }
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
            if let Some(job) = &self.job {
                job.progress.cancel();
            }
        }
        if self.closing && self.job.is_none() {
            self.closing = false;
            if let Err(e) = self.request(ctx, Intent::Close) {
                self.fail(e);
            }
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            &PAGES,
            "Ctrl+O   Open audio\nSpace   Play / pause",
        );
        let mut action = self.inputs(ctx).unwrap_or_else(|e| {
            self.fail(e);
            Action::None
        });
        let t = self.shell.t;
        kit::body(t).show(ctx, |ui| {
            self.status(ui);
            let enabled = self.confirm.is_none() && self.job.is_none() && !self.allow_close;
            ui.add_enabled_ui(enabled, |ui| {
                self.header(ui, &mut action);
                if let Some(doc) = &mut self.doc {
                    doc.panels(
                        ui,
                        t,
                        &mut self.player,
                        self.clipboard.as_ref(),
                        self.page,
                        &mut action,
                    );
                } else {
                    welcome(ui, t, self.page, &mut action);
                }
            });
        });
        if let Err(error) = self.dispatch(ctx, action) {
            self.fail(error);
            ctx.request_repaint();
        }
        self.dialog(ctx);
        self.shell.finish(ctx);
        let count = ctx.input(|i| i.raw.hovered_files.len());
        if count > 0 {
            let p = ctx.layer_painter(LayerId::new(Order::Foreground, "file-drop".into()));
            let rect = ctx.content_rect().shrink(8.);
            let ok = count == 1 && self.job.is_none() && self.confirm.is_none();
            let color = if ok { t.accent } else { t.warning };
            p.rect_stroke(rect, 12, Stroke::new(3_f32, color), StrokeKind::Inside);
            p.rect_filled(
                Rect::from_center_size(rect.center(), vec2(360., 64.)),
                10,
                t.panel,
            );
            let message = if ok {
                "Drop to open audio"
            } else if count > 1 {
                "Drop just one audio file"
            } else {
                "Finish the current operation first"
            };
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                message,
                kit::bold(18.),
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multiple_file_drop_does_not_open_an_arbitrary_file() -> Result<()> {
        let ctx = Context::default();
        let path = std::env::current_dir()?.join("headless audio.wav");
        let batch = |count| {
            let file = DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            };
            let input = RawInput {
                dropped_files: vec![file; count],
                ..Default::default()
            };
            ctx.begin_pass(input);
            let result = incoming(&ctx);
            let _ = ctx.end_pass();
            result
        };
        assert!(batch(2).is_err());
        assert_eq!(batch(0)?, None);
        assert_eq!(batch(1)?, Some(path));
        Ok(())
    }

    #[test]
    fn audio_paste_works_without_system_text_and_never_pastes_twice() {
        let mut sent = false;
        let release = [Event::Key {
            key: Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::CTRL,
        }];
        assert!(audio_paste(&mut sent, &release));
        assert!(audio_paste(&mut sent, &[Event::Paste("text".into())]));
        assert!(!audio_paste(&mut sent, &release));
    }

    #[test]
    fn studio_panels_fit_narrow_and_standard_windows_in_both_themes() -> Result<()> {
        let format = Format {
            rate: 44_100,
            channels: 2,
        };
        let clip = Clip::new(format, vec![0.1; 20_000], &Progress::default())?;
        let mut doc = Document::new("fixture.wav".into(), clip, "PCM".into());
        doc.history.current_mut().focus.select(1000, 8500);
        let mut player = Player::default();
        let ctx = Context::default();
        kit::fonts(&ctx);
        for (size, light) in [(vec2(658., 440.), true), (vec2(858., 630.), false)] {
            let t = Palette::new(light, "Wave");
            t.apply(&ctx, light);
            for page in 0..PAGES.len() {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        let mut action = Action::None;
                        doc.panels(ui, t, &mut player, None, page, &mut action);
                        let bounds = ui.min_rect();
                        assert!(
                            bounds.width() <= size.x + 1. && bounds.height() <= size.y + 1.,
                            "page {page}: {bounds:?} exceeds {size:?}"
                        );
                        assert!(matches!(action, Action::None));
                    });
                });
            }
        }
        Ok(())
    }
}
