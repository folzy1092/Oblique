// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    task::{Context, Poll, Wake, Waker},
    time::Duration,
};

use egui::{
    Align, Button, Color32, Key, Layout, Modifiers, Rect, Response, RichText, Role, Sense, Shape,
    Slider, Stroke, Ui, Vec2, WidgetInfo, vec2,
};

use crate::{
    Action, Failure, Player, State, Status, input,
    queue::{Item, LIMIT, Repeat},
};

pub(super) mod compact_seek;

pub(super) type Picker = Pin<Box<dyn Future<Output = Option<Vec<rfd::FileHandle>>> + Send>>;

struct Repaint(egui::Context);
impl Wake for Repaint {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Previous,
    Next,
    Play,
    Pause,
    Stop,
    PlayNext(bool),
    Up,
    Down,
    Remove,
}

fn icon(ui: &mut Ui, kind: Icon, side: f32, enabled: bool, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(side),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled && ui.is_enabled(), label));
    let color = ui.visuals().hyperlink_color;
    let painter = ui.painter();
    let c = rect.center();
    let main = matches!(kind, Icon::Play | Icon::Pause);
    if main {
        painter.circle_filled(c, side / 2., color);
    } else if enabled && (response.hovered() || response.has_focus()) {
        painter.circle_filled(c, side / 2., ui.visuals().selection.bg_fill);
    }
    if response.has_focus() {
        painter.circle_stroke(c, side / 2. + 2., Stroke::new(1.5, color));
    }
    let ink = if main {
        if color.intensity() < 0.55 {
            Color32::WHITE
        } else {
            Color32::BLACK
        }
    } else if matches!(kind, Icon::PlayNext(true)) {
        color
    } else if !enabled {
        ui.visuals().weak_text_color()
    } else {
        ui.visuals().text_color()
    };
    let line = |a, b| painter.line_segment([c + a, c + b], Stroke::new(1.8, ink));
    let triangle = |offset: f32, width: f32| {
        painter.add(Shape::convex_polygon(
            vec![
                c + vec2(offset, -width.abs() * 0.67),
                c + vec2(offset + width, 0.),
                c + vec2(offset, width.abs() * 0.67),
            ],
            ink,
            Stroke::NONE,
        ));
    };
    match kind {
        Icon::Play => triangle(-side * 0.115, side * 0.31),
        Icon::Stop => {
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(14.)), 2, ink);
        }
        Icon::PlayNext(_) => {
            line(vec2(-7., -6.), vec2(7., -6.));
            for y in [-1., 4.] {
                line(vec2(-7., y), vec2(-1., y));
            }
            triangle(2., 6.);
        }
        Icon::Pause => {
            for sign in [-1., 1.] {
                painter.rect_filled(
                    Rect::from_center_size(
                        c + vec2(side * sign * 0.085, 0.),
                        vec2(side * 0.09, side * 0.38),
                    ),
                    1,
                    ink,
                );
            }
        }
        Icon::Previous | Icon::Next => {
            let direction = if matches!(kind, Icon::Previous) {
                -1.
            } else {
                1.
            };
            triangle(-6. * direction, 10. * direction);
            line(vec2(6. * direction, -7.), vec2(6. * direction, 7.));
        }
        Icon::Up | Icon::Down => {
            let y = if matches!(kind, Icon::Up) { -2.5 } else { 2.5 };
            line(vec2(-5., -y), vec2(0., y));
            line(vec2(0., y), vec2(5., -y));
        }
        Icon::Remove => {
            line(vec2(-4., -4.), vec2(4., 4.));
            line(vec2(4., -4.), vec2(-4., 4.));
        }
    }
    response.on_hover_text(label)
}

fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

fn title<'a>(state: &'a State, current: &'a Item) -> &'a str {
    if state.tags.title.is_empty() {
        &current.name
    } else {
        &state.tags.title
    }
}

