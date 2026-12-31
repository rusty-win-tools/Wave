use crate::app::Action;
use pulse_ui::{self as kit, Palette, egui::*};
use std::{path::PathBuf, sync::Arc};
use wave::{
    audio::{Clip, Format, clock, db},
    codec::{Encoding, Export, Report},
    dsp::{Effect, rescaled},
    edit::{Clipboard, Edit, History, Revision},
    noise::{Profile, Settings},
};

pub const PAGES: [(&str, &str); 5] = [
    ("\u{e8c8}", "Editor"),
    ("\u{e9d9}", "Noise removal"),
    ("\u{e9e9}", "Effects"),
    ("\u{e898}", "Convert & export"),
    ("\u{e81c}", "History"),
];
pub const EXPORT: usize = 3;

const EFFECTS: [&str; 13] = [
    "Gain",
    "Peak normalize",
    "Fade in",
    "Fade out",
    "Compressor",
    "High-pass filter",
    "Hum notch",
    "Remove DC offset",
    "Reverse",
    "Silence",
    "Invert polarity",
    "Swap channels",
    "Low rumble cut",
];

pub struct Receipt {
    pub path: PathBuf,
    pub spec: Export,
    pub report: Report,
}

pub struct Inspector<'a> {
    pub history: &'a History,
    pub clipboard: Option<&'a Clipboard>,
    pub page: usize,
    pub height: f32,
}

pub struct Tools {
    pub export: Export,
    pub selection_only: bool,
    pub last_export: Option<Receipt>,
    pub profile: Option<Arc<Profile>>,
    pub use_print: bool,
    noise: Settings,
    silence: f64,
    effect: usize,
    gain: f32,
    target: f32,
    curved: bool,
    cutoff: f32,
    hum: f32,
    threshold: f32,
    ratio: f32,
    makeup: f32,
}

impl Tools {
    pub fn new(format: Format) -> Self {
        Self {
            export: Export::new(format),
            selection_only: false,
            last_export: None,
            profile: None,
            use_print: false,
            noise: Settings::default(),
            silence: 1.,
            effect: 0,
            gain: 3.,
            target: -1.,
            curved: false,
            cutoff: 90.,
            hum: 50.,
            threshold: -18.,
            ratio: 3.,
            makeup: 0.,
        }
    }

