mod above;
mod bubbles;
pub(crate) mod calls;
mod chat_menu;
pub(crate) mod connection;
pub(crate) mod content;
pub(crate) mod corner;
pub(crate) mod deletion;
mod details;
pub(crate) use details::forget_filter;
mod dialog_mute;
mod double_click;
pub(crate) mod emoji;
pub(crate) mod faces;
mod filters;
mod find;
pub(crate) mod forum_history;
pub(crate) mod forum_topics;
pub(crate) mod forward;
pub(crate) mod global_search;
#[cfg(test)]
mod inactive;
pub(crate) mod indicators;
mod inline_buttons;
pub(crate) use inline_buttons::callback as bot_callback;
#[cfg(all(test, feature = "lab"))]
pub(crate) use inline_buttons::inline_copy_pending;
pub(crate) use inline_buttons::{
    inline_copy_before_event, inline_copy_modal_free, reconcile_inline_copy, revoke_inline_copy,
};
pub(crate) mod links;
mod markers;
pub(crate) mod message_link;
pub(crate) mod moderation;
mod mute_menu;
pub(crate) mod older;
mod pending;
pub(crate) mod photo;
pub(crate) mod pinned_bar;
pub(crate) mod poll;
mod portraits;
mod presence;
pub(crate) use presence::plural;
pub(crate) mod question;
mod reaction_counts;
pub(crate) mod reaction_picker;
pub(crate) mod removal;
mod rich_text;
mod row;
pub(crate) mod text_selection;
mod ticks;
pub(crate) use row::Look;
pub(crate) mod schedule;
pub(crate) mod shot;
pub(crate) mod typing;
mod unread_mark;
mod when;

use crate::actions::{Change, Operation};
use crate::chat_keys;
use crate::heights;
use crate::model::{
    DialogPage, Model,
    answered::Original,
    held::{OFFLINE, Waits},
    text_prefix,
};
use crate::profile::Settings;
use crate::streamer;
use crate::theme::{Hover, Palette};
use eframe::egui::{
    self, Align, Align2, Button, Color32, FontId, Frame, Layout, Panel, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};
use faces::Album;
use oblique_telegram::{Command, MessageId, MessageLink, PeerId, Scope};
use std::borrow::Cow;

pub enum Route {
    Player,
    Settings,
    Accounts,
    Contacts,
    Save,
}
#[derive(Clone, Copy)]
enum Glyph {
    Night,
    Player,
    Chats,
    Archive,
    Contacts,
    Person,
    Settings,
    Search,
    Back,
    Send,
    Emoji,
    Split,
    Close,
    Info,
    Pin,
    Veil,
}

/// One transition per visible control. A reversal or a change in speed starts
/// at the current radius, including when the spring has reached the circle.
#[derive(Clone, Copy)]
struct HoverTransition {
    start: f64,
    from: f32,
    target: bool,
    style: Hover,
}

impl HoverTransition {
    // SpatialDefault in MawGram 005e8da8, extera/maw_motion.h. Keep the
    // spring bounded for shape interpolation, as in paintSend.
    fn progress(self, t: f32) -> f32 {
        if t <= 0. || t >= 1. {
            return t.clamp(0., 1.);
        }
        if self.style.expressive {
            let decay = 0.74_f32 * 10.4;
            let omega = 10.4 * (1. - 0.74_f32.powi(2)).sqrt();
            let phase = omega * t;
            // The first peak is already clamped to a circle. Ignore later
            // oscillations even if a slow frame skipped the entire peak.
            if phase >= std::f32::consts::PI {
                return 1.;
            }
            let (sin, cos) = phase.sin_cos();
            let rest = (-decay * t).exp() * (cos + decay / omega * sin);
            (1. - rest * (1. - (-decay).exp() * t)).clamp(0., 1.)
        } else {
            // Material emphasized deceleration, cubic-bezier(.05,.7,.1,1).
            let curve = |u: f32, a, b| {
                let v = 1. - u;
                3. * v * v * u * a + 3. * v * u * u * b + u * u * u
            };
            let (mut lo, mut hi) = (0., 1.);
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                if curve(mid, 0.05, 0.1) < t {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            curve((lo + hi) * 0.5, 0.7, 1.)
        }
    }

    fn value(self, now: f64, base_ms: f32) -> f32 {
        if self.from == f32::from(self.target) {
            return self.from;
        }
        let elapsed = (now - self.start) as f32;
        let t = self.progress(elapsed / self.style.seconds(base_ms));
        egui::lerp(self.from..=f32::from(self.target), t)
    }
}

fn hover(ui: &Ui, response: &egui::Response, style: Option<Hover>, base_ms: f32) -> f32 {
    let id = response.id.with("hover");
    let target = response.hovered();
    let (now, active) = ui.input(|i| (i.time, active_window(i)));
    let Some(style) = style.filter(|_| active && ui.is_rect_visible(response.rect)) else {
        ui.data_mut(|data| data.remove::<HoverTransition>(id));
        return f32::from(target);
    };
    let value = ui.data_mut(|data| {
        let state = data.get_temp_mut_or_insert_with(id, || HoverTransition {
            start: now,
            from: f32::from(target),
            target,
            style,
        });
        let value = state.value(now, base_ms);
        if state.target != target || state.style != style {
            *state = HoverTransition {
                start: now,
                from: value,
                target,
                style,
            };
        }
        value
    });
    if value != f32::from(target) {
        style.cadence.request(ui);
    }
    value
}

fn icon(ui: &mut Ui, glyph: Glyph, title: &str, selected: bool, p: Palette) -> egui::Response {
    let size = if matches!(glyph, Glyph::Send) {
        43.
    } else {
        36.
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let paint = ui.painter();
    let c = rect.center();
    let fill = if matches!(glyph, Glyph::Send) {
        p.primary
    } else if selected {
        p.selected
    } else if response.hovered() || response.has_focus() {
        p.high
    } else {
        Color32::TRANSPARENT
    };
    let color = if matches!(glyph, Glyph::Send) {
        p.on_primary
    } else if selected || response.hovered() {
        p.text
    } else {
        p.muted
    };
    if p.expressive && selected && matches!(glyph, Glyph::Chats | Glyph::Archive) {
        paint.circle_filled(c, 14., fill);
        for i in 0..10 {
            let dir = Vec2::angled(i as f32 * std::f32::consts::TAU / 10.);
            paint.circle_filled(c + dir * 12.7, 5.2, fill);
        }
    } else {
        let base_ms = if matches!(glyph, Glyph::Send) {
            260.
        } else {
            170.
        };
        let progress = hover(ui, &response, p.hover, base_ms);
        let radius = f32::from(p.round.min(14));
        paint.rect_filled(
            rect,
            (radius + (size / 2. - radius) * progress).round() as u8,
            fill,
        );
    }
    if response.has_focus() {
        let color = if matches!(glyph, Glyph::Send) {
            p.on_primary
        } else {
            p.primary
        };
        paint.rect_stroke(
            rect.shrink(1.),
            p.round.min(16),
            Stroke::new(2., color),
            egui::StrokeKind::Inside,
        );
    }
    let stroke = Stroke::new(1.8, color);
    let line = |a: f32, b: f32, d: f32, e: f32| {
        paint.line_segment([c + vec2(a, b), c + vec2(d, e)], stroke)
    };
    let rect = |w: f32, h: f32| {
        paint.rect_stroke(
            Rect::from_center_size(c, vec2(w, h)),
            4,
            stroke,
            egui::StrokeKind::Inside,
        )
    };
    match glyph {
        Glyph::Veil => {
            let lid = |sign: f32| {
                let points = (0..=12).map(|i| {
                    let x = i as f32 / 6. - 1.;
                    c + vec2(10. * x, sign * 6. * (1. - x * x))
                });
                paint.add(egui::Shape::line(points.collect(), stroke));
            };
            lid(-1.);
            lid(1.);
            paint.circle_stroke(c, 2.6, stroke);
            line(-8., 8., 8., -8.);
        }
        Glyph::Night => {
            paint.circle_stroke(c, 9.5, stroke);
            paint.add(egui::Shape::line(
                (0..=20)
                    .map(|i| {
                        let a = std::f32::consts::PI * i as f32 / 20.;
                        c + vec2(5.5 * a.sin(), 9.5 * a.cos())
                    })
                    .collect(),
                stroke,
            ));
        }
        Glyph::Player => {
            line(-4., -6., 8., -9.);
            line(-4., -6., -4., 7.);
            line(8., -9., 8., 4.);
            paint.circle_filled(c + vec2(-7., 7.), 3.5, color);
            paint.circle_filled(c + vec2(5., 4.), 3.5, color);
        }
        Glyph::Chats => {
            rect(20., 15.);
            line(-5., 7., -7., 11.);
            line(-7., 11., 0., 7.);
            line(-5., -2., 5., -2.);
            line(-5., 2., 2., 2.);
        }
        Glyph::Person => {
            paint.circle_stroke(c - vec2(0., 5.), 4.5, stroke);
            paint.add(egui::Shape::line(
                (0..=16)
                    .map(|i| {
                        c + vec2(0., 9.) + Vec2::angled(-std::f32::consts::PI * i as f32 / 16.) * 8.
                    })
                    .collect(),
                stroke,
            ));
        }
        Glyph::Contacts => {
            // An address book: a cover with a person and three index tabs.
            rect(16., 20.);
            paint.circle_stroke(c - vec2(0., 3.), 2.6, stroke);
            paint.add(egui::Shape::line(
                (0..=12)
                    .map(|i| {
                        c + vec2(0., 6.)
                            + Vec2::angled(-std::f32::consts::PI * i as f32 / 12.) * 4.6
                    })
                    .collect(),
                stroke,
            ));
            for y in [-5., 0., 5.] {
                line(8., y, 11., y);
            }
        }
        Glyph::Archive => {
            rect(19., 17.);
            line(-9., -3., 9., -3.);
            line(-3., 1., 3., 1.);
        }
        Glyph::Settings => {
            paint.circle_stroke(c, 7.8, stroke);
            paint.circle_stroke(c, 3., stroke);
            for i in 0..8 {
                let d = Vec2::angled(i as f32 * std::f32::consts::TAU / 8.);
                paint.line_segment([c + d * 7.8, c + d * 10.], Stroke::new(3., color));
            }
        }
        Glyph::Search => {
            paint.circle_stroke(c - vec2(2., 2.), 6.7, stroke);
            line(3., 3., 9., 9.);
        }
        Glyph::Pin => {
            // Pushpin: cap, shoulder, stem. Same stroke and target as the toolbar.
            line(-5., -9., 5., -9.);
            line(-3., -9., -3., -2.);
            line(3., -9., 3., -2.);
            line(-3., -2., -7., 2.);
            line(3., -2., 7., 2.);
            line(-7., 2., 7., 2.);
            line(0., 2., 0., 10.);
        }
        Glyph::Info => {
            paint.circle_stroke(c, 9., stroke);
            line(0., -1., 0., 5.);
            paint.circle_filled(c - vec2(0., 4.), 1.3, color);
        }
        Glyph::Split => {
            rect(20., 18.);
            line(3., -8., 3., 8.);
        }
        Glyph::Back => {
            line(-8., 0., 8., 0.);
            line(-8., 0., -1., -7.);
            line(-8., 0., -1., 7.);
        }
        Glyph::Emoji => {
            paint.circle_stroke(c, 10., stroke);
            for x in [-3.5, 3.5] {
                paint.circle_filled(c + vec2(x, -2.), 1.25, color);
            }
            paint.add(egui::Shape::line(
                (-4..=4)
                    .map(|x| c + vec2(x as f32, 5. - (x * x) as f32 / 7.))
                    .collect(),
                stroke,
            ));
        }
        Glyph::Send => {
            line(-8., -9., 10., 0.);
            line(10., 0., -8., 9.);
            line(-8., 9., -5., 0.);
            line(-5., 0., -8., -9.);
            line(-5., 0., 4., 0.);
        }
        Glyph::Close => {
            line(-6., -6., 6., 6.);
            line(-6., 6., 6., -6.);
        }
    }
    response.on_hover_text(title)
}

pub(crate) fn avatar(ui: &Ui, c: Pos2, r: f32, id: PeerId, title: &str, p: Palette) {
    const COLORS: [[u8; 3]; 8] = [
        [154, 96, 134],
        [65, 126, 186],
        [40, 133, 122],
        [182, 91, 64],
        [115, 91, 171],
        [63, 119, 144],
        [131, 119, 63],
        [176, 83, 120],
    ];
    let [red, green, blue] = COLORS[id.0.unsigned_abs() as usize % COLORS.len()];
    crate::avatar::draw(
        ui,
        c,
        r,
        p.shape,
        p.avatar_corners,
        p.rotation,
        Color32::from_rgb(red, green, blue),
    );
    let initials: String = title
        .split_whitespace()
        .filter_map(|s| s.chars().next())
        .take(2)
        .collect();
    ui.painter().text(
        c,
        Align2::CENTER_CENTER,
        initials,
        FontId::proportional(r * 0.83),
        Color32::WHITE,
    );
}

fn rail(ui: &mut Ui, m: &mut Model, p: Palette, s: &mut Settings) -> Option<Route> {
    use crate::navigation::Item;
    let slot = s.active;
    let mut route = None;
    ui.vertical_centered(|ui| {
        ui.add_space(8.);
        if icon(ui, Glyph::Person, &format!("Аккаунт №{slot}"), false, p).clicked() {
            route = Some(Route::Accounts);
        }
        ui.label(
            RichText::new(format!("№{slot}"))
                .size(if slot < 100 { 15.0 } else { 13.0 })
                .strong()
                .background_color(p.secondary),
        );
        ui.add_space(5.);
        let (top, bottom) = s.theme.navigation.visible();
        let mut item = |ui: &mut Ui, action: Item| {
            let (glyph, selected) = match action {
                Item::Chats => (Glyph::Chats, !m.archived),
                Item::Contacts => (Glyph::Contacts, false),
                Item::Archive => (Glyph::Archive, m.archived),
                Item::Search => (Glyph::Search, false),
                Item::Night => (Glyph::Night, p.dark),
                Item::Settings => (Glyph::Settings, false),
                Item::Player => (Glyph::Player, false),
            };
            if icon(ui, glyph, action.title(), selected, p).clicked() {
                match action {
                    Item::Chats | Item::Archive => m.select_folder(action == Item::Archive),
                    Item::Contacts => route = Some(Route::Contacts),
                    Item::Settings => route = Some(Route::Settings),
                    Item::Player => route = Some(Route::Player),
                    Item::Night => {
                        s.theme.night = Some(!p.dark);
                        route = Some(Route::Save);
                    }
                    Item::Search => {
                        // The field appears after this click, which would take
                        // the cursor out of it.
                        m.find_chat = true;
                        ui.ctx().request_repaint();
                    }
                }
            }
        };
        for action in top.into_iter().flatten() {
            item(ui, action);
        }
        let reveal = ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.add_space(8.);
            for action in bottom.into_iter().rev().flatten() {
                item(ui, action);
            }
            // Without room it would lie over another button and take its clicks.
            // The settings page has the same switch.
            p.streamer.on()
                && ui.available_height() >= 36.
                && icon(ui, Glyph::Veil, "Выключить режим стримера", true, p).clicked()
        });
        if reveal.inner {
            s.theme.streamer.turn_off();
            route = Some(Route::Save);
        }
    });
    route
}