impl Player {
    fn poll_picker(&mut self, ui: &Ui) {
        if let Some(future) = &mut self.picker {
            let wake = Waker::from(Arc::new(Repaint(ui.ctx().clone())));
            if let Poll::Ready(files) = future.as_mut().poll(&mut Context::from_waker(&wake)) {
                self.picker = None;
                if let Some(files) = files {
                    if files.len() > LIMIT {
                        self.notice = Some(Failure::QueueFull);
                    } else {
                        self.add(files.iter().map(|file| file.path().to_owned()).collect());
                    }
                }
            }
        }
    }

    fn snapshot(&mut self, ui: &Ui) -> State {
        let state = self.control.lock().clone();
        if state.status.active()
            && ui.is_visible()
            && !ui.input(|i| i.viewport().minimized.unwrap_or(false))
        {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if self
            .cover
            .as_ref()
            .is_some_and(|(tags, _)| !Arc::ptr_eq(tags, &state.tags))
        {
            self.cover = None;
        }
        state
    }

    fn transport(&mut self, ui: &mut Ui, state: &State, compact: bool) {
        let side = if compact { 30. } else { 42. };
        if icon(
            ui,
            Icon::Previous,
            side,
            state.queue.can_previous(),
            "Предыдущая запись",
        )
        .clicked()
        {
            self.apply(Action::Previous);
        }
        let (glyph, action, label) = if state.status.active() {
            (
                Icon::Pause,
                Action::Pause,
                if compact {
                    "Пауза"
                } else {
                    "Пауза (K)"
                },
            )
        } else if matches!(state.status, Status::Failed(_)) {
            (Icon::Play, Action::Play, "Повторить попытку")
        } else {
            (
                Icon::Play,
                Action::Play,
                if compact {
                    "Воспроизвести"
                } else {
                    "Воспроизвести (L)"
                },
            )
        };
        if icon(ui, glyph, if compact { side } else { 54. }, true, label).clicked() {
            self.apply(action);
        }
        if icon(
            ui,
            Icon::Next,
            side,
            state.queue.can_advance(),
            "Следующая запись",
        )
        .clicked()
        {
            self.apply(Action::Next);
        }
        if !compact
            && icon(
                ui,
                Icon::Stop,
                side,
                state.status != Status::Ready,
                "Остановить (X)",
            )
            .clicked()
        {
            self.apply(Action::Stop);
        }
    }

    /// Inline transport for the chat header. Returns true only when the
    /// user chooses to open the full view. Never reads global shortcuts.
    pub fn compact_ui(&mut self, ui: &mut Ui) -> bool {
        let state = self.snapshot(ui);
        let Some(current) = state.queue.selected() else {
            return false;
        };
        let open = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                self.transport(ui, &state, true);
                let text = if matches!(state.status, Status::Failed(_)) {
                    "Ошибка воспроизведения"
                } else {
                    title(&state, current)
                };
                ui.add_sized(
                    [ui.available_width(), 30.],
                    Button::new(text).truncate().frame(false),
                )
                .on_hover_text("Открыть плеер")
                .clicked()
            })
            .inner;
        self.compact_seek(ui, &state, open);
        open
    }

    /// Expanded view. No audio is selected, opened or played automatically
    /// when this panel is first shown.
    pub fn ui(&mut self, ui: &mut Ui) {
        self.poll_picker(ui);
        let state = self.snapshot(ui);
        ui.horizontal(|ui| {
            ui.heading("Плеер");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.picker.is_none() && state.queue.items.len() < LIMIT,
                        Button::new("Добавить файлы").corner_radius(15),
                    )
                    .clicked()
                {
                    let dialog = rfd::AsyncFileDialog::new()
                        .set_title("Добавить аудио в очередь")
                        .add_filter("Аудио", input::AUDIO);
                    self.picker = Some(Box::pin(dialog.pick_files()));
                    ui.ctx().request_repaint();
                }
            });
        });
        if let Some(err) = self.notice {
            ui.colored_label(ui.visuals().error_fg_color, err.message());
        }
        let Some(current) = state.queue.selected() else {
            ui.add_space(16.);
            ui.label("Выберите аудиофайлы на этом устройстве.");
            ui.weak("WAV, MP3 или FLAC до 512 МиБ. Очередь доступна только в этом сеансе.");
            return;
        };
        let search_id = ui.make_persistent_id("oblique-queue-search");
        self.shortcuts(ui, &state, current, search_id);
        ui.add_space(8.);
        self.now_playing(ui, &state, current);
        if let Status::Failed(e) = state.status {
            ui.colored_label(ui.visuals().error_fg_color, e.message());
        }
        if let Some(duration) = state.duration {
            self.progress(ui, &state, current, duration);
        }
        ui.horizontal(|ui| {
            ui.add_space(
                ((ui.available_width() - 180. - 3. * ui.spacing().item_spacing.x) / 2.).max(0.),
            );
            self.transport(ui, &state, false);
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(state.queue.shuffle, "Вразброс")
                .on_hover_text("Переключить случайный порядок (S)")
                .clicked()
            {
                self.apply(Action::Shuffle);
            }
            let repeat = match state.queue.repeat {
                Repeat::Off => "Без повтора",
                Repeat::All => "Повторять все",
                Repeat::One => "Повторять одну",
            };
            if ui
                .selectable_label(state.queue.repeat != Repeat::Off, repeat)
                .on_hover_text("Сменить режим повтора (R)")
                .clicked()
            {
                self.apply(Action::Repeat);
            }
        });
        ui.horizontal(|ui| {
            let mut level = self.control.volume.load(Ordering::Relaxed);
            let label = ui.label("Громкость");
            ui.spacing_mut().slider_width = (ui.available_width() - 60.).clamp(60., 280.);
            if ui
                .add(
                    Slider::new(&mut level, 0..=100)
                        .trailing_fill(true)
                        .show_value(false),
                )
                .labelled_by(label.id)
                .changed()
            {
                self.control.volume.store(level, Ordering::Relaxed);
            }
            ui.label(format!("{level}%"));
        });
        if !state.tags.lines.is_empty() && state.duration.is_some() {
            ui.collapsing("Текст из файла", |ui| {
                let lines = &state.tags.lines;
                let next = lines.partition_point(|line| line.0 <= state.position);
                for (i, (ms, text)) in lines
                    .iter()
                    .enumerate()
                    .take(next + 2)
                    .skip(next.saturating_sub(3))
                {
                    if ui.selectable_label(i + 1 == next, text).clicked() {
                        self.apply(Action::Seek(current.id, *ms));
                    }
                }
            });
        }
        self.queue_ui(ui, &state, current, search_id);
    }

    fn queue_ui(&mut self, ui: &mut Ui, state: &State, current: &Item, search_id: egui::Id) {
        ui.horizontal(|ui| {
            ui.strong(format!("Очередь · {}", state.queue.items.len()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.queue_query.trim().is_empty(),
                        Button::new("Очистить").small(),
                    )
                    .on_disabled_hover_text("Сбросьте поиск, чтобы очистить всю очередь")
                    .clicked()
                {
                    self.apply(Action::Clear);
                }
            });
        });
        let changed = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                let field = ui
                    .add_sized(
                        [ui.available_width() - 33., 30.],
                        egui::TextEdit::singleline(&mut self.queue_query)
                            .id(search_id)
                            .hint_text("Поиск по имени файла")
                            .char_limit(160),
                    )
                    .accessible_name("Поиск по имени файла")
                    .on_hover_text(
                        ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                            Modifiers::COMMAND,
                            Key::F,
                        )),
                    );
                if field.gained_focus() {
                    field.scroll_to_me(Some(Align::Center));
                }
                let clear = icon(
                    ui,
                    Icon::Remove,
                    30.,
                    !self.queue_query.is_empty(),
                    "Сбросить поиск",
                );
                if clear.clicked() {
                    self.queue_query.clear();
                    field.request_focus();
                }
                field.changed() || clear.clicked()
            })
            .inner;
        let filtered = state.queue.matching_indices(&self.queue_query);
        let count = filtered.as_ref().map_or(state.queue.items.len(), Vec::len);
        if count == 0 {
            ui.weak("В очереди ничего не найдено");
            return;
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("oblique-queue")
            .max_height(208.);
        if changed {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let next = state.queue.up_next();
        let item_at = |row: usize| {
            let i = filtered.as_ref().map_or(row, |indices| indices[row]);
            &state.queue.items[i]
        };
        scroll.show_rows(ui, 32., count, |ui, range| {
            for row in range {
                let item = item_at(row);
                // Keep keyboard focus on the same entry across reordering.
                let row_scope = egui::UiBuilder::new().scope_id(search_id.with(("row", item.id)));
                ui.scope_builder(row_scope, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        let button = Button::new(&item.name)
                            .truncate()
                            .corner_radius(12)
                            .selected(item.id == current.id);
                        let title = ui
                            .add_sized([ui.available_width() - 132., 32.], button)
                            .on_hover_text(&item.name);
                        if title.clicked() {
                            self.apply(Action::Select(item.id));
                        }
                        let queued = next == Some(item.id);
                        if icon(
                            ui,
                            Icon::PlayNext(queued),
                            30.,
                            item.id != current.id && !queued,
                            if queued {
                                "Следующая запись"
                            } else {
                                "Поставить следующей"
                            },
                        )
                        .clicked()
                        {
                            self.apply(Action::PlayNext(item.id));
                        }
                        let focused = title.has_focus() && self.accepts_shortcuts(ui);
                        for (delta, key, kind, label) in [
                            (-1, Key::ArrowUp, Icon::Up, "Поднять"),
                            (1, Key::ArrowDown, Icon::Down, "Опустить"),
                        ] {
                            let neighbor = row.checked_add_signed(delta).filter(|&i| i < count);
                            let arrow = icon(ui, kind, 30., neighbor.is_some(), label);
                            if let Some(other) = neighbor
                                && (arrow.clicked()
                                    || focused
                                        && ui.input_mut(|input| {
                                            take_press(input, Modifiers::ALT, key)
                                        }))
                            {
                                self.apply(Action::Swap(item.id, item_at(other).id));
                                if focused || arrow.has_focus() {
                                    let offset = delta as f32 * (32. + ui.spacing().item_spacing.y);
                                    ui.scroll_to_rect(title.rect.translate(vec2(0., offset)), None);
                                }
                            }
                        }
                        if icon(ui, Icon::Remove, 30., true, "Убрать из очереди").clicked()
                        {
                            self.apply(Action::Remove(item.id));
                        }
                    })
                });
            }
        });
    }

    fn now_playing(&mut self, ui: &mut Ui, state: &State, current: &Item) {
        if self.cover.is_none()
            && let Some(image) = &state.tags.cover
        {
            let handle = ui
                .ctx()
                .load_texture("oblique-cover", image.clone(), Default::default());
            self.cover = Some((state.tags.clone(), handle));
        }
        ui.horizontal(|ui| {
            if let Some((_, texture)) = &self.cover {
                ui.add(
                    egui::Image::new(texture)
                        .fit_to_exact_size(Vec2::splat(64.))
                        .corner_radius(14),
                );
            } else {
                let (area, _) = ui.allocate_exact_size(Vec2::splat(64.), Sense::hover());
                let p = ui.painter();
                p.rect_filled(area, 17, ui.visuals().selection.bg_fill);
                for (i, height) in [11., 23., 34., 17., 24.].into_iter().enumerate() {
                    let c = area.center() + vec2((i as f32 - 2.) * 7., 0.);
                    p.rect_filled(
                        Rect::from_center_size(c, vec2(4., height)),
                        2,
                        ui.visuals().hyperlink_color,
                    );
                }
            }
            ui.vertical(|ui| {
                ui.add(
                    egui::Label::new(RichText::new(title(state, current)).strong().size(17.))
                        .truncate(),
                );
                if !state.tags.artist.is_empty() {
                    ui.add(egui::Label::new(&state.tags.artist).truncate());
                }
                ui.weak(match state.status {
                    Status::Ready => "Готово к воспроизведению",
                    Status::Loading => "Загрузка…",
                    Status::Playing => "Воспроизведение",
                    Status::Paused => "Пауза",
                    Status::Finished => "Очередь завершена",
                    Status::Failed(_) => "Воспроизведение прервано",
                });
            });
        });
    }

    fn progress(&mut self, ui: &mut Ui, state: &State, current: &Item, total: u64) {
        let mut pos = self
            .scrub
            .filter(|(id, _)| *id == current.id)
            .map_or(state.position, |(_, ms)| ms)
            .min(total);
        ui.horizontal(|ui| {
            ui.label(clock(pos));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(clock(total));
            });
        });
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = ui.available_width();
            let r = ui.add(
                Slider::new(&mut pos, 0..=total)
                    .trailing_fill(true)
                    .smart_aim(false)
                    .show_value(false),
            );
            r.widget_info(|| WidgetInfo::slider(true, pos as f64 / 1000., "Позиция в секундах"));
            if r.dragged() {
                self.scrub = Some((current.id, pos));
            } else if r.changed() || r.drag_stopped() {
                self.apply(Action::Seek(current.id, pos));
            }
        });
    }

    fn accepts_shortcuts(&self, ui: &Ui) -> bool {
        self.picker.is_none()
            && ui.is_enabled()
            && ui.memory(|m| m.top_modal_layer().is_none())
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input(|input| input.focused)
    }

    fn shortcuts(&mut self, ui: &Ui, state: &State, current: &Item, search_id: egui::Id) {
        // Never intercept keyboard input destined for a text field, slider,
        // navigation control or another part of the conversation.
        if ui.memory(|m| m.focused().is_some()) || !self.accepts_shortcuts(ui) {
            return;
        }
        if ui.input_mut(|input| take_press(input, Modifiers::COMMAND, Key::F)) {
            ui.memory_mut(|m| m.request_focus(search_id));
            return;
        }
        let action = ui.input_mut(|input| {
            for (key, action) in [
                (Key::X, Action::Stop),
                (Key::K, Action::Pause),
                (Key::L, Action::Play),
                (Key::Space, Action::Toggle),
                (Key::N, Action::Next),
                (Key::P, Action::Previous),
                (Key::R, Action::Repeat),
                (Key::S, Action::Shuffle),
            ] {
                if take_press(input, Modifiers::NONE, key) {
                    return Some(action);
                }
            }
            let total = state.duration?;
            for (key, ms) in [(Key::Home, 0), (Key::End, total.saturating_sub(500))] {
                if input.consume_key(Modifiers::NONE, key) {
                    return Some(Action::Seek(current.id, ms));
                }
            }
            for (modifiers, step) in [
                (Modifiers::CTRL, 30000),
                (Modifiers::SHIFT, 15000),
                (Modifiers::NONE, 5000),
            ] {
                if input.consume_key(modifiers, Key::ArrowLeft) {
                    return Some(Action::Seek(
                        current.id,
                        state.position.saturating_sub(step),
                    ));
                }
                if input.consume_key(modifiers, Key::ArrowRight) {
                    return Some(Action::Seek(
                        current.id,
                        (state.position + step).min(total.saturating_sub(500)),
                    ));
                }
            }
            None
        });
        if let Some(action) = action {
            self.apply(action);
        }
    }
}

// Mode switches and track changes are discrete. Holding a key or adding
// modifiers for a system shortcut must not toggle the player repeatedly.
fn take_press(input: &mut egui::InputState, modifiers: Modifiers, key: Key) -> bool {
    let mut pressed = false;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key: k,
            pressed: true,
            repeat: false,
            modifiers: m,
            ..
        } = event
            && *k == key
            && m.matches_exact(modifiers)
        {
            pressed = true;
            return false;
        }
        true
    });
    pressed
}
