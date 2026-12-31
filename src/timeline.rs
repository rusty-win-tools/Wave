use crate::app::Action;
use pulse_ui::{self as kit, Palette, egui::*};
use std::{
    ops::Range,
    time::{Duration, Instant},
};
use wave::{
    audio::{Clip, Format, clock, db},
    edit::{Focus, Revision},
    player::{Mode, Player},
};

const RULER: f32 = 26.;

enum Drag {
    Select(usize),
    Scrub,
}

pub struct Timeline {
    pub visible: Range<usize>,
    pub follow: bool,
    pub levels: [f32; 2],
    seconds: bool,
    drag: Option<Drag>,
    scrubbed: Option<Instant>,
    scale: f32,
}

impl Timeline {
    pub fn new(frames: usize) -> Self {
        Self {
            visible: 0..frames,
            follow: true,
            levels: [0.; 2],
            seconds: false,
            drag: None,
            scrubbed: None,
            scale: 1.,
        }
    }

    fn position(&mut self, start: usize, length: usize, total: usize) {
        let length = length.clamp(1, total.max(1)).min(total);
        let start = start.min(total - length);
        self.visible = start..start + length;
    }

    pub fn zoom(&mut self, amount: f32, around: usize, total: usize) {
        if self.visible.is_empty() {
            return;
        }
        let old = self.visible.len() as f64;
        let relative = if self.visible.contains(&around) || self.visible.end == around {
            (around - self.visible.start) as f64 / old
        } else {
            0.5
        };
        let width = ((old / amount as f64).round() as usize).clamp(total.min(4), total);
        let offset = (width as f64 * relative).round() as usize;
        self.position(around.saturating_sub(offset), width, total);
    }

    pub fn reveal(&mut self, frame: usize, total: usize) {
        if frame < self.visible.start || frame > self.visible.end {
            let len = self.visible.len();
            self.position(frame.saturating_sub(len / 4), len, total);
        }
    }