fn preview_line(text: &str, draft: bool) -> Cow<'_, str> {
    let text = text_prefix(text, 85);
    if !draft && !text.contains(['\n', '\r']) {
        return Cow::Borrowed(text);
    }
    let prefix = if draft { "Черновик  " } else { "" };
    let mut line = String::with_capacity(prefix.len() + text.len());
    line.push_str(prefix);
    line.extend(text.chars().map(|c| match c {
        '\r' | '\n' => ' ',
        c => c,
    }));
    Cow::Owned(line)
}

#[test]
fn dialog_labels_preserve_character_limits_and_newlines() {
    let long = "🇦🇲📆 أهلا Й\r\n".repeat(40);
    let plain = "👋".repeat(90);
    for text in ["", "Сбор в 8", "1\r2\n3", &plain, &long] {
        for limit in [80, 85, 256] {
            assert_eq!(
                text_prefix(text, limit),
                text.chars().take(limit).collect::<String>()
            );
        }
        let expected = text
            .chars()
            .take(85)
            .collect::<String>()
            .replace(['\n', '\r'], " ");
        assert_eq!(preview_line(text, false), expected);
        assert_eq!(preview_line(text, true), format!("Черновик  {expected}"));
    }
    assert!(matches!(preview_line(&plain, false), Cow::Borrowed(_)));
}

/// The response pointer position may be replaced by a later PointerMoved
/// in this batch. Accept only the actual single release for the intended button.
fn unique_release_position(events: &[egui::Event], button: egui::PointerButton) -> Option<Pos2> {
    let mut releases = events.iter().filter_map(|event| match event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed: false,
            ..
        } => Some((*button, *pos)),
        _ => None,
    });
    let (actual, pos) = releases.next()?;
    (actual == button && releases.next().is_none()).then_some(pos)
}

fn pointer_in_current_rect(response: &egui::Response, pos: Pos2) -> bool {
    let pos = response
        .ctx
        .layer_transform_from_global(response.layer_id)
        .map_or(pos, |transform| transform * pos);
    response.interact_rect.contains(pos)
}

fn pointer_released_here(response: &egui::Response, button: egui::PointerButton) -> bool {
    response
        .ctx
        .input(|input| unique_release_position(&input.raw.events, button))
        .is_some_and(|pos| pointer_in_current_rect(response, pos))
}

fn secondary_released_here(response: &egui::Response) -> bool {
    if response.long_touched() {
        // Genuine touch-hold is a distinct egui action with no release yet.
        // Its press origin and current position must both remain in this row.
        let (origin, current, released) = response.ctx.input(|input| {
            (
                input.pointer.press_origin(),
                input.pointer.interact_pos(),
                input.raw.events.iter().any(|event| {
                    matches!(event, egui::Event::PointerButton { pressed: false, .. })
                }),
            )
        });
        !released
            && origin.is_some_and(|pos| pointer_in_current_rect(response, pos))
            && current.is_some_and(|pos| pointer_in_current_rect(response, pos))
    } else {
        response.clicked_by(egui::PointerButton::Secondary)
            && pointer_released_here(response, egui::PointerButton::Secondary)
    }
}

/// What was chosen in the menu of a chat.
#[derive(Default)]
struct RowMenu {
    mute: Option<(PeerId, oblique_telegram::MuteChange)>,
    choice: Option<(PeerId, chat_menu::Choice)>,
    /// To be opened beside the other chat, and whether the pointer chose that.
    alongside: Option<(PeerId, bool)>,
}

fn row_menu(ui: &mut Ui, m: &mut Model, peer: PeerId, now: Option<i64>, p: &Palette) -> RowMenu {
    let mut chosen = RowMenu::default();
    let custom = m.folders.custom(m.scope);
    let Some(d) = m.dialog(peer) else {
        return chosen;
    };
    let (pinned, archived) = (d.pinned, d.archived);
    let notifies = m.mute_state(d, now);
    let muting = m.muting.contains_key(&peer);
    let items = chat_menu::Items::of(m, d);
    let opened = items.opened(ui);
    let item = |ui: &mut Ui, label: &str| items.item(ui, true, label).clicked();
    if item(
        ui,
        match (custom, pinned) {
            (true, true) => "Открепить в общем списке",
            (true, false) => "Закрепить в общем списке",
            (false, true) => "Открепить",
            (false, false) => "Закрепить",
        },
    ) {
        m.commands.push(Command::PinDialog {
            peer,
            pinned: !pinned,
        });
        ui.close();
    }
    if item(
        ui,
        if archived {
            "Вернуть из архива"
        } else {
            "В архив"
        },
    ) {
        m.commands.push(Command::Archive {
            peer,
            archived: !archived,
        });
        ui.close();
    }
    if let Some(change) = mute_menu::show(ui, notifies, muting, items, now) {
        chosen.mute = Some((peer, change));
    }
    if let Some(picked) = opened.mark(ui, items) {
        chosen.choice = Some((peer, picked));
    }
    let alongside = ui.button("Открыть рядом");
    if alongside.clicked() {
        m.split_pick = true;
        chosen.alongside = Some((peer, alongside.clicked_by(egui::PointerButton::Primary)));
        ui.close();
    }
    if let Some(picked) = opened.removal(ui, items, p) {
        chosen.choice = Some((peer, picked));
    }
    chosen
}

fn list(ui: &mut Ui, m: &mut Model, s: &Settings, p: Palette, reveal: Option<usize>) {
    connection::line(ui, m, p);
    ui.add_space(4.);
    if m.split_pick {
        ui.colored_label(p.primary, "Выберите второй чат");
    }
    if global_search::panel(ui, m, s, &p) {
        return;
    }
    Frame::new()
        .fill(p.high)
        .corner_radius(24)
        .inner_margin(3)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let search_id = chat_keys::list_id(m.scope);
                if icon(ui, Glyph::Search, "Найти диалог", false, p).clicked() {
                    ui.memory_mut(|mem| mem.request_focus(search_id));
                }
                filters::search(ui, m, p, search_id);
            });
        });
    global_search::button(ui, m, &p);
    if let Some(action) = crate::folder_view::show(ui, &m.folders, m.scope, &s.theme, p) {
        m.folder_action(action);
    }
    let custom = m.folders.custom(m.scope);
    // A folder also takes chats from the archive.
    let page = if custom { m.folder_page() } else { m.page() };
    m.folders
        .schedule_mute_refresh(ui.ctx(), m.scope, m.folder_time());
    if custom {
        let waits = m.folder_waits();
        crate::folder_view::hint(ui, m.folders.unknown, m.folder_limited(), waits);
    }
    if m.filtered.is_empty() && page != DialogPage::Loading {
        if let Some(text) = filters::empty(m) {
            ui.label(text);
        } else if page == DialogPage::End && !(custom && m.folder_incomplete()) {
            ui.label(if custom {
                "В этой папке нет чатов"
            } else if m.archived {
                "В архиве нет чатов"
            } else {
                "Диалоги не найдены"
            });
        }
    }
    let height = if s.compact { 54. } else { 68. };
    ui.spacing_mut().item_spacing.y = 3.;
    let stride = height + ui.spacing().item_spacing.y;
    let visible = ui.available_height().max(height);
    let mut picked = None;
    let (mut mute, mut choice) = (None, None);
    let mut menu: Option<(PeerId, egui::Popup<'static>)> = None;
    let n = m.filtered.len();
    let mut mutes = dialog_mute::Badges::new(&m.clock);
    let times = when::Times::new(mutes.now());
    let rows = n + usize::from(page != DialogPage::End);
    let salt = crate::folder_view::ScrollSalt {
        scope: m.scope,
        archived: m.archived,
        filter: m.dialog_filter(),
        custom: m
            .folders
            .book
            .selected(m.scope)
            .filter(|id| matches!(id, oblique_telegram::folder_projection::TabId::Folder(_))),
    };
    let mut dialogs_scroll_area = ScrollArea::vertical();
    if let Some(row) = reveal {
        let top = row as f32 * stride;
        let bottom = top + height;
        // ScrollArea converts the salt to IdSalt before making its widget ID.
        let id = ui.make_persistent_id(egui::IdSalt::new(salt));
        let offset = egui::scroll_area::State::load(ui.ctx(), id)
            .map_or(0., |state| state.clamped_offset().y);
        dialogs_scroll_area =
            dialogs_scroll_area.vertical_scroll_offset(offset.clamp(bottom - visible, top));
    } else if let Some(offset) = m.shifted_dialog_offset(stride) {
        let max = (rows as f32 * stride - ui.spacing().item_spacing.y - visible).max(0.);
        dialogs_scroll_area = dialogs_scroll_area.vertical_scroll_offset(offset.min(max));
    }
    let scroll = dialogs_scroll_area
        .id_salt(salt)
        .auto_shrink([false, false])
        .show_rows(
            ui,
            height,
            // Include the same loading or retry row as the offset limit.
            rows,
            |ui, range| {
                m.prefetch_dialogs(range.clone());
                for row in range {
                    if row == n {
                        if page == DialogPage::Loading {
                            ui.spinner();
                        } else {
                            let label = if page == DialogPage::Retry {
                                "Повторить загрузку"
                            } else {
                                "Ещё диалоги"
                            };
                            let button =
                                ui.add_enabled_ui(m.online(), |ui| p.action(ui, label, false));
                            if button.inner.on_disabled_hover_text(OFFLINE).clicked() {
                                if custom {
                                    m.request_folder_page();
                                } else {
                                    m.request_dialogs();
                                }
                            }
                        }
                        continue;
                    }
                    let d = &m.dialogs[m.filtered[row]];
                    let pinned = m.custom_folder_pinned(d.peer);
                    let selected = Some(d.peer) == m.primary || Some(d.peer) == m.secondary;
                    let hide = p.streamer.list(d.peer, d.group.as_deref());
                    let (_, r) = ui.allocate_space(vec2(ui.available_width(), height));
                    let response =
                        ui.interact(r, chat_keys::row_id(m.scope, d.peer), Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            selected,
                            if hide.name {
                                "Скрытый чат"
                            } else {
                                &d.title
                            },
                        )
                    });
                    // egui resolves pointer clicks using the preceding frame's
                    // rectangles. A promotion/filter/archive update may move this
                    // peer before the current release is rendered. Keep keyboard
                    // and accessibility activation separate from pointer hit tests.
                    let pointer = response.clicked_by(egui::PointerButton::Primary);
                    if response.clicked()
                        && (!pointer
                            || pointer_released_here(&response, egui::PointerButton::Primary))
                    {
                        picked = Some((d.peer, pointer));
                    }
                    let popup = egui::Popup::default_response_id(&response);
                    if response.secondary_clicked() && !secondary_released_here(&response) {
                        // Do not open or retain a menu for the old row rectangle.
                        egui::Popup::close_id(ui.ctx(), popup);
                    } else if response.secondary_clicked()
                        || menu.is_none() && egui::Popup::is_id_open(ui.ctx(), popup)
                    {
                        menu = Some((d.peer, egui::Popup::context_menu(&response)));
                    }
                    if selected || response.hovered() || response.has_focus() {
                        ui.painter().rect_filled(
                            r,
                            if s.theme.rounded_selection {
                                p.round
                            } else {
                                0
                            },
                            if selected { p.selected } else { p.panel },
                        );
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            r,
                            if s.theme.rounded_selection {
                                p.round
                            } else {
                                0
                            },
                            Stroke::new(2., p.primary),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let radius = height * 0.36;
                    let center = pos2(r.left() + radius + 9., r.center().y);
                    let x = if s.theme.hide_avatars {
                        r.left() + 11.
                    } else {
                        let who = (d.peer, &*d.title);
                        Album::new(&m.faces, &mut m.loads, &mut m.previews, p).avatar(
                            ui,
                            (center, radius),
                            who,
                            hide,
                        );
                        center.x + radius + 11.
                    };
                    let mut painter = ui.painter_at(Rect::from_min_max(
                        pos2(x, r.top()),
                        pos2(r.right() - 10., r.bottom()),
                    ));
                    if hide.all() {
                        // No pin, mute or unread marks either, as in MawGram.
                        streamer::line(&painter, pos2(x, center.y - 10.), 0.4, p.muted);
                        streamer::line(&painter, pos2(x, center.y + 12.), 0.66, p.muted);
                        continue;
                    }
                    let mut preview_clip = painter.clip_rect();
                    // The durable map can still hold the submitted revision.
                    // Only the next composition belongs in the draft preview.
                    let preparing = m.awaiting_submission(d.peer);
                    let draft = m.saved_composer(d.peer).filter(|text| !text.is_empty());
                    let message = !preparing && !m.guard.transient(d.peer) && draft.is_none();
                    // Without a line the message itself is not known.
                    let end = pos2(r.right() - 10., center.y - 10.);
                    let end = if d.preview.is_empty() {
                        end.x
                    } else {
                        let end = times.paint(&painter, end, &d.head, &p);
                        match ticks::last(m, d).filter(|_| message) {
                            Some(read) => {
                                ticks::paint(&painter, pos2(end, center.y - 10.), read, p.muted);
                                end - ticks::ROOM
                            }
                            None => end,
                        }
                    };
                    let mut upper = preview_clip;
                    upper.max.x = end;
                    painter.shrink_clip_rect(upper);
                    if ui.is_rect_visible(r)
                        && let Some(until) = mutes
                            .now()
                            .and_then(|now| m.dialog_muted_until(d.peer, now))
                    {
                        mutes.paint(ui, &response, end, p.muted, until, &mut painter);
                    }
                    let mention = m
                        .folders
                        .current_mention(d, !m.sync_delayed && m.waits(d.peer).is_none());
                    let right = unread_mark::mention::paint(
                        ui,
                        &response,
                        &p,
                        preview_clip.min.x,
                        unread_mark::mention::Badges {
                            unread: crate::model::unread_label(d, s.theme.disable_number_rounding),
                            pinned,
                            mention,
                            archived: d.archived,
                        },
                    );
                    preview_clip.max.x = preview_clip.max.x.min(right);
                    if hide.name {
                        streamer::line(&painter, pos2(x, center.y - 10.), 0.6, p.muted);
                    } else {
                        painter.text(
                            pos2(x, center.y - 10.),
                            Align2::LEFT_CENTER,
                            text_prefix(&d.title, 80),
                            FontId::proportional(16.),
                            p.chat_name,
                        );
                    }
                    painter.set_clip_rect(preview_clip);
                    if hide.text || d.head.people && p.streamer.names() {
                        streamer::line(&painter, pos2(x, center.y + 12.), 0.66, p.muted);
                        continue;
                    }
                    let preview = if preparing {
                        Cow::Borrowed("Подготовка…")
                    } else if m.guard.transient(d.peer) {
                        Cow::Borrowed("Черновик только в памяти")
                    } else {
                        preview_line(draft.unwrap_or(&d.preview), draft.is_some())
                    };
                    let mut line = pos2(x, center.y + 12.);
                    if message && !d.preview.is_empty() && !p.streamer.names() {
                        line = when::paint_name(&painter, line, &d.head, &p);
                    }
                    painter.text(
                        line,
                        Align2::LEFT_CENTER,
                        preview,
                        FontId::proportional(14.),
                        if draft.is_some() {
                            p.list_accent
                        } else {
                            p.muted
                        },
                    );
                }
            },
        );
    let menu = menu.or_else(|| {
        // Its chat has moved out of the view. The menu stays where it is.
        let peer = m.row_menu.filter(|peer| m.dialog(*peer).is_some())?;
        let popup = chat_keys::row_id(m.scope, peer).with("popup");
        let menu = egui::Popup::new(
            popup,
            ui.ctx().clone(),
            egui::PopupAnchor::PointerFixed,
            ui.layer_id(),
        );
        let menu = menu
            .kind(egui::PopupKind::Menu)
            .layout(egui::Layout::top_down_justified(egui::Align::Min))
            .style(egui::containers::menu::menu_style)
            .open_memory(None);
        Some((peer, menu))
    });
    m.row_menu = None;
    if let Some((peer, popup)) = menu {
        let now = mutes.now();
        let shown = popup.show(|ui| row_menu(ui, m, peer, now, &p));
        if let Some(shown) = shown {
            m.row_menu = Some(peer);
            (mute, choice) = (shown.inner.mute, shown.inner.choice);
            picked = shown.inner.alongside.or(picked);
        }
    }
    mutes.schedule(ui.ctx());
    // Capture the next frame's position, including input processed after painting.
    m.capture_dialog_anchor(scroll.state.clamped_offset().y, stride);
    if let Some((peer, change)) = mute {
        m.change_mute(peer, change);
    }
    if let Some((peer, choice)) = choice {
        chat_menu::apply(m, peer, choice);
    }
    if let Some((peer, pointer)) = picked {
        if pointer {
            chat_keys::open_by_pointer(ui.ctx(), m, peer);
        } else {
            chat_keys::open_passive(m, peer);
        }
    }
}