    pub fn changed_format(&mut self, format: Format) {
        self.profile = None;
        self.use_print = false;
        self.export.format = format;
        if !Export::bitrates(format.channels).contains(&self.export.kbps) {
            self.export.kbps = 128;
        }
        if !self.export.encoding.supports(format.rate) {
            self.export.format.rate = 48_000;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, t: Palette, info: Inspector<'_>, action: &mut Action) {
        let rev = info.history.current();
        if rev.focus.selection.is_empty() {
            self.selection_only = false;
        }
        kit::card(t).inner_margin(12).show(ui, |ui| {
            let height = info.height - 26.;
            ui.set_min_size(vec2(ui.available_width(), height));
            ui.spacing_mut().item_spacing = vec2(6., 7.);
            ui.spacing_mut().button_padding = vec2(8., 5.);
            ui.spacing_mut().interact_size.y = 32.;
            ScrollArea::vertical()
                .id_salt(("inspector", info.page))
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().slider_width = (ui.available_width() - 96.).max(70.);
                    ui.label(kit::section(PAGES[info.page].1));
                    match info.page {
                        0 => self.editor(ui, t, rev, info.clipboard, action),
                        1 => self.noise(ui, t, rev, action),
                        2 => self.effects(ui, t, rev, action),
                        EXPORT => self.output(ui, t, rev, action),
                        _ => history(ui, t, info.history, action),
                    }
                });
        });
    }

    fn editor(
        &mut self,
        ui: &mut Ui,
        t: Palette,
        rev: &Revision,
        clipboard: Option<&Clipboard>,
        action: &mut Action,
    ) {
        let clip = &rev.clip;
        let selected = rev.focus.selection.len();
        let enabled = selected != 0;
        let length = clock(selected, clip.format.rate);
        ui.label(kit::small(
            t,
            if enabled {
                format!("Selection · {length}")
            } else {
                "Drag on the waveform to select.".into()
            },
        ));
        ui.columns(2, |cols| {
            if button(&mut cols[0], "Select all", clip.frames() > 0, "Ctrl+A") {
                *action = Action::All;
            }
            if button(&mut cols[1], "Deselect", enabled, "Esc · Keep cursor") {
                *action = Action::Clear;
            }
        });
        ui.separator();
        ui.columns(2, |cols| {
            if button(&mut cols[0], "Cut", enabled, "Ctrl+X · Remove and copy") {
                *action = Action::Edit(Edit::Cut);
            }
            if button(
                &mut cols[1],
                "Copy",
                enabled,
                "Ctrl+C · Copy selected audio",
            ) {
                *action = Action::Copy;
            }
        });
        ui.columns(2, |cols| {
            if button(
                &mut cols[0],
                "Paste",
                clipboard.is_some(),
                "Ctrl+V · Replace selection or insert at cursor",
            ) {
                *action = Action::Paste;
            }
            if button(&mut cols[1], "Delete", enabled, "Delete · Close the gap") {
                *action = Action::Edit(Edit::Delete);
            }
        });
        ui.columns(2, |cols| {
            if button(
                &mut cols[0],
                "Trim",
                enabled && selected < clip.frames(),
                "Ctrl+T · Keep only selected audio",
            ) {
                *action = Action::Edit(Edit::Trim);
            }
            if button(
                &mut cols[1],
                "Silence",
                enabled,
                "Mute the selection without changing duration",
            ) {
                *action = Action::Edit(Edit::Effect(Effect::Silence));
            }
        });
        let detail = clipboard.map_or_else(
            || "Audio clipboard empty".to_owned(),
            |buffer| {
                format!(
                    "Copied · {} · {}",
                    clock(buffer.frames(), buffer.format().rate),
                    buffer.format().layout()
                )
            },
        );
        ui.label(kit::small(t, detail))
            .on_hover_text("Wave keeps copied audio across files and converts it on paste.");
        ui.separator();
        ui.label("Insert silence at cursor");
        ui.columns(2, |cols| {
            let width = cols[0].available_width();
            cols[0].add_sized(
                [width, 32.],
                DragValue::new(&mut self.silence)
                    .speed(0.01)
                    .range(0.001..=600.)
                    .fixed_decimals(3)
                    .suffix(" s"),
            );
            if button(
                &mut cols[1],
                "Insert",
                true,
                "Add silence; keep existing audio",
            ) {
                *action = Action::Edit(Edit::InsertSilence(
                    (self.silence * clip.format.rate as f64).round() as usize,
                ));
            }
        });
        ui.separator();
        levels(ui, t, clip);
    }

    fn noise(&mut self, ui: &mut Ui, t: Palette, rev: &Revision, action: &mut Action) {
        scope(ui, t, rev);
        ui.separator();
        if let Some(profile) = &self.profile {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.use_print, true, "Noise print");
                ui.selectable_value(&mut self.use_print, false, "Automatic");
            });
            ui.label(kit::small(
                t,
                format!("Print · {} dBFS RMS", db(profile.rms)),
            ));
        } else {
            ui.label("Automatic estimate");
        }
        if !self.use_print {
            ui.label(kit::small(t, "Uses the quietest passages. For steadier results select background noise alone and learn a print."));
        } else {
            ui.label(kit::small(
                t,
                "Select the part to clean, or deselect to process the entire clip.",
            ));
        }
        if button(
            ui,
            if self.profile.is_some() {
                "Replace print"
            } else {
                "Learn from selection"
            },
            !rev.focus.selection.is_empty(),
            "Select a noise-only section, ideally half a second or longer.",
        ) {
            *action = Action::Learn;
        }
        ui.separator();
        slider(
            ui,
            t,
            "Reduction",
            &mut self.noise.reduction,
            0.0..=36.,
            " dB",
        );
        slider(
            ui,
            t,
            "Sensitivity",
            &mut self.noise.sensitivity,
            -12.0..=18.,
            " dB",
        );
        ui.label(kit::small(t, "Frequency smoothing"));
        ui.add(Slider::new(&mut self.noise.smoothing, 0..=8).suffix(" bins"));
        let effect = Effect::Reduce(
            if self.use_print {
                self.profile.clone()
            } else {
                None
            },
            self.noise,
        );
        apply(ui, t, rev, effect, action);
        if ui.small_button("Reset settings").clicked() {
            self.noise = Settings::default();
        }
        ui.label(kit::small(t, "Back off sensitivity if the result sounds watery. Music or voices in a print can be removed too."));
    }

    fn effects(&mut self, ui: &mut Ui, t: Palette, rev: &Revision, action: &mut Action) {
        scope(ui, t, rev);
        ui.separator();
        ComboBox::from_id_salt("effect")
            .width(ui.available_width())
            .selected_text(EFFECTS[self.effect])
            .show_ui(ui, |ui| {
                for (index, &label) in EFFECTS.iter().enumerate() {
                    ui.selectable_value(&mut self.effect, index, label);
                }
            });
        let effect = match self.effect {
            0 => {
                slider(ui, t, "Gain adjustment", &mut self.gain, -48.0..=24., " dB");
                ui.label(kit::small(
                    t,
                    "Float editing retains levels above 0 dBFS. Check peaks before export.",
                ));
                Effect::Gain(self.gain)
            }
            1 => {
                slider(ui, t, "Target peak", &mut self.target, -24.0..=0., " dBFS");
                ui.label(kit::small(
                    t,
                    "Adjusts both channels by the same amount, preserving balance.",
                ));
                Effect::Normalize(self.target)
            }
            2 | 3 => {
                ui.checkbox(&mut self.curved, "Equal-power curve");
                ui.label(kit::small(
                    t,
                    "The length of the highlighted audio determines the fade duration.",
                ));
                Effect::Fade {
                    out: self.effect == 3,
                    curved: self.curved,
                }
            }
            4 => {
                slider(ui, t, "Threshold", &mut self.threshold, -48.0..=0., " dB");
                slider(ui, t, "Ratio", &mut self.ratio, 1.0..=12., ":1");
                slider(ui, t, "Make-up gain", &mut self.makeup, 0.0..=18., " dB");
                ui.label(kit::small(t, "Linked peaks · 5 ms attack · 120 ms release"));
                Effect::Compressor {
                    threshold: self.threshold,
                    ratio: self.ratio,
                    makeup: self.makeup,
                }
            }
            5 => {
                slider(ui, t, "Cutoff", &mut self.cutoff, 20.0..=1000., " Hz");
                ui.label(kit::small(
                    t,
                    "Reduces rumble below the cutoff at 12 dB per octave.",
                ));
                Effect::HighPass(self.cutoff)
            }
            6 => {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.hum, 50., "50 Hz");
                    ui.selectable_value(&mut self.hum, 60., "60 Hz");
                });
                slider(ui, t, "Notch center", &mut self.hum, 40.0..=400., " Hz");
                ui.label(kit::small(
                    t,
                    "Narrow notch for electrical hum. Repeat at harmonics if needed.",
                ));
                Effect::Notch(self.hum)
            }
            7 => {
                ui.label(kit::small(
                    t,
                    "Center each channel around zero by subtracting its mean.",
                ));
                Effect::RemoveDc
            }
            8 => Effect::Reverse,
            9 => Effect::Silence,
            10 => Effect::Invert,
            11 => {
                if rev.clip.format.channels == 1 {
                    ui.label(kit::small(t, "Channel swap requires a stereo clip."));
                    return;
                }
                Effect::Swap
            }
            _ => {
                ui.label(kit::small(
                    t,
                    "Preset · 70 Hz high-pass for speech recordings.",
                ));
                Effect::HighPass(70.)
            }
        };
        apply(ui, t, rev, effect, action);
        ui.separator();
        levels(ui, t, &rev.clip);
    }

    fn output(&mut self, ui: &mut Ui, t: Palette, rev: &Revision, action: &mut Action) {
        let clip = &rev.clip;
        let old = clip.format;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.selection_only, false, "Whole clip");
            ui.add_enabled_ui(!rev.focus.selection.is_empty(), |ui| {
                ui.selectable_value(&mut self.selection_only, true, "Selection");
            });
        });
        ui.label(kit::small(t, "File format"));
        ComboBox::from_id_salt("encoding")
            .width(ui.available_width())
            .selected_text(self.export.encoding.name())
            .show_ui(ui, |ui| {
                for encoding in Encoding::ALL {
                    ui.selectable_value(&mut self.export.encoding, encoding, encoding.name());
                }
            });
        let encoding = self.export.encoding;
        let target = &mut self.export.format;
        if !encoding.supports(target.rate) {
            target.rate = if encoding.supports(old.rate) {
                old.rate
            } else {
                48_000
            };
        }
        ui.label(kit::small(t, "Sample rate"));
        ComboBox::from_id_salt("rate")
            .width(ui.available_width())
            .selected_text(format!("{} Hz", target.rate))
            .show_ui(ui, |ui| {
                let rates = [
                    8000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200,
                    96_000, 176_400, 192_000,
                ];
                for rate in
                    std::iter::once(old.rate).chain(rates.into_iter().filter(|&r| r != old.rate))
                {
                    if encoding.supports(rate) {
                        let suffix = if rate == old.rate { " · Current" } else { "" };
                        ui.selectable_value(&mut target.rate, rate, format!("{rate} Hz{suffix}"));
                    }
                }
            });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut target.channels, 1, "Mono");
            ui.selectable_value(&mut target.channels, 2, "Stereo");
        });
        if target.channels != old.channels {
            ui.label(kit::small(
                t,
                if target.channels == 1 {
                    "Averages left and right."
                } else {
                    "Duplicates the mono track."
                },
            ));
        }
        if encoding.lossy() {
            let rates = Export::bitrates(target.channels);
            if !rates.contains(&self.export.kbps) {
                self.export.kbps = 128;
            }
            ui.horizontal_wrapped(|ui| {
                for kbps in rates {
                    ui.selectable_value(&mut self.export.kbps, kbps, format!("{kbps} kb/s"));
                }
            });
            ui.label(kit::small(t, "Lossy · Windows encoder · 44.1 or 48 kHz"));
        } else if encoding != Encoding::WavFloat {
            ui.checkbox(&mut self.export.dither, "TPDF dither")
                .on_hover_text("Add low-level triangular noise before integer quantization");
        }
        let frames = if self.selection_only {
            rev.focus.selection.len()
        } else {
            clip.frames()
        };
        let count = rescaled(frames, old.rate, target.rate).max(usize::from(frames > 0));
        ui.label(kit::small(
            t,
            format!("{count} frames · {}", clock(count, target.rate)),
        ));
        if encoding != Encoding::WavFloat && clip.overs() > 0 {
            ui.colored_label(t.warning, "Over 0 dBFS. Normalize first to avoid clipping.");
        }
        if primary(ui, t, "Save new file…", frames > 0)
            .on_hover_text("Ctrl+S · Choose a new filename")
            .clicked()
        {
            *action = Action::Export;
        }
        if let Some(receipt) = &self.last_export {
            let filename = receipt
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            ui.add(Label::new(kit::small(t, format!("Saved · {filename}"))).truncate())
                .on_hover_text(receipt.path.display().to_string());
            ui.label(kit::small(
                t,
                format!(
                    "{} · {}",
                    kit::bytes(receipt.report.bytes),
                    receipt.spec.format.describe()
                ),
            ));
            if receipt.report.clipped > 0 {
                ui.colored_label(
                    t.warning,
                    format!("{} samples clipped.", receipt.report.clipped),
                );
            }
            if ui.small_button("Show in folder").clicked() {
                *action = Action::Reveal;
            }
        }
        ui.separator();
        if button(
            ui,
            "Convert timeline",
            *target != old,
            "Apply rate and channels to the entire clip; undoable",
        ) {
            *action = Action::Edit(Edit::Convert(*target));
        }
        ui.label(kit::small(t, "Saving leaves the timeline unchanged. Convert timeline changes rate and channels for the whole clip."));
    }
}