    fn pan(&mut self, delta: f32, frames: usize) {
        let offset = (self.visible.len() as f32 * delta).round() as isize;
        self.position(
            self.visible.start.saturating_add_signed(offset),
            self.visible.len(),
            frames,
        );
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        t: Palette,
        rev: &mut Revision,
        player: &mut Player,
        height: f32,
        action: &mut Action,
    ) {
        let focus = &mut rev.focus;
        let clip = &rev.clip;
        let total = clip.frames();
        let rate = clip.format.rate;
        let inner = height - 26.;
        kit::card(t).inner_margin(12).show(ui, |ui| {
            ui.set_min_size(vec2(ui.available_width(), inner));
            ui.spacing_mut().item_spacing = vec2(6., 7.);
            ui.spacing_mut().interact_size.y = 30.;
            ui.spacing_mut().button_padding = vec2(8., 5.);
            let wide = ui.available_width() > 485.;
            let mode = player.mode();
            ui.horizontal(|ui| {
                let label = if mode.is_some() { "Pause" } else { "Play" };
                if ui.add_enabled_ui(total > 0, |ui| kit::primary(ui, t, label)).inner
                    .on_hover_text("Space · Play selection or from cursor").clicked()
                {
                    *action = Action::Play;
                }
                if ui.button("Stop").on_hover_text("Return to selection or clip start").clicked() {
                    *action = Action::Stop;
                }
                if ui.checkbox(&mut player.looping, "Loop").on_hover_text("Repeat selection or whole clip").changed()
                    && mode == Some(Mode::Play)
                {
                    player.pause();
                    *action = Action::Play;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if wide {
                        ui.label(kit::small(t, format!("/ {}", clock(total, rate))));
                    }
                    ui.label(RichText::new(clock(focus.cursor, rate)).monospace().color(t.accent));
                });
            });
            let hint = inner >= 490.;
            let wave_height = (inner - 270. - if hint { 26. } else { 0. }).max(122.);
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), wave_height), Sense::click_and_drag(),
            );
            if total == 0 {
                ui.painter().rect_filled(rect, 6, t.base);
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Empty clip · Paste audio or undo", kit::bold(15.), t.sub);
            } else {
                self.interact(&response, total, focus, player, action);
                Plot { clip, t, rect, view: &self.visible }.draw(ui, focus, self.scale, response.hover_pos());
            }
            self.overview(ui, t, clip, focus);
            ui.horizontal(|ui| {
                if ui.button("−").on_hover_text("Zoom out (−)").clicked() {
                    self.zoom(0.5, focus.cursor, total);
                }
                if ui.button("+").on_hover_text("Zoom in (+)").clicked() {
                    self.zoom(2., focus.cursor, total);
                }
                if ui.button("Fit").on_hover_text("Show entire clip (0)").clicked() {
                    self.visible = 0..total;
                }
                if ui.add_enabled(!focus.selection.is_empty(), Button::new("Selection"))
                    .on_hover_text("Zoom to selection").clicked()
                {
                    self.visible = focus.selection.clone();
                }
                if ui.button("1:1").on_hover_text("One frame per screen point").clicked() {
                    let count = rect.width().round() as usize;
                    self.position(focus.cursor.saturating_sub(count / 2), count, total);
                }
                if wide && ui.button(format!("{}× Y", self.scale))
                    .on_hover_text("Cycle display gain. Does not change the audio.").clicked()
                {
                    self.scale = if self.scale >= 8. { 1. } else { self.scale * 2. };
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.checkbox(&mut self.follow, "Follow").on_hover_text("Follow playback when zoomed");
                });
            });
            ui.horizontal(|ui| {
                let selected = focus.selection.len();
                let text = if selected == 0 {
                    format!("{total} frames")
                } else {
                    format!("{} · {selected} frames", clock(selected, rate))
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.selectable_value(&mut self.seconds, true, "Seconds");
                    ui.selectable_value(&mut self.seconds, false, "Frames");
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(kit::small(t, &text)).truncate()).on_hover_text(text);
                    });
                });
            });
            if precise(ui, t, focus, clip, self.seconds) {
                player.pause();
                self.reveal(focus.cursor, total);
            }
            ui.separator();
            if player.mode().is_none() {
                self.levels = [0.; 2];
            }
            monitor(ui, t, player, clip.format, self.levels);
            if hint {
                let help = match mode {
                    Some(Mode::Preview(_)) => "Preview · Original audio is unchanged.",
                    Some(Mode::Scrub) => "Scrubbing · Release the ruler to finish.",
                    _ if total == 0 => "Use Undo to recover the previous revision.",
                    _ if wide => "Drag to select  ·  Ruler to scrub  ·  Wheel to zoom  ·  Shift + wheel to pan",
                    _ => "Drag to select  ·  Ruler to scrub  ·  Wheel to zoom",
                };
                ui.add(Label::new(kit::small(t, help)).truncate()).on_hover_text(help);
            }
        });
    }

    fn interact(
        &mut self,
        response: &Response,
        total: usize,
        focus: &mut Focus,
        player: &mut Player,
        action: &mut Action,
    ) {
        let rect = response.rect;
        let ruler = rect.top() + RULER;
        let ctx = &response.ctx;
        let shift = ctx.input(|i| i.modifiers.shift);
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Other, response.enabled(), "Audio waveform")
        });
        if let Some(pos) = response.hover_pos() {
            ctx.set_cursor_icon(if pos.y < ruler {
                CursorIcon::ResizeHorizontal
            } else {
                CursorIcon::Crosshair
            });
            let wheel = ctx.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta));
            if wheel.x != 0. || (shift && wheel.y != 0.) {
                self.pan(-(wheel.x + wheel.y) / rect.width(), total);
            } else if wheel.y != 0. {
                self.zoom(
                    (wheel.y / 180.).exp().clamp(0.5, 2.),
                    frame_at(rect, &self.visible, pos.x),
                    total,
                );
            }
        }
        if response.double_clicked() {
            player.pause();
            focus.select(0, total);
        } else if response.clicked()
            && let Some(p) = response.interact_pointer_pos()
        {
            player.pause();
            focus.move_to(frame_at(rect, &self.visible, p.x), shift);
        }
        if response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = ctx.input(|i| i.pointer.press_origin())
        {
            player.pause();
            self.drag = Some(if origin.y < ruler {
                self.scrubbed = None;
                Drag::Scrub
            } else {
                let near = |at| (origin.x - frame_x(rect, &self.visible, at)).abs() <= 6.;
                let selection = &focus.selection;
                let anchor = if shift {
                    focus.anchor()
                } else if !selection.is_empty() && near(selection.start) {
                    selection.end
                } else if !selection.is_empty() && near(selection.end) {
                    selection.start
                } else {
                    frame_at(rect, &self.visible, origin.x)
                };
                Drag::Select(anchor)
            });
        }
        if (response.dragged() || response.drag_stopped())
            && let Some(pos) = response.interact_pointer_pos()
        {
            if pos.x < rect.left() || pos.x > rect.right() {
                self.pan(if pos.x < rect.left() { -0.025 } else { 0.025 }, total);
                ctx.request_repaint_after(Duration::from_millis(25));
            }
            let frame = frame_at(rect, &self.visible, pos.x);
            match self.drag {
                Some(Drag::Select(anchor)) => focus.select(anchor, frame),
                Some(Drag::Scrub) => {
                    *focus = Focus::at(frame);
                    if self
                        .scrubbed
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(75))
                    {
                        self.scrubbed = Some(Instant::now());
                        *action = Action::Scrub(frame);
                    }
                }
                None => {}
            }
        }
        if response.drag_stopped() {
            self.drag = None;
        }
    }

    fn overview(&mut self, ui: &mut Ui, t: Palette, clip: &Clip, focus: &Focus) {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::click_and_drag());
        let total = clip.frames();
        let all = 0..total;
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 5, t.base);
        if total == 0 {
            return;
        }
        if (response.dragged() || response.clicked())
            && let Some(pos) = response.interact_pointer_pos()
        {
            let center = frame_at(rect, &all, pos.x);
            self.position(
                center.saturating_sub(self.visible.len() / 2),
                self.visible.len(),
                total,
            );
        }
        response
            .on_hover_cursor(CursorIcon::Grab)
            .on_hover_text("Drag to navigate the zoomed clip");
        let x = |frame| frame_x(rect, &all, frame);
        let viewport =
            Rect::from_x_y_ranges(x(self.visible.start)..=x(self.visible.end), rect.y_range());
        p.rect_filled(viewport, 3, t.hover);
        let width = rect.width().ceil() as usize;
        for col in 0..width {
            let start = col * total / width;
            let end = ((col + 1) * total / width).max(start + 1);
            let mut level = 0f32;
            for ch in 0..clip.format.channels {
                let peak = clip.envelope(start..end, ch);
                level = level.max(peak.min.abs()).max(peak.max.abs());
            }
            let y = (level * 16.).clamp(0.4, 16.);
            p.vline(
                rect.left() + col as f32,
                rect.center().y - y..=rect.center().y + y,
                Stroke::new(1_f32, t.sub),
            );
        }
        if !focus.selection.is_empty() {
            p.hline(
                x(focus.selection.start)..=x(focus.selection.end),
                rect.bottom() - 2.,
                Stroke::new(3_f32, t.accent),
            );
        }
        p.rect_stroke(
            viewport,
            3,
            Stroke::new(1.5_f32, t.accent),
            StrokeKind::Inside,
        );
        p.vline(
            x(focus.cursor),
            rect.y_range(),
            Stroke::new(1.5_f32, t.warning),
        );
    }
}