#[test]
fn transient_composition_stays_out_of_the_dialog_list() {
    use oblique_telegram::{AccountId, Scope};

    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 1,
    });
    crate::model::fixture::load(&mut m, 2, 4);
    let ctx = egui::Context::default();
    let settings = Settings::default();
    let peer = PeerId(1);
    m.drafts.insert(peer.0, "saved draft".into());
    m.update_composer(&ctx, peer, "pin=0000".into());
    assert!(m.guard.transient(peer));
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 600.))),
            ..Default::default()
        },
        |ui| list(ui, &mut m, &settings, settings.theme.palette(false), None),
    );
    let mut warning = false;
    for shape in &output.shapes {
        if let egui::Shape::Text(t) = &shape.shape {
            let line = t.galley.text();
            assert!(!line.contains("saved draft") && !line.contains("pin=0000"));
            warning |= line == "Черновик только в памяти";
        }
    }
    output.drop_without_applying_deltas();
    assert!(warning);
}

#[test]
fn scrolling_to_the_list_tail_queues_one_page_and_waits_for_retry_on_error() {
    use oblique_telegram::{AccountId, Scope};

    let ctx = egui::Context::default();
    let settings = Settings::default();
    let mut model = Model::new(Scope {
        account: AccountId(1),
        generation: 2,
    });
    crate::model::fixture::load(&mut model, 50, 1);
    model.pages[0] = DialogPage::More;
    let draw = |model: &mut Model, scroll: bool| {
        let mut events = vec![egui::Event::PointerMoved(pos2(120., 250.))];
        if scroll {
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -500.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            });
        }
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 600.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            list(ui, model, &settings, settings.theme.palette(false), None)
        })
        .drop_without_applying_deltas();
    };
    draw(&mut model, false);
    assert!(model.commands.is_empty());
    for _ in 0..24 {
        draw(&mut model, true);
    }
    assert!(matches!(
        model.commands.as_slice(),
        [Command::Dialogs { archived: false }]
    ));
    model.commands.clear();
    model.ingest(
        model.scope,
        oblique_telegram::Event::DialogsFailed {
            archived: false,
            error: oblique_telegram::Failure::Denied,
        },
    );
    for _ in 0..4 {
        draw(&mut model, false);
    }
    assert!(model.commands.is_empty());
    assert_eq!(model.page(), DialogPage::Retry);
}

fn message_clock(
    seconds: i32,
    edited: bool,
    show_seconds: bool,
    zone: &jiff::tz::TimeZone,
) -> String {
    let Some(date) = jiff::Timestamp::from_second(i64::from(seconds))
        .ok()
        .filter(|_| seconds > 0)
    else {
        return "отправлено".into();
    };
    let local = zone.to_datetime(date);
    let prefix = if edited { indicators::EDITED } else { "" };
    if show_seconds {
        format!(
            "{prefix}{:02}:{:02}:{:02}",
            local.hour(),
            local.minute(),
            local.second()
        )
    } else {
        format!("{prefix}{:02}:{:02}", local.hour(), local.minute())
    }
}

#[test]
fn local_message_clock_tracks_offset_edit_marker_and_seconds() {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(3));
    assert_eq!(message_clock(61, false, true, &zone), "03:01:01");
    assert_eq!(
        message_clock(61, true, false, &jiff::tz::TimeZone::UTC),
        "изм. 00:01"
    );
    assert_eq!(message_clock(0, false, false, &zone), "отправлено");
}

pub(crate) fn may_copy(m: &Model, peer: PeerId) -> bool {
    // Copying in a group can have been forbidden while there was no connection.
    !(peer.0 < 0 && m.untold.contains(&peer)) && could_copy(m, peer)
}

/// By the last word about the chat. It is enough for a look at what the chat
/// shows anyway.
pub(crate) fn could_copy(m: &Model, peer: PeerId) -> bool {
    m.shows_chats()
        && (m.primary == Some(peer) || m.secondary == Some(peer))
        && m.dialog(peer)
            .is_some_and(|d| d.peer == peer && markers::may_copy(peer, d.group.as_deref()))
        && !m.closed_sharing.contains(&peer)
}

/// Search navigation is local and passive. The row is highlighted for a moment.
fn show_row(
    ctx: &egui::Context,
    t: &mut crate::model::Timeline,
    scope: Scope,
    peer: PeerId,
    id: MessageId,
) {
    t.passive = true;
    t.leave_context();
    t.begin_at(id);
    let end = ctx.input(|i| i.time) + 2.0;
    ctx.data_mut(|d| d.insert_temp(found_row(scope, peer), (id.0, end)));
    ctx.request_repaint();
}

fn header_click() -> egui::Id {
    egui::Id::unique("history-header-click")
}

/// Where a series of quick clicks has begun.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Series {
    Header,
    /// Each of them is a step of its own there.
    Corner,
}

fn moved_by_click(ui: &Ui, series: Series) {
    let now = ui.input(|i| i.time);
    ui.data_mut(|d| d.insert_temp(header_click(), (now, series)));
}

/// A click on a header can move the history. The second click of the same
/// gesture would then hit whatever is under the pointer now.
fn header_echo(ui: &Ui) -> Option<Series> {
    let now = ui.input(|i| i.time);
    let last = ui.data(|d| d.get_temp::<(f64, Series)>(header_click()));
    let delay = ui.options(|o| o.input_options.max_double_click_delay);
    let (_, series) = last.filter(|(at, _)| now - at < delay)?;
    // An impatient person clicks more than twice.
    if ui.input(|i| i.pointer.primary_clicked()) {
        moved_by_click(ui, series);
    }
    Some(series)
}

fn found_row(scope: Scope, peer: PeerId) -> egui::Id {
    egui::Id::unique(("found-row", scope, peer))
}

/// The title of a direct chat, which is the name of the other person.
fn person(m: &Model, peer: PeerId) -> String {
    let dialog = m.dialog(peer).filter(|_| peer.0 > 0);
    dialog.map(|d| d.title.clone()).unwrap_or_default()
}

/// The answered message in one line.
fn reply_line(m: &Model, peer: PeerId, id: MessageId, p: &Palette) -> Option<String> {
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    let title = person(m, peer);
    let view = above::View {
        title: &title,
        hide_text: p.streamer.elsewhere(peer, group).text,
        palette: p,
    };
    let original = m.timelines.get(&peer)?.original(id);
    Some(view.original(original).whole())
}

/// A person has chosen the header of an answer.
fn show_answered(
    ctx: &egui::Context,
    m: &mut Model,
    peer: PeerId,
    (answer, id): (MessageId, MessageId),
    room: corner::Room,
) {
    let Some(t) = m.timelines.get_mut(&peer) else {
        return;
    };
    if t.has(id) {
        t.leave_answer(answer, id, room);
        show_row(ctx, t, m.scope, peer, id);
    } else if matches!(t.original(id), Original::Gone(_)) {
        m.say(crate::model::answered::GONE);
    } else {
        m.find(peer, crate::model::Find::Answered(id));
        ctx.request_repaint();
    }
}

#[cfg(test)]
fn history(ui: &mut Ui, m: &mut Model, peer: PeerId, p: Palette, theme: crate::theme::Theme) {
    history_with_forward(ui, m, peer, p, theme, true, false);
}