fn slider(
    ui: &mut Ui,
    t: Palette,
    name: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) {
    ui.label(kit::small(t, name));
    ui.add(Slider::new(value, range).suffix(suffix).fixed_decimals(1));
}

pub fn primary(ui: &mut Ui, t: Palette, text: &str, enabled: bool) -> Response {
    let label = RichText::new(text).font(kit::bold(15.)).color(t.contrast);
    let button = Button::new(label)
        .fill(t.accent)
        .stroke(Stroke::NONE)
        .min_size(vec2(ui.available_width(), 34.));
    ui.add_enabled(enabled, button)
}

fn button(ui: &mut Ui, text: &str, enabled: bool, tip: &str) -> bool {
    let button = Button::new(text).min_size(vec2(ui.available_width(), 32.));
    ui.add_enabled(enabled, button)
        .on_hover_text(tip)
        .on_disabled_hover_text(tip)
        .clicked()
}

fn scope(ui: &mut Ui, t: Palette, rev: &Revision) {
    let range = rev.focus.active(rev.clip.frames());
    let name = if rev.focus.selection.is_empty() {
        "Whole clip"
    } else {
        "Selection"
    };
    ui.label(kit::small(
        t,
        format!("{name} · {}", clock(range.len(), rev.clip.format.rate)),
    ));
}