fn frame_at(rect: Rect, range: &Range<usize>, x: f32) -> usize {
    let position = ((x - rect.left()) / rect.width()).clamp(0., 1.);
    range.start + (position as f64 * range.len() as f64).round() as usize
}

fn frame_x(rect: Rect, range: &Range<usize>, frame: usize) -> f32 {
    rect.left() + (frame as f64 - range.start as f64) as f32 * rect.width() / range.len() as f32
}

fn precise(ui: &mut Ui, t: Palette, focus: &mut Focus, clip: &Clip, seconds: bool) -> bool {
    let total = clip.frames();
    let rate = clip.format.rate as f64;
    let mut values = focus.insertion();
    let mut cursor = focus.cursor;
    let field = |ui: &mut Ui, name: &str, value: &mut usize| {
        ui.spacing_mut().item_spacing.y = 4.;
        ui.label(kit::small(t, name));
        let mut drag = DragValue::new(value)
            .speed(1.)
            .range(0..=total)
            .update_while_editing(false);
        if seconds {
            drag = drag
                .custom_formatter(|n, _| format!("{:.6}", n / rate))
                .custom_parser(|s| {
                    s.parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .map(|n| (n * rate).round())
                });
        }
        ui.add_sized([ui.available_width(), 30.], drag)
            .on_hover_text("Drag by single frames or click and type a value")
            .changed()
    };
    ui.columns(3, |cols| {
        let changed = field(&mut cols[0], "Cursor", &mut cursor);
        if changed {
            focus.cursor = cursor;
        }
        let start = field(&mut cols[1], "Start", &mut values.start);
        let end = field(&mut cols[2], "End · exclusive", &mut values.end);
        if start {
            focus.select(values.end.max(values.start), values.start);
        } else if end {
            focus.select(values.start.min(values.end), values.end);
        }
        changed || start || end
    })
}