fn history_with_forward(
    ui: &mut Ui,
    m: &mut Model,
    peer: PeerId,
    p: Palette,
    theme: crate::theme::Theme,
    forward_allowed: bool,
    callback_allowed: bool,
) {
    if moderation::background_blocked(m)
        || m.reaction_picker.blocking()
        || m.forward_selection.blocking()
    {
        return;
    }
    if m.group_unavailable(peer) {
        ui.centered_and_justified(|ui| {
            ui.colored_label(p.danger, "Доступ к сообщениям ограничен");
        });
        return;
    }
    let dialog = m.dialog(peer);
    let can_copy = may_copy(m, peer);
    let select_allowed = forward_allowed
        && !p.streamer.on()
        && !privacy_lost(ui.ctx())
        && m.forward_selection.can_begin(m, peer);
    let waits = m.waits(peer);
    let direct = can_copy && peer.0 > 0 && dialog.is_some_and(|d| d.group.is_none());
    let hide = p
        .streamer
        .elsewhere(peer, dialog.and_then(|d| d.group.as_deref()));
    // Inline keyboard inspection is local presentation, never an action.
    let inline_inspect = inline_copy_modal_free(m);
    let inline_secondary = m.primary != Some(peer) && m.secondary == Some(peer);
    let inline_allowed = waits.is_none()
        && (m.primary == Some(peer) || m.secondary == Some(peer))
        && !p.streamer.on()
        && !hide.name
        && !hide.text
        && can_copy
        && dialog.is_some_and(|d| inline_buttons::allowed_chat(peer, d.group.as_deref()));
    let callback_owner = (callback_allowed
        && inline_allowed
        && inline_inspect
        && dialog.is_some_and(|d| d.group.is_none())
        && m.folders
            .facts(peer)
            .is_some_and(|f| f.kind == oblique_telegram::folder_projection::Kind::Bot))
    .then(|| m.owner_peer())
    .flatten();
    let callback_busy = m.bot_callback.busy();
    // A public link names the chat.
    let link = (!hide.name && !hide.text)
        .then(|| message_link::label(dialog.and_then(|d| d.group.as_deref())));
    let rights = deletion::Rights::of(m, peer);
    let deleting = m.deletion.is_some();
    let unread = dialog.filter(|d| d.unread > 0);
    let read = unread.map(|d| d.read_inbox_max_id);
    let count = unread.and_then(|d| crate::model::unread_label(d, theme.disable_number_rounding));
    let title = person(m, peer);
    let retry = m.read_failed(peer) && ui.small_button("Повторить отметку о прочтении").clicked();
    if m.timelines
        .get_mut(&peer)
        .is_some_and(|t| older::row(ui, t, p, waits))
    {
        m.request_history(peer);
    }
    let reached = m.reached(peer);
    let quote_pane = if m.primary == Some(peer) {
        text_selection::Pane::Primary
    } else {
        text_selection::Pane::Secondary
    };
    let reaction_authority = (!p.streamer.on() && !privacy_lost(ui.ctx()))
        .then(|| reaction_picker::Authority::current(m, peer))
        .flatten();
    let quote_authority = text_selection::PaneAuthority::current(
        m,
        quote_pane,
        m.owner_peer(),
        ui.ctx().cumulative_pass_nr(),
    );
    let Some(t) = m.timelines.get_mut(&peer) else {
        return;
    };
    let now = ui.input(|i| i.time);
    let series = header_echo(ui);
    let echo = series.is_some();
    let mut jump = None;
    if chat_keys::search_open(ui.ctx(), m.scope, peer) || t.search.answered() {
        t.passive = !t.returns.arriving;
        match find::panel(ui, t, m.scope, peer, p, can_copy, hide.text) {
            Some(find::Pick::Jump(id)) => jump = Some(id),
            Some(find::Pick::Request(action)) => {
                m.find(peer, action);
                return;
            }
            None => (),
        }
    }
    // Merely opening an authorized session, restoring its layout, or
    // focusing the window is not an interaction with either conversation.
    // Context-menu opening and menu clicks are inspection, not reading.
    // An ordinary primary history click or wheel gesture still activates it.
    let menu = egui::Popup::is_any_open(ui.ctx());
    let mut activate_history = t.passive
        && jump.is_none()
        && !menu
        && ui.rect_contains_pointer(ui.available_rect_before_wrap())
        && ui.input(|i| {
            active_window(i)
                && (i.pointer.button_pressed(egui::PointerButton::Primary)
                    || i.events
                        .iter()
                        .any(|e| matches!(e, egui::Event::MouseWheel { .. })))
        });
    if activate_history || jump.is_some() {
        // Cancel before applying a ready scroll offset. Reaction hit testing
        // below still decides whether the chat may become active for reads.
        t.cancel_saved_anchor();
    }
    // Never insert sparse server results into the continuous history or
    // acknowledge unseen messages.
    if let Some(id) = jump {
        t.reset_search();
        chat_keys::show_search(ui.ctx(), m.scope, peer, false);
        show_row(ui.ctx(), t, m.scope, peer, id);
    }
    let highlighted = ui
        .data(|d| d.get_temp::<(i32, f64)>(found_row(m.scope, peer)))
        .filter(|(_, end)| *end > now)
        .map(|(id, end)| {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64((end - now).min(2.0)));
            id
        });
    if t.rows.is_empty() && !t.loading {
        let empty = match waits {
            _ if t.end => "Здесь пока нет сообщений",
            Some(Waits::Connection) => "Сообщения загрузятся, когда вернётся соединение.",
            Some(_) if t.older.failed => "Telegram пока не показывает этот чат.",
            Some(_) => "",
            _ => "В загруженной части истории нет сообщений",
        };
        if !empty.is_empty() {
            ui.label(RichText::new(empty).color(p.muted));
        }
    }
    let mut last = None;
    let mut reply = None;
    let mut quote_staged = false;
    let mut reaction_target = None;
    let mut selection_owned = m.text_selection.gesture();
    let mut clicked = None;
    let mut press = None;
    let mut open_poll = None;
    let mut save = None;
    let mut forward_id = None;
    let mut multi_hit = None;
    let mut callback_hit = None;
    let mut link_id = None;
    let mut delete_id = None;
    let mut link_press = None;
    let links_seen = m.links.seen(ui.ctx());
    let mut uncover = None;
    let mut snapshot = None;
    let mut answered = None;
    let mut wanted = Vec::new();
    let chosen = |response: &egui::Response| {
        response.clicked() && !(echo && response.interact_pointer_pos().is_some())
    };
    let width = ui.available_width();
    // MawGram 005e8da8, ui/chat/chat.style msgMaxWidth. The history
    // renders text, without the wide-post and media layout exceptions.
    let bubble_width = (width * 0.81).clamp(150., 430.);
    let room = ui.available_height();
    let wider = t.heights.prepare(bubble_width, t.rows.len());
    let resized = t.resized(room, wider);
    t.restore |= wider;
    // A new page must not carry the view over what was missed.
    let old_end = t.at_old_end();
    let follows = resized || t.restore && t.at_bottom && !old_end;
    if follows && !t.restoring_saved && !t.seeking_anchor() {
        // Whatever has changed, the end stays the end, and a message which has
        // come in the same moment is seen.
        t.anchor = None;
    }
    #[cfg(feature = "lab")]
    let zone = if m.offline_fixture {
        jiff::tz::TimeZone::UTC
    } else {
        jiff::tz::TimeZone::system()
    };
    #[cfg(not(feature = "lab"))]
    let zone = jiff::tz::TimeZone::system();
    let moment = std::time::Instant::now();
    let missed = t.missed(moment);
    if let Some(wait) = t.hole_waits(moment) {
        ui.ctx().request_repaint_after(wait);
    }
    let first_unread = read.and_then(|read| markers::first_unread(&t.rows, read, t.end));
    let rows = row::Rows {
        peer,
        reactions: direct,
        inline_allowed,
        hide_text: hide.text,
        title: &title,
        width,
        bubble_width,
        reached,
        markers: markers::Markers {
            complete: t.end,
            unread: first_unread,
            missed,
            zone: &zone,
            palette: p,
        },
        palette: p,
        links: &m.links,
    };
    let mut area = ScrollArea::vertical()
        .id_salt(("history", m.scope, peer, t.history_epoch))
        .stick_to_bottom(!old_end)
        .auto_shrink([false, false]);
    // A row which is loaded keeps its place even if the next page is already
    // under way. One which is not may still come with it.
    let restoring = t.restore || t.restoring_saved || t.seeking_anchor();
    let shift = if t.seeking_anchor() || t.rows.is_empty() {
        None
    } else if t.anchor.is_none() {
        // The first look at a chat begins at its end, and not only after the
        // rows there have grown to their size in one frame after another.
        // Rows which have changed before that leave no place to go back to.
        t.restore = false;
        rows.measure_above(ui, t, t.rows.len() - 1, room);
        Some((t.heights.top(t.rows.len()) - room).max(0.))
    } else if let Some((message, mut offset)) = t.anchor
        && let Some(index) = t.anchor_index()
    {
        if t.restore
            && let Some(text) = t.drawn_text(message)
        {
            // The view can begin with the row above then.
            offset += rows.text_top(ui, t, index) - text;
        }
        let before = t.heights.top(index);
        // A held scroll bar means a share of the whole height. Each row which
        // grows above would move the text against the hand.
        let settled = Some(((message, offset), rows.look(ui)));
        if t.restore || t.settled != settled && !t.older.bar() {
            rows.measure_above(ui, t, index, room);
            t.settled = settled;
        }
        if t.restore {
            rows.measure_above(ui, t, t.rows.len() - 1, room);
        }
        // What follows can be too little to fill the view.
        let most = (t.heights.top(t.rows.len()) - room).max(0.);
        let top = t.heights.top(index);
        // The row may have become shorter than it was, and large histories
        // can round the final point up to the next row.
        let end = t.heights.top(index + 1);
        let last = (top + offset.min(end - top - 1.)).min(end.next_down());
        let restore = std::mem::take(&mut t.restore);
        if restore {
            area = area.stick_to_bottom(false);
        }
        if restore {
            Some(last.min(most))
        } else if top + offset >= end {
            Some(last)
        } else {
            (top != before).then_some(top + offset)
        }
    } else {
        // The row has gone. Without this the view would keep no other one.
        t.restore &= t.loading;
        None
    };
    // A pin header can change height after its response. Keep a settled
    // history row under the same screen coordinate, but never override a
    // user scroll or a saved-anchor restoration in either of these frames.
    let edge = ui.available_rect_before_wrap().min.y;
    let place = egui::Id::unique(("history-edge", m.scope, peer, t.history_epoch));
    let old = ui.data_mut(|d| {
        let old = d.get_temp::<(f32, bool)>(place);
        d.insert_temp(place, (edge, restoring));
        old
    });
    let shift = if let Some((old, false)) = old
        && !restoring
        && (edge - old).abs() > 0.5
        && !t.at_bottom
        && !t.passive
        && !t.seeking_anchor()
        && !t.restoring_saved
        && !activate_history
        && !t.older.bar()
        && !ui.input(|i| {
            i.pointer.any_down()
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::MouseWheel { .. }))
        })
        && let Some((_, offset)) = t.anchor
        && let Some(index) = t.anchor_index()
    {
        area = area.stick_to_bottom(false);
        Some((shift.unwrap_or(t.heights.top(index) + offset) + edge - old).max(0.))
    } else {
        shift
    };
    if let Some(offset) = shift {
        // The area still remembers the shorter history. It would take the
        // new offset for a pull past the end and let the text spring back.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        area = area.vertical_scroll_offset(offset);
    }
    let wheel = older::wheel_up(ui, ui.available_rect_before_wrap());
    let scroll = area.show_viewport(ui, |ui, viewport| {
        let n = t.rows.len();
        let base = ui.max_rect().min;
        let visible = viewport.translate(base.to_vec2()).intersect(ui.clip_rect());
        let start = t.heights.row(viewport.min.y);
        // Each boundary serves two adjacent corners and the date/unread
        // heading. Classify it once, even when an adjacent row is offscreen.
        let mut edge = rows.markers.before(
            t.rows.get(start),
            start.checked_sub(1).and_then(|i| t.rows.get(i)),
        );
        let mut beside = portraits::Portraits::default();
        for index in start..n {
            let top = t.heights.top(index);
            if top > viewport.max.y + heights::BODY + heights::BOTTOM {
                break;
            }
            let message = &t.rows[index];
            let own = portraits::own(message);
            let colors = if own { p.outgoing } else { p.incoming };
            let upper = edge;
            edge = rows.markers.before(t.rows.get(index + 1), Some(message));
            let joined = upper.joined;
            let row::Row {
                service,
                veiled,
                heading,
                name,
                above,
                text,
                open,
                text_top,
                picture,
                stamp,
                ticks,
                size,
                inset,
                reactions,
                inline,
                height,
            } = rows.lay(ui, t, index, upper);
            if let Some(heading) = heading {
                rows.markers.paint(ui, base + vec2(0., top), width, heading);
            }
            let changed = t.heights.measure(index, height);
            if changed {
                ui.ctx().request_repaint();
            }
            // Removing an unread heading can shrink a live anchor below its
            // offset. Retry only on a real measurement change. At large coordinates
            // a rounded difference of row tops can differ by a whole point.
            if changed
                && index == start
                && !t.restore
                && !t.at_bottom
                && viewport.min.y - top >= height
            {
                t.anchor = Some((message.id, height - 1.));
                t.restore = true;
            }
            let x = if service {
                base.x + (width - size.x) * 0.5
            } else if own {
                base.x + width - size.x - portraits::RIGHT
            } else {
                base.x + portraits::left(message)
            };
            let bubble = Rect::from_min_size(pos2(x, base.y + top + inset), size);
            let places = (bubble, visible, base.y + top + height);
            let mut album = Album::new(&m.faces, &mut m.loads, &mut m.previews, p);
            beside.row(ui, message, places, edge.joined, &mut album);
            // A strip can remain visible after the text scrolls away. It
            // never extends the message hit target or its read boundary.
            if let Some(strip) = &reactions {
                let origin = if own {
                    bubble.right_bottom()
                } else {
                    bubble.left_bottom()
                };
                strip.paint(ui, origin, visible, p);
                if activate_history && strip.pressed(ui, origin, visible) {
                    activate_history = false;
                }
            }
            if let Some(strip) = &inline {
                let origin = bubble.left_bottom() + vec2(0., reactions.as_ref().map_or(0., |r| r.height));
                let keyboard = inline_buttons::current_keyboard(message, peer,
                    inline_allowed && !veiled && t.waits_for(waits, message.id).is_none());
                let inspect = !privacy_lost(ui.ctx()) && inline_inspect;
                let key=callback_owner.filter(|_|inspect && !message.outgoing && message.extra.mark>0 && t.confirmed(message.id)).map(|owner|oblique_telegram::bot_callback::Key{scope:m.scope,owner:owner.0,peer,message:message.id,secondary:inline_secondary,mark:message.extra.mark});
                if let Some(action)=strip.paint_with_callback(ui, keyboard, inline_buttons::Placement {
                    origin,
                    visible,
                    id: ui.scope_id().with(("inline-button", m.scope, peer, t.history_epoch, message.id)),
                    identity: inline_buttons::Identity {scope:m.scope,peer,secondary:inline_secondary,epoch:t.history_epoch,message:message.id},
                }, p, inspect, key.map(|key|inline_buttons::CallbackGate{key,admit:!callback_busy && callback_hit.is_none()})) {
                    callback_hit=Some(action);selection_owned=true;activate_history=false;
                }
                if activate_history && keyboard.is_some() && strip.pressed(ui, origin, visible) {
                    activate_history = false;
                }
            }
            // Overscan participates in measurement only. The paint clip can
            // extend past the actual viewport, especially on a first frame.
            if !bubble.intersect(visible).is_positive() {
                continue;
            }
            // A correcting pass can briefly expose a later message. Only
            // acknowledge rows once the requested position has settled.
            if message.counts() && !t.restore {
                last = Some(message.id);
            }
            wanted.extend(message.extra.answers());
            let place = picture.map(|rect| rect.translate(bubble.min.to_vec2()));
            let (mut sharp, mut state) = (None, photo::State::default());
            if let (Some(rect), Some(picture)) = (place, photo::of(message)) {
                if veiled {
                    m.loads.hide(picture);
                } else if rect.intersect(visible).is_positive() {
                    // Not while only its long caption is on the screen.
                    let row = (peer, message.id);
                    m.loads.waits = t.waits_for(waits, message.id);
                    (sharp, state) = m.loads.draw(ui.ctx(), row, picture, rect.size());
                }
            }
            let words = !service && (picture.is_none() || !message.text.is_empty());
            let origin = bubble.min + vec2(13., text_top);
            let row_id = ui.scope_id().with(("message", m.scope, peer, message.id));
            let quote_witness = quote_authority.as_ref().and_then(|authority| authority.witness(
                t, message.id,
                text_selection::Painted {
                    galley: &text.galley,
                    gate: text_selection::FrameGate {
                        focused: !privacy_lost(ui.ctx()),
                        visible: words && !veiled,
                        unobscured: !menu || egui::Popup::is_id_open(ui.ctx(), row_id.with("popup")),
                        streamer: p.streamer.on(),
                    },
                    geometry: text_selection::Geometry { origin, clip: visible },
                    pass: ui.ctx().cumulative_pass_nr(),
                },
            ));
            let response = ui.interact(
                bubble,
                row_id,
                if quote_witness.is_some() { Sense::click_and_drag() } else { Sense::click() },
            );
            // The picture itself is only there if it is on the screen and
            // neither a spoiler nor the streamer mode covers it.
            let photo_ready =
                sharp.is_some() && can_copy && crate::photo_viewer_integration::may_open(message);
            let keyboard_caption = (message.extra.marks.has_spoiler() && !open)
                || (links_seen && links::has_links(message));
            // Preserve Enter on a caption's own interactive text. Shift+Enter
            // deliberately selects the separate photo action from that row.
            let photo_key = photo_ready
                && !m.text_selection.gesture()
                && !menu
                && response.has_focus()
                && ui.input(|i| i.events.iter().any(|e| matches!(e,
                    egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. }
                    if *modifiers == egui::Modifiers::SHIFT)))
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter));
            response.widget_info(|| {
                // Every row names its author here, not only the first one.
                let author = message.byline.author.as_ref();
                let text = if veiled {
                    "Скрытое сообщение".to_owned()
                } else {
                    content::label(message, open)
                };
                let origin = above::View {
                    title: &title,
                    hide_text: hide.text,
                    palette: &p,
                };
                let text = match origin.origin(message) {
                    Some((name, before)) => format!("{before}{name}\n{text}"),
                    None => text,
                };
                let text = match ticks {
                    Some(true) => format!("{text}. Прочитано"),
                    Some(false) => format!("{text}. Отправлено"),
                    None => text,
                };
                let text = match (state.word, state.hint) {
                    (Some(word), Some(hint)) => format!("{text}. {word}. {hint}"),
                    (Some(word), None) => format!("{text}. {word}"),
                    (None, Some(hint)) => format!("{text}. {hint}"),
                    (None, None) => text,
                };
                let label = match author.filter(|a| !a.name.trim().is_empty()) {
                    Some(_) if p.streamer.authors() => text,
                    Some(author) => format!("{}: {text}", author.name),
                    None => text,
                };
                let label = if photo_ready && keyboard_caption {
                    format!("Открыть фотографию. Shift+Enter для фото, Enter для подписи. {label}")
                } else if photo_ready {
                    format!("Открыть фотографию. {label}")
                } else {
                    label
                };
                egui::WidgetInfo::labeled(
                    if state.action.is_some()
                        || photo_ready
                        || message.document.is_some()
                        || message.text_kind == oblique_telegram::TextKind::Poll
                    {
                        egui::Role::Button
                    } else {
                        egui::Role::Label
                    },
                    true,
                    label,
                )
            });
            let below_name = bubble.top() + 9. + name.as_ref().map_or(0., |name| name.size().y);
            let header = above
                .as_ref()
                .and_then(|above| above.link(bubble, below_name));
            let header = header.map(|link| {
                let id = ui.scope_id().with(("answered", m.scope, peer, message.id));
                // Nothing can be opened from here, so the keyboard passes it by.
                let (sense, role) = match link.to {
                    Some(_) => (Sense::click(), egui::Role::Button),
                    None => (Sense::CLICK, egui::Role::Label),
                };
                let header = ui.interact(link.rect, id, sense);
                header.widget_info(|| egui::WidgetInfo::labeled(role, true, link.label));
                if chosen(&header) && !menu && !m.text_selection.gesture() {
                    moved_by_click(ui, Series::Header);
                    answered = link.to.map(|to| (message.id, to));
                }
                match link.to {
                    Some(_) => header.on_hover_cursor(egui::CursorIcon::PointingHand),
                    None => header.on_hover_text("Открыть это сообщение отсюда нельзя."),
                }
            });
            let hovered = response.hovered() || header.as_ref().is_some_and(|h| h.hovered());
            let spot_at = |at: Option<egui::Pos2>| {
                let at = at.filter(|_| words && !veiled)?;
                text.spot(at - origin)
            };
            let spot = spot_at(response.hover_pos());
            let was_gesture = m.text_selection.gesture();
            let pressed_spot = spot_at(ui.input(|i| i.pointer.press_origin()));
            let quote_input = quote_witness.as_ref().map(|witness| m.text_selection.row(witness, &response, pressed_spot.is_some()));
            let quote_owns = quote_input.as_ref().is_some_and(|input| input.owns) || m.text_selection.gesture();
            if quote_owns {
                selection_owned = true;
                activate_history = false;
            } else if was_gesture && response.clicked_by(egui::PointerButton::Primary) {
                selection_owned = false;
                activate_history |= t.passive;
            }
            let chosen = |response: &egui::Response| !quote_owns && chosen(response);
            if quote_witness.as_ref().is_some_and(|w| response.hover_pos().is_some_and(|pos| w.cursor_at(pos).is_some()))
                && spot.is_none() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
            let over = place.filter(|_| photo_ready).zip(response.hover_pos());
            if spot.is_some() || over.is_some_and(|(rect, at)| rect.contains(at)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            // What is pressed belongs to the link and not to its message.
            let pressed_spot = if chosen(&response) {
                spot_at(response.interact_pointer_pos())
            } else {
                None
            };
            let taken = pressed_spot.is_some();
            // Such a click only closes the menu.
            let pressed_spot = pressed_spot.filter(|_| !menu);
            match pressed_spot {
                Some(rich_text::Spot::Link(index)) if links_seen => {
                    link_press = Some((message.id, Some(index)));
                }
                Some(rich_text::Spot::Link(_)) => (),
                Some(rich_text::Spot::Spoiler) => uncover = Some(message.id),
                // From the keyboard there is no point in the text.
                None if chosen(&response)
                    && !taken
                    && !veiled
                    && response.interact_pointer_pos().is_none()
                    && state.action.is_none()
                    && !photo_key
                    && message.document.is_none() =>
                {
                    // A key which is held goes on pressing.
                    let held = ui.input(|i| {
                        let held = |e: &egui::Event| matches!(e, egui::Event::Key { repeat, .. } if *repeat);
                        i.events.iter().any(held)
                    });
                    let spoiler = message.extra.marks.has_spoiler() && !open;
                    if spoiler && !held {
                        uncover = Some(message.id);
                    } else if links_seen && !held && links::has_links(message) {
                        link_press = Some((message.id, None));
                    }
                }
                None => (),
            }
            let behind = match spot {
                Some(rich_text::Spot::Link(index)) => links::Link::number(message, index)
                    .filter(|link| link.unclear)
                    .map(|link| crate::model::short_line(&link.address, 200)),
                Some(rich_text::Spot::Spoiler) => Some("Показать скрытый текст".to_owned()),
                None => None,
            };
            let response = match behind {
                Some(address) => response.on_hover_text_at_pointer(address),
                None => response,
            };
            let response = match state.hint.filter(|_| spot.is_none()) {
                Some(hint) => response.on_hover_text(hint),
                None => response,
            };
            if let Some(strip) = &reactions {
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_description(strip.description(message.edited));
                });
            } else if message.edited {
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_description("Сообщение изменено");
                });
            }
            if let Some(file) = &message.document
                && !hide.text
                && chosen(&response)
                && !taken
            {
                save = Some(file.clone());
            }
            if can_copy
                && !hide.text
                && message.text_kind == oblique_telegram::TextKind::Poll
                && chosen(&response)
            {
                open_poll = Some(message.id);
            }
            // The menu stays open while the pointer goes away from the link.
            let below = response.id.with("link");
            // A header belongs to its message, also for the menu.
            let whole = match &header {
                Some(header) => response.union(header.clone()),
                None => response.clone(),
            };
            if whole.secondary_clicked() {
                let link = match spot_at(whole.interact_pointer_pos()) {
                    Some(rich_text::Spot::Link(index)) => {
                        links::Link::number(message, index).map(|link| (index, link.address))
                    }
                    _ => None,
                };
                ui.data_mut(|data| data.insert_temp(below, link));
            }
            whole.context_menu(|ui| {
                let under = ui.data(|data| data.get_temp::<Option<(usize, String)>>(below));
                if !veiled
                    && let Some((index, chosen)) = under.flatten()
                    && let Some(address) = links::Link::number(message, index)
                    // The author can change the text below an open menu.
                    && address.address == chosen
                    && links::menu(ui, &address, can_copy && content::free(message))
                {
                    link_press = Some((message.id, Some(index)));
                }
                const VEILED: &str = "Сообщения этого чата скрыты режимом стримера.";
                let waits = t.waits_for(waits, message.id);
                let ready = waits.is_none();
                let veil = |button: egui::Response| match hide.text {
                    true => button.on_disabled_hover_text(VEILED),
                    false => Waits::over(waits, button),
                };
                if let Some(file) = &message.document
                    && veil(ui.add_enabled(
                        ready && !hide.text,
                        Button::new(if file.kind() == oblique_telegram::DocumentKind::Text {
                            "Сохранить текстовый файл…"
                        } else {
                            "Посмотреть изображение"
                        }),
                    ))
                    .clicked()
                {
                    save = Some(file.clone());
                    ui.close();
                }
                if quote_input.as_ref().is_some_and(|input| input.quote_ready)
                    && ui.button("Ответить с цитатой").clicked()
                    && let Some(witness) = &quote_witness
                    && m.text_selection.stage(witness)
                {
                    quote_staged = true;
                    selection_owned = true;
                    activate_history = false;
                    ui.close();
                }
                if ready && !hide.text && !hide.name
                    && let Some(target) = reaction_authority.and_then(|a| a.row(t, message))
                    && ui.button("Реакция…").clicked()
                {
                    reaction_target = Some(target);
                    selection_owned = true;
                    activate_history = false;
                    ui.close();
                }
                // A reply can also be chosen while there is no connection. It is
                // checked before the text goes out.
                let may_reply = ready || waits == Some(Waits::Connection);
                if Waits::over(waits, ui.add_enabled(may_reply, Button::new("Ответить")))
                    .clicked()
                {
                    reply = Some(message.id);
                    ui.close();
                }
                // Telegram has to do these, so they wait for the connection.
                let act = |ui: &mut Ui, label: &str| {
                    Waits::over(waits, ui.add_enabled(ready, Button::new(label))).clicked()
                };
                if Change::eligible(message) && act(ui, "Изменить…") {
                    let op = if can_copy {
                        Operation::Edit
                    } else {
                        Operation::Replace
                    };
                    m.change = Change::new(m.scope, message, op);
                    ui.close();
                }
                if can_copy && forward::goes(message) && act(ui, "Переслать…") {
                    forward_id = Some(message.id);
                    ui.close();
                }
                if select_allowed && ready && can_copy && forward::goes(message)
                    && message.extra.mark > 0 && !message.extra.scheduled
                    && t.confirmed(message.id)
                {
                    let select = ui.button("Выбрать сообщения");
                    if select.clicked() {
                        multi_hit = Some((select, message.id));
                        selection_owned = true;
                        activate_history = false;
                        ui.close();
                    }
                }
                if can_copy
                    && shot::candidate(message)
                    && veil(ui.add_enabled(
                        ready && !hide.text,
                        Button::new("Снимок сообщения…"),
                    ))
                    .clicked()
                {
                    snapshot = Some(message.id);
                    ui.close();
                }
                if let Some(label) = link
                    && MessageLink::private(peer, message.id).is_some()
                    && act(ui, label)
                {
                    link_id = Some(message.id);
                    ui.close();
                }
                if can_copy
                    && content::free(message)
                    && !message.text.is_empty()
                    && ui.button("Копировать").clicked()
                {
                    ui.ctx().copy_text(message.text.clone());
                    ui.close();
                }
                if rights.cover(message)
                    && ui
                        .add_enabled(ready && !deleting, Button::new("Удалить…"))
                        .on_disabled_hover_text(waits.map_or(deletion::BUSY, Waits::words))
                        .clicked()
                {
                    delete_id = Some(message.id);
                    ui.close();
                }
            });
            let pressed = response.interact_pointer_pos();
            let on_picture = place
                .zip(pressed)
                .is_none_or(|(rect, at)| rect.contains(at));
            if let Some(action) = state.action
                && chosen(&response)
                && on_picture
                && !menu
                && let Some(picture) = photo::of(message)
            {
                press = Some((picture.id(), (peer, message.id), action));
            } else if photo_ready
                && !menu
                && !taken
                && (photo_key || (chosen(&response)
                    && on_picture
                    && (response.clicked_by(egui::PointerButton::Primary)
                        && pointer_released_here(&response, egui::PointerButton::Primary)
                        || !keyboard_caption
                            && !response.clicked_by(egui::PointerButton::Primary)
                            && response.interact_pointer_pos().is_none()
                            && !ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { repeat: true, .. }))))))
                && let Some(picture) = photo::of(message)
            {
                crate::photo_viewer_integration::offer(ui.ctx(), crate::photo_viewer_integration::Intent {
                    scope: m.scope,
                    panes: [m.primary, m.secondary],
                    history_epoch: t.history_epoch,
                    peer,
                    message: message.id,
                    photo: picture.id(),
                    opener: response.id,
                });
            } else if chosen(&response)
                && response.clicked_by(egui::PointerButton::Primary)
                && !taken
                && message.text_kind != oblique_telegram::TextKind::Poll
            {
                clicked = Some((index, response));
            }
            if service {
                content::pill(
                    ui,
                    bubble,
                    text.galley,
                    veiled,
                    highlighted == Some(message.id.0),
                    &p,
                );
                continue;
            }
            let highlight = (highlighted == Some(message.id.0)).then_some(p.primary);
            let shape = bubbles::shape(message, joined, edge.joined, p.bubble_radius, theme);
            let painter = ui.painter_at(bubble);
            if let (Some(rect), Some(picture)) = (place, photo::of(message)) {
                let framed = photo::Framed {
                    picture,
                    rect,
                    bubble,
                    shape,
                    colors,
                    highlight,
                    veiled,
                    sharp,
                    word: state.word,
                };
                framed.paint(ui.painter(), &mut m.previews, &p);
                // The time covers the picture only when somebody looks for it.
                let last = index + 1 == n && own;
                if photo::ends(message) && (last || hovered) {
                    photo::paint_stamp(&painter, rect, (stamp.clone(), ticks), p.edited_icon);
                }
            } else {
                shape.paint(ui.painter(), bubble, colors, highlight);
            }
            if let Some(name) = name {
                painter.galley(bubble.min + vec2(13., 9.), name, colors.text);
            }
            if let Some(above) = above {
                let focused = header.is_some_and(|header| header.has_focus());
                above.paint(&painter, bubble, below_name, colors, focused);
            }
            if words && veiled {
                streamer::lines(&painter, origin, &text.galley, colors.text);
            } else if words {
                if let Some(input) = &quote_input {
                    for rect in &input.highlight {
                        painter.rect_filled(*rect, 1., p.primary.gamma_multiply(0.28));
                    }
                }
                text.paint(&painter, origin, colors, spot);
            }
            if !photo::ends(message) {
                let mut stamp_palette = p;
                stamp_palette.muted = colors.stamp;
                indicators::paint_stamp(ui, bubble, (stamp, ticks), stamp_palette);
            }
        }
        ui.set_height(t.heights.top(n));
    });
    if activate_history && !selection_owned {
        t.activate_history();
    }
    // Record the position after egui handles scrolling and bottom stickiness.
    // A split or resize can invalidate every earlier row's measured height.
    let y = scroll.state.clamped_offset().y;
    t.at_bottom = y + scroll.inner_rect.height() >= scroll.content_size.y - 0.5;
    if !t.restore || t.restoring_saved {
        let first = t.heights.row(y);
        let visible = t
            .rows
            .get(first)
            .map(|row| (row.id, (y - t.heights.top(first)).max(0.)));
        if t.restore {
            t.visible_while_restoring = visible;
        } else {
            t.restoring_saved = false;
            t.visible_while_restoring = None;
            t.anchor = visible;
            let renews = t.renewal.is_some() && visible.is_some();
            let text = renews.then(|| rows.text_top(ui, t, first));
            t.drew(text, old_end, resized);
        }
    }
    let view = corner::View {
        id: egui::Id::unique(("history-corner", m.scope, peer)),
        area: scroll.inner_rect,
        y,
        content: scroll.content_size.y,
        unread: first_unread,
        count: count.as_deref(),
        width: bubble_width,
        deaf: series == Some(Series::Header) || menu,
    };
    let room = corner::Room {
        width: bubble_width,
        height: view.area.height(),
    };
    t.returns.arriving &= t.restore;
    if let Some(way) = corner::show(ui, t, &view, &p) {
        match way {
            corner::Way::Back(back) => {
                show_row(ui.ctx(), t, m.scope, peer, back.answer);
                t.go_back(back, room);
            }
            corner::Way::Unread(id) => {
                t.leave_context();
                t.begin_at_new(id);
            }
            corner::Way::End => {
                t.leave_context();
                t.go_to_end();
                t.pass_holes();
            }
        }
        // Whoever asks for the new messages reads them.
        t.activate_history();
        t.returns.arriving = true;
        // Another row can lie under the pointer now.
        moved_by_click(ui, Series::Corner);
        ui.ctx().request_repaint();
    }
    let older = older::wanted(ui, t, &scroll, wheel);
    if let Some(action) = callback_hit {
        bot_callback::begin_model(m, ui.ctx(), action, callback_allowed);
        return;
    }
    if let Some((response, id)) = multi_hit {
        forward::selection::host::begin_model(
            &response,
            m,
            peer,
            id,
            forward_allowed,
            !p.streamer.on(),
        );
        // The exact menu action owns this frame, even when its source expired.
        // No paging, reply, read or other hidden row action follows it.
        return;
    }
    if let Some(target) = reaction_target {
        reaction_picker::begin(m, target, ui.ctx());
        if m.reaction_picker.is_open() {
            // The explicit action consumed this row; do not renew history or
            // queue a read/typing action from what is now behind the picker.
            return;
        }
    }
    if older {
        m.request_history(peer);
    }
    if quote_staged {
        m.replies.remove(&peer);
        ui.ctx()
            .memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, peer)));
        ui.ctx().request_repaint();
    } else if let Some(id) = reply {
        m.text_selection.cancel_pending(peer);
        m.replies.insert(peer, id);
    }
    if let Some(way) = answered {
        show_answered(ui.ctx(), m, peer, way, room);
    }
    wanted.extend(m.replies.get(&peer));
    wanted.extend(m.send_requested.get(&peer).and_then(|sent| sent.reply));
    let waiting = m.pending.iter().filter(|item| item.peer == peer);
    wanted.extend(waiting.filter_map(|item| item.reply_to));
    if let Some(wait) = m.want_answered(peer, wanted.into_iter()) {
        ui.ctx().request_repaint_after(wait);
    }
    if let Some(id) = open_poll {
        poll::begin(m, peer, id);
    }
    if let Some(id) = uncover
        && let Some(row) = m.timelines.get(&peer).and_then(|t| {
            let index = t.rows.binary_search_by_key(&id.0, |row| row.id.0);
            t.rows.get(index.ok()?)
        })
    {
        m.links.uncover(row, ui.input(|i| i.time));
        ui.ctx().request_repaint();
    }
    if let Some((id, index)) = link_press {
        links::press(m, peer, id, index);
        ui.ctx().request_repaint();
    }
    if let Some((photo, row, action)) = press {
        m.loads.click(photo, row, action);
        ui.ctx().request_repaint();
    }
    if let Some((index, response)) = clicked {
        double_click::handle(m, peer, index, &response, theme);
    }
    if let Some(id) = last
        && !selection_owned
        && !m.away
        && ui.ctx().input(active_window)
    {
        m.request_read(peer, id, retry);
    }
    if !selection_owned && !m.away && ui.ctx().input(active_window) {
        m.read_missing(peer, retry);
    }
    if let Some(file) = save {
        crate::attachment::choose(ui.ctx(), m, file);
    }
    if let Some(id) = forward_id {
        forward::begin(m, peer, id);
    }
    if let Some(id) = snapshot {
        shot::begin(m, peer, id);
    }
    if let Some(id) = link_id {
        message_link::begin(ui.ctx(), m, peer, id);
    }
    if let Some(id) = delete_id {
        deletion::ask(m, peer, id);
    }
    // After the receipts: what this renewal has covered counts as seen only
    // when it has been drawn.
    if m.settle_renewal(peer) {
        ui.ctx().request_repaint();
    }
}