fn apply(ui: &mut Ui, t: Palette, rev: &Revision, effect: Effect, action: &mut Action) {
    let enabled = rev.clip.frames() > 0;
    ui.columns(2, |cols| {
        if button(
            &mut cols[0],
            "Preview",
            enabled,
            "Play up to 8 seconds without editing",
        ) {
            *action = Action::Preview(effect.clone());
        }
        if primary(&mut cols[1], t, "Apply", enabled)
            .on_hover_text("Commit as one undoable edit")
            .clicked()
        {
            *action = Action::Edit(Edit::Effect(effect));
        }
    });
}

fn levels(ui: &mut Ui, t: Palette, clip: &Clip) {
    ui.label("Clip levels · dBFS");
    Frame::NONE
        .fill(t.surface)
        .inner_margin(8)
        .corner_radius(6)
        .show(ui, |ui| {
            ui.columns(3, |cols| {
                for (col, title) in cols.iter_mut().zip(["Lane", "Peak", "RMS"]) {
                    col.label(kit::small(t, title));
                }
                for (i, stats) in clip.levels.iter().take(clip.format.channels).enumerate() {
                    let name = if clip.format.channels == 1 {
                        "Mono"
                    } else if i == 0 {
                        "Left"
                    } else {
                        "Right"
                    };
                    cols[0].colored_label(t.series[i * 2], name);
                    let color = if stats.peak > 1. { t.danger } else { t.ink };
                    cols[1].label(RichText::new(db(stats.peak)).monospace().color(color));
                    cols[2].monospace(db(stats.rms));
                }
            });
        });
    if clip.overs() > 0 {
        ui.colored_label(t.warning, format!("{} samples over 0 dBFS", clip.overs()));
    }
}

fn history(ui: &mut Ui, t: Palette, history: &History, action: &mut Action) {
    ui.label(kit::small(
        t,
        "Restore a step. Editing an earlier version replaces its redo steps.",
    ));
    ui.columns(2, |cols| {
        if button(&mut cols[0], "Undo", history.index > 0, "Ctrl+Z") {
            *action = Action::Undo;
        }
        if button(
            &mut cols[1],
            "Redo",
            history.index + 1 < history.revisions.len(),
            "Ctrl+Y",
        ) {
            *action = Action::Redo;
        }
    });
    for (index, rev) in history.revisions.iter().enumerate().rev() {
        let time = clock(rev.clip.frames(), rev.clip.format.rate);
        let status = if rev.saved { " · Saved" } else { "" };
        let detail = format!("{time} · {} Hz{status}", rev.clip.format.rate);
        if kit::item(ui, t, &rev.label, &detail, index == history.index).clicked() {
            *action = Action::Restore(index);
        }
    }
}