fn monitor(ui: &mut Ui, t: Palette, player: &mut Player, format: Format, levels: [f32; 2]) {
    ui.horizontal(|ui| {
        ui.label(kit::small(t, "Monitor"));
        ui.spacing_mut().slider_width = (ui.available_width() * 0.29).clamp(75., 140.);
        ui.add(
            Slider::new(&mut player.volume_db, -60.0..=0.)
                .suffix(" dB")
                .fixed_decimals(1),
        )
        .on_hover_text("Playback volume only. Does not affect the export.");
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 20.), Sense::hover());
        let p = ui.painter();
        for (ch, &level) in levels.iter().take(format.channels).enumerate() {
            let h = 20. / format.channels as f32;
            let strip = Rect::from_min_size(
                rect.min + vec2(0., h * ch as f32 + 1.),
                vec2(rect.width(), h - 2.),
            );
            p.rect_filled(strip, 3, t.line);
            let ratio = (1. + level.max(1e-4).log10() / 3.).clamp(0., 1.);
            let color = if level > 1. {
                t.danger
            } else if level > 0.8 {
                t.warning
            } else {
                t.series[0]
            };
            if ratio > 0. {
                p.rect_filled(
                    Rect::from_min_size(strip.min, vec2(strip.width() * ratio, strip.height())),
                    3,
                    color,
                );
            }
        }
        response.on_hover_text(format!("Output peak {} dBFS", db(levels[0].max(levels[1]))));
    });
}

struct Plot<'a> {
    clip: &'a Clip,
    t: Palette,
    rect: Rect,
    view: &'a Range<usize>,
}