fn send_options(ui: &mut Ui, m: &mut Model, peer: PeerId) -> bool {
    let editor = chat_keys::composer_id(m.scope, peer);
    let mut return_focus = false;
    let allowed = ui.input(active_window)
        && m.shows_chats()
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.details.is_none()
        && m.dialog(peer).is_some()
        && m.timelines.contains_key(&peer);
    ui.push_id(editor.with("send-options"), |ui| {
        if !allowed {
            ui.disable();
        }
        let mac = ui.ctx().os().is_mac();
        let mut options = m.send_options(peer);
        ui.horizontal_wrapped(|ui| {
            let silent = ui
                .checkbox(&mut options.silent, "Без звука")
                .on_hover_text(if mac {
                    "Отправить без звука уведомления (Cmd + Shift + Enter)"
                } else {
                    "Отправить без звука уведомления (Ctrl + Shift + Enter)"
                });
            let preview = ui
                .checkbox(&mut options.no_webpage, "Без превью ссылок")
                .on_hover_text(if mac {
                    "Не добавлять карточку ссылки (Cmd + Shift + P)"
                } else {
                    "Не добавлять карточку ссылки (Ctrl + Shift + P)"
                });
            let changed = schedule::menu(ui, &mut options);
            if silent.changed() || preview.changed() || changed {
                m.set_send_options(peer, options);
                return_focus = changed
                    || silent.clicked_by(egui::PointerButton::Primary)
                    || preview.clicked_by(egui::PointerButton::Primary);
            }
        });
    });
    return_focus
}

struct ChatAppearance<'a> {
    dock_details: bool,
    palette: Palette,
    wallpaper: &'a mut oblique_wallpaper::Wallpaper,
    cloud: Option<crate::app::cloud_draft::Surface<'a>>,
    forward_allowed: bool,
    callback_allowed: bool,
}

fn pane(
    ui: &mut Ui,
    m: &mut Model,
    peer: PeerId,
    secondary: bool,
    style: &mut ChatAppearance<'_>,
    s: &mut Settings,
    wide: bool,
) -> Option<Route> {
    if m.reaction_picker.blocking() || m.forward_selection.blocking() {
        // The first pane opened a modal in this same frame.
        return None;
    }
    let p = style.palette;
    let mut route = None;
    m.drawn[usize::from(secondary)] = Some(peer);
    let pressed = ui.input(|input| input.pointer.any_pressed());
    let here = ui.available_rect_before_wrap();
    if pressed && ui.rect_contains_pointer(here) {
        m.global_search.used(peer);
    }
    let title = m.dialog(peer).map(|d| {
        let hide = p.streamer.elsewhere(peer, d.group.as_deref());
        hide.name(&d.title).to_owned()
    });
    let title = title.unwrap_or_default();
    let unavailable = m.group_unavailable(peer);
    let pane = if secondary {
        pinned_bar::Pane::Secondary
    } else {
        pinned_bar::Pane::Primary
    };
    Panel::top(("heading", peer))
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(p.surface).inner_margin(6))
        .show(ui, |ui| {
            p.panel_frame(6).corner_radius(p.round).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if icon(
                        ui,
                        if secondary { Glyph::Close } else { Glyph::Back },
                        "Закрыть чат",
                        false,
                        p,
                    )
                    .clicked()
                    {
                        if secondary {
                            m.secondary = None;
                        } else {
                            m.primary = m.secondary.take();
                        }
                    }
                    let width = (ui.available_width()
                        - if wide && !secondary { 173. } else { 88. })
                    .max(0.);
                    let mut opener = presence::heading(ui, m, p, peer, &title, width);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if wide && !secondary {
                            let info = icon(
                                ui,
                                Glyph::Info,
                                "Сведения",
                                s.profile && style.dock_details,
                                p,
                            );
                            if info.clicked() {
                                opener = Some(info.id);
                            }
                            if icon(
                                ui,
                                Glyph::Split,
                                "Открыть рядом",
                                m.split_pick || m.secondary.is_some(),
                                p,
                            )
                            .clicked()
                            {
                                if m.secondary.is_some() {
                                    m.secondary = None;
                                } else {
                                    m.split_pick = !m.split_pick;
                                }
                            }
                        }
                        let pane_visible = if secondary {
                            m.secondary == Some(peer)
                        } else {
                            m.primary == Some(peer)
                        };
                        pinned_bar::toolbar(ui, m, p, pane, pane_visible);
                        if unavailable {
                            return;
                        }
                        let visible = chat_keys::search_open(ui.ctx(), m.scope, peer);
                        if icon(ui, Glyph::Search, "Поиск сообщений", visible, p).clicked()
                        {
                            if visible && let Some(t) = m.timelines.get_mut(&peer) {
                                t.reset_search()
                            }
                            chat_keys::show_search(ui.ctx(), m.scope, peer, !visible);
                        }
                    });
                    if let Some(opener) = opener {
                        if style.dock_details {
                            s.profile = !s.profile;
                            if !s.profile {
                                m.shared_history_cancel();
                            }
                            route = Some(Route::Save);
                        } else {
                            m.details = Some((peer, opener));
                        }
                    }
                });
            });
            if !unavailable
                && chat_keys::search_open(ui.ctx(), m.scope, peer)
                && let Some(t) = m.timelines.get_mut(&peer)
            {
                let submitted = ui
                    .horizontal(|ui| {
                        if ui
                            .add_sized(
                                [ui.available_width() - 84., 32.],
                                TextEdit::singleline(&mut t.query)
                                    .id(chat_keys::search_id(m.scope, peer))
                                    .event_filter(chat_keys::EDIT_KEYS)
                                    .hint_text("Поиск в чате")
                                    .char_limit(256),
                            )
                            .changed()
                        {
                            t.reset_search();
                        }
                        ui.add_enabled(
                            !t.finding && !t.query.trim().is_empty(),
                            Button::new("Найти"),
                        )
                        .clicked()
                    })
                    .inner;
                if submitted {
                    m.find(peer, crate::model::Find::First);
                }
            }
            let visible = if secondary {
                m.secondary == Some(peer)
            } else {
                m.primary == Some(peer)
            };
            let mut bars = std::mem::take(&mut m.pinned_bars);
            let demands = pinned_bar::panel(ui, m, p, &mut bars, pane, visible);
            m.pinned_bars = bars;
            for demand in demands {
                pinned_bar::dispatch(ui.ctx(), m, p.streamer, demand, visible);
            }
        });
    let padding = indicators::composer_padding(p);
    let frame = Frame::new().fill(p.surface).inner_margin(9);
    let min_height = 28.;
    // Reserve the options row and the editor's padding before the first
    // measurement so the send button is visible from the first frame.
    let options_height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let insets = frame.total_margin().sum().y + padding.sum().y;
    // Leave room for one pending row and history even with a long draft.
    // The limit must not depend on whether a pending message just arrived.
    let budget = ui.available_height() - insets - 2. * pending::row_height(ui);
    Panel::bottom(("compose", peer))
        .default_size(insets + min_height + options_height)
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            let top = ui.available_rect_before_wrap().top();
            if m.text_selection.has_pending(peer) || m.text_selection.waiting(peer) {
                let line = if m.text_selection.cancelling(peer) {
                    "Отмена цитаты…".to_owned()
                } else if m.text_selection.waiting(peer) {
                    "Проверка цитаты…".to_owned()
                } else {
                    m.text_selection
                        .preview(m, peer)
                        .map(|text| format!("Цитата · {}", crate::model::short_line(text, 120)))
                        .unwrap_or_else(|| {
                            "Цитата больше недоступна. Выберите заново или отмените.".to_owned()
                        })
                };
                let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Отменить").clicked() {
                        m.text_selection.cancel_pending(peer);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(line).color(p.text))
                                .truncate()
                                .selectable(false),
                        );
                    });
                });
            } else if let Some(line) = m
                .replies
                .get(&peer)
                .and_then(|id| reply_line(m, peer, *id, &p))
            {
                let row = Layout::right_to_left(Align::Center);
                let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(size, row, |ui| {
                    if ui.button("Отменить").clicked() {
                        m.replies.remove(&peer);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let line = RichText::new(format!("Ответ · {line}")).color(p.text);
                        ui.add(egui::Label::new(line).truncate().selectable(false));
                    });
                });
            }
            ui.add_enabled_ui(m.drafts_ready, |ui| {
                if let Some(surface) = &mut style.cloud {
                    surface.host.draw(
                        ui,
                        m,
                        crate::app::cloud_draft::Pane { peer, secondary },
                        m.cloud_draft_proof(peer),
                        surface.gate,
                    );
                }
                crate::paste_guard::warning(ui, m, peer, p);
                let removing = m.removing(peer);
                let moved = m.moved(peer);
                if unavailable || removing || moved {
                    // A local warning can still discard a transient edit.
                    ui.disable();
                }
                let return_focus = send_options(ui, m, peer);
                let controls = ui.available_rect_before_wrap().top() - top;
                let max_height = (budget - controls).clamp(min_height, 126.);
                ui.horizontal(|ui| {
                    let width = ui.available_width() - 55. - 36. - ui.spacing().item_spacing.x;
                    let composer = p
                        .panel_frame(padding)
                        .corner_radius(p.round)
                        .show(ui, |ui| {
                            let id = chat_keys::composer_id(m.scope, peer);
                            // A Pending event can reveal the saved draft in the
                            // same frame that delivers the next keystroke.
                            if let Some(index) = m
                                .timelines
                                .get_mut(&peer)
                                .and_then(|t| t.restore_cursor.take())
                            {
                                emoji::reset(ui.ctx(), id);
                                let cursor = egui::text::CCursor::new(
                                    index.min(m.composer(peer).chars().count()),
                                );
                                let mut state =
                                    TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                                state
                                    .cursor
                                    .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
                                state.store(ui.ctx(), id);
                            }
                            let mut draft = std::borrow::Cow::Borrowed(m.composer(peer));
                            let edit = TextEdit::multiline(&mut draft)
                                .id(id)
                                .event_filter(chat_keys::EDIT_KEYS)
                                .desired_rows(1)
                                .font(egui::FontId::proportional(16.))
                                .hint_text(if removing {
                                    "Ждём ответа Telegram о чате…"
                                } else if moved {
                                    "Группа стала супергруппой"
                                } else {
                                    "Сообщение…"
                                })
                                .desired_width(width - padding.sum().x)
                                .char_limit(indicators::TEXT_LIMIT)
                                .frame(Frame::NONE);
                            let output = ScrollArea::vertical()
                                .id_salt(("text", m.scope, peer))
                                .min_scrolled_height(min_height)
                                .max_height(max_height)
                                .show(ui, |ui| edit.show(ui))
                                .inner;
                            let response = output.response;
                            // TextEdit surrenders focus on an outside click.
                            // Restore it after the editor has seen that click.
                            if return_focus {
                                response.request_focus();
                            }
                            let mut state = output.state;
                            let was_transient = m.guard.transient(peer);
                            if response.changed() && m.drafts_ready {
                                emoji::reset(ui.ctx(), id);
                                let cleared = draft.is_empty();
                                m.update_composer(ui.ctx(), peer, draft.into_owned());
                                if cleared && !m.composer(peer).is_empty() {
                                    // The model kept a saved draft. The selection and
                                    // undo history belong to the now discarded edit.
                                    let end = m.composer(peer).chars().count();
                                    let index = m.resume.view.cursor(peer).unwrap_or(end);
                                    let cursor = egui::text::CCursor::new(index.min(end));
                                    let mut restored = egui::text_edit::TextEditState::default();
                                    restored.cursor.set_char_range(Some(
                                        egui::text::CCursorRange::one(cursor),
                                    ));
                                    restored.store(ui.ctx(), id);
                                    return None;
                                }
                            }
                            chat_keys::settle_focus(ui, m, peer);
                            let transient = m.guard.transient(peer);
                            let awaiting = m.awaiting_submission(peer);
                            if was_transient || transient || awaiting {
                                state.clear_undoer();
                            }
                            if ui.input(active_window)
                                && let Some(t) = m.timelines.get_mut(&peer)
                            {
                                if response.clicked() || response.changed() {
                                    t.activate_history();
                                } else if response.is_pointer_button_down_on() {
                                    t.cancel_saved_anchor();
                                }
                            }
                            if !transient
                                && !awaiting
                                && m.drafts_ready
                                && (response.has_focus() || response.changed())
                            {
                                let index = state
                                    .cursor
                                    .char_range()
                                    .filter(|_| !m.composer(peer).is_empty())
                                    .map(|range| range.primary.index.0);
                                m.draft_changed |= m.resume.view.set_cursor(peer, index);
                            }
                            if response.changed() && m.online() && ui.input(active_window) {
                                let id = ui.scope_id().with(("typing", m.scope, peer));
                                let now = ui.input(|i| i.time);
                                if ui.data(|d| d.get_temp::<f64>(id).is_none_or(|t| now - t > 4.)) {
                                    m.commands.push(Command::Typing(peer));
                                    ui.data_mut(|d| d.insert_temp(id, now));
                                }
                            }
                            state.cursor.char_range()
                        });
                    indicators::paint_count(
                        ui,
                        composer.response.rect,
                        chat_keys::composer_id(m.scope, peer),
                        m.composer(peer),
                        p,
                    );
                    emoji::button(ui, m, peer, p, composer.inner);
                    let action = if m.send_options(peer).schedule_date.is_some() {
                        "Запланировать отправку"
                    } else {
                        "Отправить"
                    };
                    let quote_blocked = m.text_selection.blocked(peer);
                    let quote_schedule = m.text_selection.has_pending(peer)
                        && m.send_options(peer).schedule_date.is_some();
                    let send = ui
                        .add_enabled_ui(!quote_blocked && !quote_schedule, |ui| {
                            icon(ui, Glyph::Send, action, false, p)
                        })
                        .inner;
                    if quote_blocked {
                        send.on_disabled_hover_text(
                            "Цитата проверяется или отменена. Текст останется в поле.",
                        );
                    } else if quote_schedule {
                        send.on_disabled_hover_text("Цитаты не поддерживают отложенную отправку.");
                    } else if question::pressed(&send) {
                        m.request_send(peer);
                    }
                });
            });
        });
    pending::show(ui, m, peer, unavailable, p);
    if !secondary {
        connection::line(ui, m, p);
    }
    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.surface).inner_margin(6))
        .show(ui, |ui| {
            // Pass a disabled effect to release any cached textures and stop
            // the frame clock while keeping the user's saved choice intact.
            let wallpaper = if s.theme.atmospheric_background() {
                s.wallpaper
            } else {
                Default::default()
            };
            style.wallpaper.paint(
                ui,
                ui.max_rect(),
                &wallpaper,
                s.theme.accent,
                p.dark,
                p.motion,
            );
            // Keep one scroll state per conversation when a split pane
            // moves into the primary panel at the same bubble width.
            let id = egui::Id::unique(("history-pane", m.scope, peer));
            ui.scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
                history_with_forward(
                    ui,
                    m,
                    peer,
                    p.over_wallpaper(wallpaper.is_active()),
                    s.theme,
                    style.forward_allowed,
                    style.callback_allowed,
                );
            });
        });
    route
}