impl Plot<'_> {
    fn x(&self, frame: usize) -> f32 {
        frame_x(self.rect, self.view, frame)
    }

    fn draw(&self, ui: &Ui, focus: &Focus, scale: f32, hover: Option<Pos2>) {
        let t = self.t;
        let r = self.rect;
        let p = ui.painter_at(r);
        p.rect_filled(r, 6, t.base);
        let top = r.top() + RULER;
        let rate = self.clip.format.rate;
        let target = self.view.len() as f64 * 106. / r.width() as f64;
        let base = 10f64.powf(target.log10().floor());
        let step = ([1., 2., 5., 10.]
            .into_iter()
            .find(|&m| m * base >= target)
            .unwrap_or(10.)
            * base)
            .round()
            .max(1.) as usize;
        let tick = self.view.start.div_ceil(step) * step;
        for frame in (tick..self.view.end).step_by(step) {
            let x = self.x(frame);
            p.vline(x, (top - 5.)..=r.bottom(), Stroke::new(1_f32, t.line));
            let label = if step * 1000 < rate as usize {
                format!("#{frame}")
            } else {
                clock(frame, rate)
            };
            if x + 85. < r.right() {
                p.text(
                    pos2(x + 4., r.top() + 4.),
                    Align2::LEFT_TOP,
                    label,
                    FontId::monospace(11.),
                    t.sub,
                );
            }
        }
        p.hline(r.x_range(), top, Stroke::new(1_f32, t.line));
        let selection = &focus.selection;
        if !selection.is_empty()
            && selection.start < self.view.end
            && selection.end > self.view.start
        {
            let from = self.x(selection.start.max(self.view.start));
            let to = self.x(selection.end.min(self.view.end));
            p.rect_filled(
                Rect::from_min_max(pos2(from, top), pos2(to, r.bottom())),
                0,
                t.accent.gamma_multiply(0.16),
            );
        }
        let height = (r.bottom() - top) / self.clip.format.channels as f32;
        for ch in 0..self.clip.format.channels {
            let lane = Rect::from_min_size(
                pos2(r.left(), top + height * ch as f32),
                vec2(r.width(), height),
            );
            self.channel(&p, lane, ch, scale);
        }
        if !selection.is_empty() {
            for at in [selection.start, selection.end] {
                if (self.view.start..=self.view.end).contains(&at) {
                    let x = self.x(at);
                    p.vline(x, top..=r.bottom(), Stroke::new(1.4_f32, t.accent));
                    p.rect_filled(
                        Rect::from_center_size(pos2(x, top + 6.), vec2(8., 12.)),
                        2,
                        t.accent,
                    );
                }
            }
        }
        if let Some(pos) = hover {
            let frame = frame_at(r, self.view, pos.x);
            let x = self.x(frame);
            p.vline(x, top..=r.bottom(), Stroke::new(1_f32, t.sub));
            let label = format!("{} · #{frame}", clock(frame, rate));
            let size = p
                .layout_no_wrap(label.clone(), FontId::monospace(11.), t.ink)
                .size();
            let tooltip = Rect::from_min_size(
                pos2((x + 6.).min(r.right() - size.x - 12.), r.top() + 2.),
                size + vec2(10., 6.),
            );
            p.rect_filled(tooltip, 4, t.surface);
            p.text(
                tooltip.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::monospace(11.),
                t.ink,
            );
        }
        if (self.view.start..=self.view.end).contains(&focus.cursor) {
            let x = self.x(focus.cursor).clamp(r.left() + 1., r.right() - 1.);
            p.vline(x, top..=r.bottom(), Stroke::new(1.6_f32, t.warning));
            p.add(Shape::convex_polygon(
                vec![
                    pos2(x - 5., top - 6.),
                    pos2(x + 5., top - 6.),
                    pos2(x, top + 2.),
                ],
                t.warning,
                Stroke::NONE,
            ));
        }
    }

    fn channel(&self, p: &Painter, lane: Rect, ch: usize, scale: f32) {
        let color = self.t.series[ch * 2];
        let mid = lane.center().y;
        let amplitude = lane.height() * 0.46;
        let y = |level: f32| mid - (level * scale).clamp(-1., 1.) * amplitude;
        let p = p.with_clip_rect(lane);
        p.hline(lane.x_range(), mid, Stroke::new(1_f32, self.t.sub));
        p.hline(
            lane.x_range(),
            lane.bottom(),
            Stroke::new(1_f32, self.t.line),
        );
        for level in [-0.5, 0.5] {
            p.hline(
                lane.x_range(),
                mid - level * amplitude,
                Stroke::new(1_f32, self.t.line),
            );
        }
        let columns = lane.width().ceil() as usize;
        if self.view.len() <= columns {
            let spacing = lane.width() / self.view.len() as f32;
            let mut points = Vec::with_capacity(self.view.len());
            for frame in self.view.clone() {
                let level = self.clip.at(frame, ch);
                let point = pos2(self.x(frame) + spacing * 0.5, y(level));
                points.push(point);
                if spacing > 4. || level.abs() > 1. {
                    p.circle_filled(
                        point,
                        2.2,
                        if level.abs() > 1. {
                            self.t.danger
                        } else {
                            color
                        },
                    );
                }
            }
            p.add(Shape::line(points, Stroke::new(1.5_f32, color)));
        } else {
            let boundary = |i| self.view.start + i * self.view.len() / columns;
            let mut prev: Option<Pos2> = None;
            for col in 0..columns {
                let peak = self.clip.envelope(boundary(col)..boundary(col + 1), ch);
                let x = lane.left() + col as f32 + 0.5;
                let a = y(peak.max);
                let b = y(peak.min);
                let center = pos2(x, (a + b) * 0.5);
                if let Some(last) = prev
                    && (last.y < a || last.y > b)
                {
                    p.line_segment([last, center], Stroke::new(1_f32, color));
                }
                p.vline(x, a - 0.4..=b + 0.4, Stroke::new(1_f32, color));
                if peak.max > 1. || peak.min < -1. {
                    p.vline(
                        x,
                        lane.top()..=lane.top() + 4.,
                        Stroke::new(1.5_f32, self.t.danger),
                    );
                }
                prev = Some(center);
            }
        }
        let label = if self.clip.format.channels == 1 {
            "M"
        } else if ch == 0 {
            "L"
        } else {
            "R"
        };
        let badge = Rect::from_min_size(lane.min + vec2(5., 5.), vec2(20., 18.));
        p.rect_filled(badge, 4, self.t.panel);
        p.text(
            badge.center(),
            Align2::CENTER_CENTER,
            label,
            kit::bold(12.),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_selects_both_directions_and_ruler_drag_requests_a_scrub() {
        let ctx = Context::default();
        let mut view = Timeline::new(1000);
        let mut focus = Focus::default();
        let mut player = Player::default();
        let mut draw = |events| {
            let mut action = Action::None;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500., 200.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    let (_, response) =
                        ui.allocate_exact_size(vec2(500., 200.), Sense::click_and_drag());
                    view.interact(&response, 1000, &mut focus, &mut player, &mut action);
                });
            });
            (focus.selection.clone(), action)
        };
        let press = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        draw(vec![]);
        for (a, b) in [(350., 150.), (150., 350.)] {
            let start = pos2(a, 100.);
            let end = pos2(b, 100.);
            draw(vec![Event::PointerMoved(start), press(start, true)]);
            draw(vec![Event::PointerMoved(end)]);
            let result = draw(vec![press(end, false)]).0;
            assert_eq!(result, 300..700);
            let reset = pos2(80., 110.);
            draw(vec![Event::PointerMoved(reset), press(reset, true)]);
            draw(vec![press(reset, false)]);
        }
        let start = pos2(90., 10.);
        draw(vec![Event::PointerMoved(start), press(start, true)]);
        let (selection, command) = draw(vec![Event::PointerMoved(pos2(160., 10.))]);
        assert!(matches!(command, Action::Scrub(320)));
        assert!(selection.is_empty());
        assert!(player.mode().is_none());
    }

    #[test]
    fn viewport_anchors_wheel_zoom_and_preserves_single_frame_accuracy() {
        let mut view = Timeline::new(80_000_000);
        view.zoom(2., 20_000_000, 80_000_000);
        assert_eq!(view.visible, 10_000_000..50_000_000);
        view.position(78_500_002, 100, 80_000_000);
        let rect = Rect::from_min_size(pos2(100., 50.), vec2(400., 200.));
        for frame in view.visible.start..=view.visible.end {
            let x = frame_x(rect, &view.visible, frame);
            assert_eq!(frame_at(rect, &view.visible, x), frame);
        }
        view.pan(1e6, 80_000_000);
        assert_eq!(view.visible.end, 80_000_000);
        view.reveal(0, 80_000_000);
        assert_eq!(view.visible, 0..100);
    }
}