pub(crate) fn shared_history_input_allowed(input: &egui::InputState) -> bool {
    input.raw.viewport_id == egui::ViewportId::ROOT
        && active_window(input)
        && input.raw.focused
        && input.viewport().minimized != Some(true)
        && input.viewport().focused != Some(false)
        && !input.viewport().close_requested()
        && !input.raw.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::WindowFocused(false)
                    | egui::Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        ..
                    }
            )
        })
        && !input.key_pressed(egui::Key::Escape)
}
/// Raw focus loss wins even if a later same-batch focus gain restores the
/// final flag. Also usable on logic-only/minimized frames before worker poll.
pub(crate) fn privacy_lost(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        !i.focused
            || !i.raw.focused
            || i.viewport().focused == Some(false)
            || i.viewport().visible() == Some(false)
            || i.viewport().minimized == Some(true)
            || i.raw
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(false)))
            || i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(false)))
    })
}

pub(crate) fn active_window(input: &egui::InputState) -> bool {
    input.focused && input.viewport().visible() != Some(false)
}

#[cfg(test)]
pub fn render(
    ui: &mut Ui,
    m: &mut Model,
    s: &mut Settings,
    p: Palette,
    wallpaper: &mut oblique_wallpaper::Wallpaper,
) -> Option<Route> {
    // Ordinary stand/appearance preview has no real durable editor host.
    render_with_cloud(
        ui,
        m,
        s,
        p,
        wallpaper,
        None,
        InteractionGates {
            forward: true,
            bot_callback: false,
        },
    )
}

pub(crate) struct InteractionGates {
    pub forward: bool,
    pub bot_callback: bool,
}

pub(crate) fn render_with_cloud<'a>(
    ui: &mut Ui,
    m: &mut Model,
    s: &mut Settings,
    p: Palette,
    wallpaper: &'a mut oblique_wallpaper::Wallpaper,
    cloud: Option<crate::app::cloud_draft::Surface<'a>>,
    gates: InteractionGates,
) -> Option<Route> {
    let InteractionGates {
        forward: forward_allowed,
        bot_callback: callback_allowed,
    } = gates;
    forward::selection::host::sync_model(m, ui.ctx(), forward_allowed, !p.streamer.on());
    if m.forward_selection.blocking() {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.surface).inner_margin(8))
            .show(ui, |ui| {
                forward::selection::host::show_model(ui, m, p, forward_allowed);
            });
        m.discard_hidden_chat_reads();
        m.text_selection.cover();
        m.shared_history_cancel();
        revoke_inline_copy(ui.ctx());
        return None;
    }
    // App resets drawn panes before this pass; the actual current pane is
    // measured below. App logic separately requires the prior drawn pane.
    reconcile_inline_copy(ui.ctx(), m, false);
    let _inline_copy_frame = inline_buttons::CopyFrame::begin(
        ui.ctx(),
        m.auth == oblique_telegram::Auth::Authorized
            && !p.streamer.on()
            && !privacy_lost(ui.ctx())
            && inline_copy_modal_free(m),
    );
    // The editor can keep its widget focus after the window loses focus.
    // Discard late clipboard deliveries before shortcut handling and either
    // split pane. Space and Enter can also activate a focused button.
    // Leave focus, key releases, IME state and accessibility events intact.
    m.shared_history_begin_frame();
    let escape_shared = !ui.input(shared_history_input_allowed);
    if escape_shared {
        m.shared_history_cancel();
    }
    let active = ui.input_mut(|input| {
        if active_window(input) {
            return true;
        }
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Copy
                    | egui::Event::Cut
                    | egui::Event::Paste(_)
                    | egui::Event::PasteImage(_)
                    | egui::Event::MiddleClickPaste { .. }
                    | egui::Event::Text(_)
                    | egui::Event::Key { pressed: true, .. }
            )
        });
        false
    });
    let mut text_state = std::mem::take(&mut m.text_selection);
    if p.streamer.on() || m.global_search.is_open() {
        text_state.cover();
    } else if !active || privacy_lost(ui.ctx()) {
        text_state.pause();
    }
    text_state.revalidate_model(m);
    text_state.begin_frame(ui.ctx());
    m.text_selection = text_state;
    m.line.begin_frame();
    m.guard.enabled = s.paste_guard;
    m.enter_sends = s.enter_sends;
    m.loads.by_hand = s.photos_by_hand;
    if let Some(wait) = m.settle_profile(s.profile, ui.input(|i| i.time)) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(wait));
    }
    if !active && m.guard.pending.is_some() {
        // Nobody has seen the question go.
        m.warn(crate::paste_guard::NOT_SENT);
    }
    if !active || m.primary.is_none() || !s.paste_guard {
        m.guard.pending = None;
    }
    if !active || m.primary.is_none() {
        m.shared_history_cancel();
        m.typing.clear();
        forward::close(m);
        shot::cancel(m);
    }
    message_link::show(ui.ctx(), m, p.streamer);
    calls::notice(ui, m, p);
    crate::attachment::status(ui, m);
    let w = ui.available_width();
    let compact = w < 790.;
    m.apply_dialog_order();
    m.folders.hide_all = s.theme.hide_all_chats;
    m.prepare_folder_frame();
    let quote_escape = !m.global_search.is_open()
        && m.guard.pending.is_none()
        && m.text_selection.escape(ui.ctx());
    let keys = if quote_escape {
        chat_keys::Navigation::default()
    } else {
        chat_keys::handle(ui.ctx(), m, compact)
    };
    let mut route = None;
    if s.quick && !compact {
        Panel::bottom("quick")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(44.)
            .frame(Frame::new().fill(p.low).inner_margin(6))
            .show(ui, |ui| {
                let mut pick = None;
                ScrollArea::horizontal().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let listed = m.dialogs.iter().filter(|d| !d.archived && !m.moved(d.peer));
                        for d in listed.take(10) {
                            let hide = p.streamer.list(d.peer, d.group.as_deref());
                            let title = if hide.name {
                                streamer::HIDDEN.to_owned()
                            } else if s.theme.quick_names {
                                let short = text_prefix(&d.title, 36);
                                if short.len() < d.title.len() {
                                    format!("{short}…")
                                } else {
                                    short.to_owned()
                                }
                            } else {
                                d.title
                                    .split_whitespace()
                                    .filter_map(|v| v.chars().next())
                                    .take(2)
                                    .collect()
                            };
                            let fill = if Some(d.peer) == m.primary {
                                p.selected
                            } else {
                                p.panel
                            };
                            let id = egui::Id::unique(("quick-chat", m.scope, d.peer));
                            let scope = egui::UiBuilder::new().scope_id(id);
                            let button = Button::new(title).corner_radius(15).fill(fill);
                            let response = ui
                                .scope_builder(scope, |ui| ui.add(button))
                                .inner
                                .on_hover_text(hide.name(&d.title));
                            // Hit testing used last frame's rectangles. A live
                            // reorder can also happen on the release frame.
                            if response.clicked() {
                                let pointer = response.clicked_by(egui::PointerButton::Primary);
                                if !pointer
                                    || pointer_released_here(
                                        &response,
                                        egui::PointerButton::Primary,
                                    )
                                {
                                    pick = Some((d.peer, pointer));
                                }
                            }
                        }
                    });
                });
                if let Some((peer, pointer)) = pick {
                    if pointer {
                        chat_keys::open_by_pointer(ui.ctx(), m, peer);
                    } else {
                        chat_keys::open_passive(m, peer);
                    }
                }
            });
    }
    if !compact || m.primary.is_none() {
        Panel::left("rail")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(if s.theme.compact_rail { 48. } else { 62. })
            .frame(Frame::new().fill(p.low).inner_margin(5))
            .show(ui, |ui| {
                route = rail(ui, m, p, s);
            });
        if compact {
            pinned_bar::close_all(m);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.low).inner_margin(8))
                .show(ui, |ui| list(ui, m, s, p, keys.reveal));
            m.shared_history_cancel();
            return route;
        }
        Panel::left("list")
            .resizable(true)
            .show_separator_line(false)
            .default_size((w * 0.255).clamp(272., 456.))
            .size_range(240.0..=(w * 0.41).min(495.))
            .frame(Frame::new().fill(p.low).inner_margin(8))
            .show(ui, |ui| list(ui, m, s, p, keys.reveal));
    }
    let Some(peer) = m.primary else {
        pinned_bar::close_all(m);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.surface))
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Выберите чат").color(p.muted).size(17.));
                });
            });
        m.shared_history_cancel();
        m.text_selection.cover();
        m.text_selection.finish_frame(ui.ctx());
        return route;
    };
    let split = ui.available_width() >= 720.;
    if m.secondary.is_some() && split {
        m.text_selection
            .secondary_painted(ui.ctx().content_rect().width());
    } else {
        m.text_selection.secondary_hidden();
    }
    m.split_fits = split;
    let pinned_visible = [active, active && split && m.secondary.is_some()];
    pinned_bar::reconcile_model(m, p.streamer, pinned_visible);
    if active && m.online() {
        let direct = |peer: &PeerId| m.dialog(*peer).is_some_and(|d| d.group.is_none());
        let visible = m.primary.filter(direct);
        let side = m.secondary.filter(|peer| split && direct(peer));
        m.typing
            .sync(m.scope, visible, side, std::time::Instant::now());
    } else {
        m.typing.clear();
    }
    keys.focus_panes(ui.ctx(), m, split);
    let mut style = ChatAppearance {
        palette: p,
        wallpaper,
        cloud,
        forward_allowed,
        callback_allowed,
        dock_details: ui.available_width() >= 710. && !(split && m.secondary.is_some()),
    };
    let panel = s.profile && style.dock_details;
    if let Some(other) = m.secondary.filter(|_| split) {
        let width = ui.available_width();
        Panel::right("second")
            .resizable(true)
            .default_size(width * 0.5)
            .size_range(330.0..=(width - 330.))
            .frame(Frame::new().fill(p.surface))
            .show(ui, |ui| {
                route = pane(ui, m, other, true, &mut style, s, true).or(route.take());
            });
    } else if panel {
        Panel::right("profile")
            .resizable(false)
            .show_separator_line(false)
            .exact_size((w * 0.19).clamp(244., 360.))
            .frame(Frame::new().fill(p.surface).inner_margin(14))
            .show(ui, |ui| {
                if details::panel(ui, m, p, peer) {
                    s.profile = false;
                    route = Some(Route::Save);
                }
            });
    }
    let mut route = pane(ui, m, peer, false, &mut style, s, split).or(route);
    if m.forward_selection.blocking() {
        m.drawn = [None; 2];
        m.discard_hidden_chat_reads();
        m.text_selection.cover();
        m.shared_history_cancel();
        revoke_inline_copy(ui.ctx());
        return None;
    }
    crate::attachment::show_preview(ui.ctx(), m, split, p.streamer);
    m.take_focus = None;
    details::modal(ui.ctx(), m, p, split, panel);
    crate::paste_guard::confirm(ui.ctx(), m, split, p);
    forward::show(ui.ctx(), m, split, p);
    poll::show(ui.ctx(), m, split, p.streamer);
    moderation::present(ui.ctx(), m, p.streamer);
    if shot::show(ui.ctx(), m, split, &mut s.theme.shot, p) {
        route = route.or(Some(Route::Save));
    }
    // A dock is drawn before the main pane. Resolve any same-frame route,
    // close key, or overlay before consuming a server-verified ready jump.
    if !active
        || escape_shared
        || route.is_some()
        || m.forward.is_some()
        || m.shot.is_some()
        || m.save_document.is_some()
        || m.poll.is_some()
        || moderation::blocking(m)
        || m.reaction_picker.blocking()
        || m.global_search.is_open()
        || m.guard.pending.is_some()
    {
        m.shared_history_cancel();
    } else {
        m.shared_history_streamer(s.theme.streamer);
        m.shared_history_end_frame();
        details::finish_shared_jump(ui.ctx(), m);
    }
    let mut text_state = std::mem::take(&mut m.text_selection);
    text_state.revalidate_model(m);
    text_state.finish_frame(ui.ctx());
    m.text_selection = text_state;
    bot_callback::paint_model(
        m,
        ui.ctx(),
        p,
        callback_allowed && route.is_none() && !p.streamer.on(),
    );
    route
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    use crate::model::fixture;
    use crate::theme::{Mode, Theme};
    use egui::{Context, RawInput, Shape};
    use oblique_telegram::{AccountId, Scope};

    fn draw_icon(ctx: &Context, theme: Theme, time: f64, over: bool) -> (u8, Pos2) {
        let p = theme.palette(false);
        let input = RawInput {
            focused: true,
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(240., 120.))),
            events: vec![egui::Event::PointerMoved(if over {
                pos2(22., 22.)
            } else {
                pos2(200., 100.)
            })],
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| {
            let button = icon(ui, Glyph::Send, "Отправить", false, p);
            assert_eq!(button.hovered(), over);
            avatar(ui, pos2(100., 44.), 18., PeerId(1), "Елена", p);
        });
        let send = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == p.primary => Some(r.corner_radius.nw),
                _ => None,
            })
            .unwrap();
        let vertex = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(mesh) => Some(mesh.vertices[1].pos),
                _ => None,
            })
            .unwrap();
        frame.drop_without_applying_deltas();
        (send, vertex)
    }

    #[test]
    fn hover_switch_does_not_stop_rotation_and_master_switch_stops_both() {
        for (animations, intensity, spin) in [(true, 2, true), (true, 0, false), (false, 2, false)]
        {
            let ctx = Context::default();
            let theme = Theme {
                animations,
                intensity,
                motion: !spin,
                spin: true,
                ..Default::default()
            };
            let (off, first) = draw_icon(&ctx, theme, 0., false);
            let (on, second) = draw_icon(&ctx, theme, 1., true);
            assert_eq!((off, on), (14, 22));
            assert_eq!(first != second, spin);
        }
    }

    #[test]
    fn send_button_respects_hover_speed_curve_and_reversal() {
        let sample = |intensity, speed| {
            let theme = Theme {
                intensity,
                speed,
                // Compare the two curves, not only their durations.
                md3_spring: false,
                ..Default::default()
            };
            let ctx = Context::default();
            assert_eq!(draw_icon(&ctx, theme, 0., false).0, 14);
            assert_eq!(draw_icon(&ctx, theme, 0.1, true).0, 14);
            let during = draw_icon(&ctx, theme, 0.14, true).0;
            assert_eq!(draw_icon(&ctx, theme, 0.1401, false).0, during);
            assert_eq!(draw_icon(&ctx, theme, 0.8, false).0, 14);
            during
        };
        let slow = sample(2, 50);
        let fast = sample(2, 180);
        assert!((14..=22).contains(&slow) && slow < fast && fast <= 22);
        assert_ne!(sample(1, 100), sample(2, 100));
    }

    #[test]
    fn send_hover_stays_round_during_extra_or_skipped_frames() {
        let theme = Theme::default();
        for hz in [60, 144, 240] {
            let ctx = Context::default();
            draw_icon(&ctx, theme, 0., false);
            draw_icon(&ctx, theme, 0.1, true);
            // Other UI activity may keep painting after hover reaches its target.
            for frame in 1..=hz / 3 {
                let elapsed = f64::from(frame) / f64::from(hz);
                let radius = draw_icon(&ctx, theme, 0.1 + elapsed, true).0;
                if elapsed >= 0.11 {
                    assert_eq!(radius, 22, "{hz} Hz at {elapsed} s");
                }
            }
        }

        let ctx = Context::default();
        draw_icon(&ctx, theme, 0., false);
        draw_icon(&ctx, theme, 0.1, true);
        // A stalled frame can skip the spring's entire overshoot.
        assert_eq!(draw_icon(&ctx, theme, 0.35, true).0, 22);
        assert_eq!(draw_icon(&ctx, theme, 0.36, false).0, 22);
        assert_eq!(draw_icon(&ctx, theme, 0.7, false).0, 14);
    }

    #[test]
    fn long_messages_wrap_inside_the_width_limit_and_leave_room_for_the_stamp() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        let peer = PeerId(1);
        fixture::load(&mut model, 2, 2);
        let timeline = model.timelines.get_mut(&peer).unwrap();
        timeline.passive = true;
        let text = "Ш".repeat(120);
        timeline.rows[1].text = text.clone();
        timeline.rows[1].edited = true;
        for width in [320., 1440.] {
            let mut size = None;
            for edited_icon in [false, true] {
                let theme = Theme {
                    mode: Mode::Glass,
                    opacity: 95,
                    edited_icon,
                    seconds: true,
                    ..Default::default()
                };
                let p = theme.palette(true);
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 720.))),
                    ..Default::default()
                };
                let frame = Context::default().run_ui(input, |ui| {
                    p.apply(ui);
                    history(ui, &mut model, peer, p, theme);
                });
                let bubble = frame
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Rect(r) if r.fill == p.outgoing.fill => Some(r.rect),
                        _ => None,
                    })
                    .unwrap();
                let limit = (width * 0.81).min(430.);
                assert!((limit - 20. ..=limit).contains(&bubble.width()));
                assert_eq!(*size.get_or_insert(bubble), bubble);
                let mut labels = frame.shapes.iter().filter_map(|s| match &s.shape {
                    Shape::Text(t) if bubble.contains_rect(t.visual_bounding_rect()) => Some(t),
                    _ => None,
                });
                let body = labels.next().unwrap();
                let clock = labels.next().unwrap();
                assert_eq!(body.galley.text(), text);
                assert!(body.galley.rows.len() > 1);
                assert_eq!(clock.galley.text().matches(':').count(), 2);
                assert_eq!(
                    clock.galley.text().starts_with(indicators::EDITED),
                    !edited_icon
                );
                assert_eq!(clock.galley.job.sections[0].format.color, p.outgoing.stamp);
                assert!(body.visual_bounding_rect().right() < clock.visual_bounding_rect().left());
                frame.drop_without_applying_deltas();
            }
        }
        assert!(model.timelines[&peer].passive && model.commands.is_empty());
    }

    #[test]
    fn glass_edges_follow_theme_without_reflow_or_commands() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        let peer = PeerId(1);
        fixture::load(&mut model, 2, 2);
        model.timelines.get_mut(&peer).unwrap().passive = true;
        let editor = chat_keys::composer_id(model.scope, peer);
        for dark in [false, true] {
            for mode in Mode::ALL {
                let mut geometry = None;
                for (glass_border, style, unified_background) in [
                    (false, 0, true),
                    (true, 0, true),
                    (false, 3, true),
                    (true, 3, true),
                    (true, 3, false),
                ] {
                    let ctx = Context::default();
                    let input = RawInput {
                        focused: true,
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(340., 680.))),
                        ..Default::default()
                    };
                    let theme = Theme {
                        mode,
                        glass_border,
                        remove_message_tail: true,
                        unified_background,
                        ..Default::default()
                    };
                    let p = theme.palette(dark);
                    let mut settings = Settings {
                        theme,
                        wallpaper: oblique_wallpaper::Settings::from_legacy(style, 30, 480),
                        ..Default::default()
                    };
                    let frame = ctx.run_ui(input, |ui| {
                        p.apply(ui);
                        render(ui, &mut model, &mut settings, p, &mut Default::default());
                    });
                    let field = ctx.read_response(editor).unwrap().rect;
                    let get = |fill, center| {
                        frame
                            .shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                Shape::Rect(r) if r.fill == fill && r.rect.contains(center) => {
                                    Some(r)
                                }
                                _ => None,
                            })
                            .unwrap()
                    };
                    let composer = get(p.panel, field.center());
                    let colors = p.over_wallpaper(style != 0 && unified_background);
                    let bubbles = model.timelines[&peer]
                        .rows
                        .iter()
                        .map(|msg| {
                            let center = frame
                                .shapes
                                .iter()
                                .find_map(|s| match &s.shape {
                                    Shape::Text(t) if t.galley.text() == msg.text => {
                                        Some(t.visual_bounding_rect().center())
                                    }
                                    _ => None,
                                })
                                .unwrap();
                            let tone = if msg.outgoing {
                                colors.outgoing
                            } else {
                                colors.incoming
                            };
                            let bubble = get(tone.fill, center);
                            assert_eq!(bubble.corner_radius, p.bubble_radius.into());
                            bubble
                        })
                        .collect::<Vec<_>>();
                    let size = (field, composer.rect, bubbles[0].rect, bubbles[1].rect);
                    assert_eq!(*geometry.get_or_insert(size), size);
                    let strokes = [composer.stroke, bubbles[0].stroke, bubbles[1].stroke];
                    if mode == Mode::Glass && glass_border {
                        assert!(strokes.iter().all(|s| s.width == 1.));
                        let alpha = strokes.map(|s| s.color.a());
                        assert_eq!(alpha, if dark { [28, 36, 70] } else { [110, 125, 120] });
                    } else {
                        assert!(strokes.iter().all(|s| s.width == 0.));
                    }
                    frame.drop_without_applying_deltas();
                }
            }
        }
        assert!(model.timelines[&peer].passive && model.commands.is_empty());
    }
}
