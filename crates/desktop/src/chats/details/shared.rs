// SPDX-License-Identifier: GPL-3.0-or-later
//! Local counterparts of the File and Link buttons in MawGram's
//! info_profile_shared_media_classic.cpp. A result only locates a row.
use super::{Glyph, Model, Palette, PeerId, card, egui, icon};
use crate::{
    chats::{active_window, content, may_copy, show_row},
    model::Timeline,
};
use egui::{Button, Id, RichText, TextEdit, Ui};
use oblique_telegram::{Message, MessageId, TextKind};
use regex::Regex;
use std::{
    hash::{BuildHasher, RandomState},
    sync::LazyLock,
};
use zeroize::Zeroizing;

const PAGE: usize = 5;
const ROW_BUDGET: usize = 512;
const TEXT_BUDGET: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    File,
    Link,
}

// Only display a host, never a path, query or login. No URL is resolved,
// fetched, sent to the browser or handed to a deep-link handler.
fn matches_filter(label: &str, query: &str) -> bool {
    query.is_empty() || label.to_lowercase().contains(query)
}

fn host<'a>(text: &'a str, query: &str) -> Option<&'a str> {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:https?://|www\.|t\.me/)[^\s<>]+").expect("web link")
    });
    URL.find_iter(text).find_map(|m| {
        let url = m.as_str();
        let authority = if url.as_bytes()[0].eq_ignore_ascii_case(&b'h') {
            url.split_once("://")?.1
        } else {
            url
        };
        let name = authority
            .split(['/', '?', '#'])
            .next()?
            .trim_end_matches(['.', ',', ')', '!', '»']);
        let name = match name.split_once(':') {
            Some((name, port)) if port.parse::<u16>().is_ok() => name,
            Some(_) => return None,
            None => name,
        };
        (name.len() <= 253
            && name.contains('.')
            && name.split('.').all(|part| {
                !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '-')
            })
            && matches_filter(name, query))
        .then_some(name)
    })
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::File => "Файлы",
            Self::Link => "Ссылки",
        }
    }

    fn label<'a>(self, peer: PeerId, row: &'a Message, query: &str) -> Option<&'a str> {
        if row.peer != peer
            || row.id.0 <= 0
            || row.text_kind == TextKind::Acknowledged
            || !content::free(row)
        {
            return None;
        }
        match self {
            Self::File => row
                .document
                .as_ref()
                .filter(|file| peer.0 > 0 && file.message() == (peer, row.id))
                .map(|file| file.name())
                .filter(|name| matches_filter(name, query)),
            Self::Link => {
                // Not one below a closed spoiler.
                let shown = row.uncovered();
                let name = host(&shown, query)?;
                let start = row.text.find(name)?;
                row.text.get(start..start + name.len())
            }
        }
    }
}

fn lookup(t: &Timeline, id: MessageId) -> Option<&Message> {
    t.rows
        .binary_search_by_key(&id.0, |row| row.id.0)
        .ok()
        .map(|i| &t.rows[i])
}

// Hits hold only row IDs. Re-read all visible labels from the live timeline
// so an edit, deletion or a revoked document never leaves a cached preview.
#[derive(Clone)]
struct Page {
    owner: Id,
    kind: Kind,
    query: Zeroizing<String>,
    revisions: RandomState,
    previous: Vec<MessageId>,
    before: Option<MessageId>,
    hits: Vec<MessageId>,
    done: bool,
    bounds: (Option<MessageId>, Option<MessageId>),
    revision: u64,
}

impl Page {
    fn new(owner: Id, kind: Kind, t: &Timeline) -> Self {
        Self {
            owner,
            kind,
            query: Zeroizing::default(),
            revisions: RandomState::new(),
            previous: vec![],
            before: None,
            hits: Vec::with_capacity(PAGE + 1),
            done: false,
            bounds: Self::bounds(t),
            revision: t.shared_revision,
        }
    }

    fn bounds(t: &Timeline) -> (Option<MessageId>, Option<MessageId>) {
        (t.rows.front().map(|r| r.id), t.rows.back().map(|r| r.id))
    }

    fn reset(&mut self, t: &Timeline) {
        self.before = self.previous.last().copied();
        self.hits.clear();
        self.done = false;
        self.bounds = Self::bounds(t);
        self.revision = t.shared_revision;
    }

    fn filter(&mut self, ui: &mut Ui, p: Palette, t: &Timeline) {
        let id = self.owner.with(("filter", self.kind));
        let hint = match self.kind {
            Kind::File => "Поиск по имени файла",
            Kind::Link => "Поиск по домену",
        };
        let changed = ui
            .horizontal(|ui| {
                let mut field = TextEdit::singleline(&mut *self.query)
                    .id(id)
                    .hint_text(hint)
                    .char_limit(253)
                    .desired_width((ui.available_width() - 52.).max(60.))
                    .show(ui);
                field.state.clear_undoer();
                field.state.store(ui.ctx(), id);
                let response = field.response.response.accessible_name(hint);
                if !self.query.is_empty()
                    && icon(ui, Glyph::Close, "Сбросить фильтр", false, p).clicked()
                {
                    self.query = Zeroizing::default();
                    response.request_focus();
                    return true;
                }
                response.changed()
            })
            .inner;
        if changed {
            self.previous.clear();
            self.reset(t);
        }
    }

    fn scan(&mut self, t: &Timeline, peer: PeerId, query: &str) {
        let bounds = Self::bounds(t);
        // An edit can turn a previously skipped row into a match without
        // moving either end. Keep the current filter and page boundary.
        if self.revision != t.shared_revision
            || self.bounds.0 != bounds.0
            || (self.previous.is_empty() && self.bounds.1 != bounds.1)
            || self.hits.iter().any(|&id| {
                lookup(t, id)
                    .and_then(|row| self.kind.label(peer, row, query))
                    .is_none()
            })
        {
            self.reset(t);
        }
        if self.done {
            return;
        }

        // Scan only on demand, in bounded slices even for 100k sparse rows.
        // One lookahead hit tells us whether an older page really exists.
        let end = self
            .before
            .map_or(t.rows.len(), |id| t.rows.partition_point(|r| r.id.0 < id.0));
        let mut bytes = 0;
        for i in (0..end).rev().take(ROW_BUDGET) {
            let row = &t.rows[i];
            self.before = Some(row.id);
            if self.kind.label(peer, row, query).is_some() {
                self.hits.push(row.id);
            }
            if self.hits.len() > PAGE || i == 0 {
                self.done = true;
                return;
            }
            if self.kind == Kind::Link {
                bytes += row.text.len();
                if bytes >= TEXT_BUDGET {
                    return;
                }
            }
        }
        self.done = end == 0;
    }
}

pub(crate) fn dismiss(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Option<Page>>(Id::unique("details-shared")));
}

pub(super) fn show(ui: &mut Ui, m: &Model, p: Palette, peer: PeerId) -> Option<MessageId> {
    // At most one profile is displayed. Take its state instead of cloning
    // the stack of page boundaries on each animation frame.
    let key = Id::unique("details-shared");
    let owner = key.with((m.scope, peer));
    let mut page = ui
        .data_mut(|d| d.remove_temp::<Option<Page>>(key))
        .flatten()
        .filter(|page| page.owner == owner);
    let t = m.timelines.get(&peer)?;
    if !may_copy(m, peer) || t.rows.is_empty() {
        return None;
    }
    let mut jump = None;
    card(ui, p, |ui| {
        ui.strong("В загруженной истории");
        ui.horizontal_wrapped(|ui| {
            for kind in [Kind::File, Kind::Link] {
                if kind == Kind::File && peer.0 <= 0 {
                    continue;
                }
                let active = page.as_ref().is_some_and(|page| page.kind == kind);
                if ui.selectable_label(active, kind.title()).clicked() {
                    page = (!active).then(|| Page::new(owner, kind, t));
                }
            }
        });
        let Some(page) = &mut page else { return };
        ui.separator();
        page.filter(ui, p, t);
        let query = Zeroizing::new(page.query.trim().to_lowercase());
        page.scan(t, peer, &query);
        if page.hits.is_empty() && page.done {
            let empty = match (page.kind, query.is_empty()) {
                (_, false) => "Нет совпадений",
                (Kind::File, true) => "Нет доступных файлов",
                (Kind::Link, true) => "Нет сообщений с веб-ссылками",
            };
            ui.colored_label(p.muted, empty);
        }
        if !page.hits.is_empty() {
            ui.label(RichText::new("Перейти к сообщению").small().color(p.muted));
        }
        for &id in page.hits.iter().take(PAGE) {
            let Some(row) = lookup(t, id) else { continue };
            let Some(label) = page.kind.label(peer, row, &query) else {
                continue;
            };
            // A changed target between press and release cancels the gesture.
            // Never put a filename or host into egui's debug widget IDs.
            let revision = page.revisions.hash_one(label);
            ui.push_id((owner, page.kind, id, revision), |ui| {
                let button = Button::new(RichText::new(label).color(p.text))
                    .min_size(egui::vec2(ui.available_width(), 28.))
                    .truncate()
                    .fill(p.panel);
                let result = ui
                    .add_enabled(!t.loading, button)
                    .on_disabled_hover_text("Дождитесь загрузки истории")
                    .on_hover_text("Перейти к сообщению");
                if result.clicked() {
                    jump = Some(id);
                }
                ui.horizontal_wrapped(|ui| {
                    if row.date > 0
                        && let Ok(stamp) = jiff::Timestamp::from_second(row.date.into())
                    {
                        let date = stamp
                            .to_zoned(jiff::tz::TimeZone::system())
                            .strftime("%d.%m.%Y, %H:%M")
                            .to_string();
                        ui.label(RichText::new(date).small().color(p.muted));
                    }
                    let hint = match page.kind {
                        Kind::File => "Копировать имя файла",
                        Kind::Link => "Копировать домен",
                    };
                    let eligible = !t.loading
                        && m.change.is_none()
                        && m.guard.pending.is_none()
                        && !m.split_pick
                        && ui.input(active_window)
                        && may_copy(m, peer);
                    if ui
                        .add_enabled(eligible, Button::new("Копировать").small())
                        .accessible_name(hint)
                        .on_hover_text(hint)
                        .clicked()
                        && eligible
                    {
                        ui.ctx().copy_text(label.to_owned());
                    }
                });
            });
        }
        if !page.done {
            ui.spinner();
        }
        ui.horizontal_wrapped(|ui| {
            if !page.previous.is_empty() && ui.small_button("Новее").clicked() {
                page.previous.pop();
                page.reset(t);
            }
            if page.hits.len() > PAGE && ui.small_button("Ранее").clicked() {
                page.previous.push(page.hits[PAGE - 1]);
                page.reset(t);
            }
            if ui.small_button("Обновить").clicked() {
                page.previous.clear();
                page.reset(t);
            }
        });
        if !page.done {
            ui.ctx().request_repaint();
        }
    });
    if page.is_some() {
        ui.data_mut(|d| d.insert_temp(key, page));
    }
    jump
}

/// Server history is a separate explicit surface. The local loaded-history
/// card above remains unchanged. No fetching on render, no URL or file open.
pub(super) fn server(ui: &mut Ui, m: &mut Model, p: Palette, peer: PeerId) {
    use oblique_telegram::shared_history::{Error, Kind as ServerKind, Status};
    let hide = p
        .streamer
        .elsewhere(peer, m.dialog(peer).and_then(|d| d.group.as_deref()));
    let allowed = !hide.name
        && !hide.text
        && peer.0 > 0
        && may_copy(m, peer)
        && m.dialog(peer).is_some_and(|d| d.group.is_none())
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.forward.is_none()
        && m.shot.is_none()
        && m.save_document.is_none()
        && m.poll.is_none()
        && !m.global_search.is_open()
        && !m.split_pick
        && ui.input(crate::chats::shared_history_input_allowed);
    m.shared_history_visible(peer, allowed);
    if !allowed {
        return;
    }
    let display = m.shared_history_display(peer);
    card(ui, p, |ui| {
        ui.strong("История на сервере");
        ui.label(
            RichText::new("Только доступные файлы и домены, по запросу")
                .small()
                .color(p.muted),
        );
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            for (kind, title) in [
                (ServerKind::File, "Файлы на сервере"),
                (ServerKind::Link, "Ссылки на сервере"),
            ] {
                let selected = display.as_ref().is_some_and(|d| d.kind == kind);
                if ui.selectable_label(selected, title).clicked() {
                    changed = true;
                    if selected {
                        m.shared_history_cancel();
                    } else {
                        m.shared_history_start(peer, kind);
                    }
                }
            }
        });
        if changed {
            return;
        }
        let Some(display) = display else {
            return;
        };
        ui.separator();
        if let Some(target) = display.target {
            ui.label(
                RichText::new("Контекст сообщения · только имена и домены")
                    .small()
                    .color(p.muted),
            );
            for (id, label) in &display.rows {
                let label =
                    RichText::new(label).color(if *id == target { p.text } else { p.muted });
                ui.label(if *id == target { label.strong() } else { label });
            }
            if ui.small_button("Запросить историю заново").clicked() {
                m.shared_history_back(peer);
            }
            return;
        }
        if display.opening {
            ui.spinner();
            ui.label("Проверяем сообщение…");
        }
        match display.status {
            Status::Loading => {
                ui.spinner();
                ui.label("Загружаем страницу…");
            }
            Status::Empty => {
                ui.colored_label(p.muted, "Нет результатов на сервере");
            }
            Status::End => {
                ui.colored_label(p.muted, "Достигнут конец истории");
            }
            Status::NoVisible { .. } => {
                ui.colored_label(p.muted, "На этой странице нет доступных результатов");
            }
            Status::Failed(Error::Limit) => {
                ui.colored_label(
                    p.muted,
                    "Достигнут предел проверки. Откройте историю заново.",
                );
            }
            Status::Failed(_) => {
                ui.colored_label(p.muted, "Не удалось проверить страницу");
            }
            _ => {}
        }
        for (id, label) in display.rows {
            // ID and the panel scope identify the widget, never the label.
            ui.push_id(
                (peer, display.revision, id, display.kind == ServerKind::File),
                |ui| {
                    if ui
                        .add_enabled(
                            !display.opening,
                            Button::new(RichText::new(&label).color(p.text))
                                .min_size(egui::vec2(ui.available_width(), 28.))
                                .truncate()
                                .fill(p.panel),
                        )
                        .on_hover_text("Проверить и открыть контекст сообщения")
                        .clicked()
                    {
                        m.shared_history_open(peer, id);
                    }
                },
            );
        }
        ui.horizontal_wrapped(|ui| {
            let more = matches!(
                display.status,
                Status::Results { more: true } | Status::NoVisible { more: true }
            );
            if !display.opening && more && ui.small_button("Ранее").clicked() {
                m.shared_history_next(peer);
            }
            if !display.opening
                && matches!(display.status, Status::Failed(error) if error != Error::Limit)
                && ui.small_button("Повторить").clicked()
            {
                m.shared_history_next(peer);
            }
            if ui.small_button("Закрыть").clicked() {
                m.shared_history_cancel();
            }
        });
    });
}

pub(super) fn jump(ctx: &egui::Context, m: &mut Model, peer: PeerId, id: MessageId) {
    if !may_copy(m, peer) || id.0 <= 0 {
        return;
    }
    let Some(t) = m.timelines.get_mut(&peer) else {
        return;
    };
    if t.loading || lookup(t, id).is_none_or(|row| row.peer != peer || !content::free(row)) {
        return;
    }
    // Leave the other pane, focused composer, outbox and read cursor alone.
    show_row(ctx, t, m.scope, peer, id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_labels_omit_paths_queries_and_credentials() {
        assert_eq!(
            host("See HTTPS://Example.invalid:443/a?q=1", ""),
            Some("Example.invalid")
        );
        assert_eq!(
            host("www.example.invalid.", ""),
            Some("www.example.invalid")
        );
        assert_eq!(host("t.me/example", ""), Some("t.me"));
        for text in [
            "file:///tmp/foo",
            "tg://open",
            "https://name:pw@example.invalid",
            "nohttps://example.invalid",
        ] {
            assert_eq!(host(text, ""), None);
        }
    }

    #[test]
    fn a_protected_row_gives_neither_its_link_nor_its_file() {
        let peer = PeerId(17);
        let mut row = Message {
            byline: Default::default(),
            peer,
            id: MessageId(3),
            text: "https://example.invalid/a".into(),
            text_kind: TextKind::Other,
            outgoing: false,
            date: 1,
            edited: false,
            document: None,
            extra: Default::default(),
        };
        #[cfg(feature = "lab")]
        {
            let file = oblique_telegram::Document::lab_png(peer, row.id, 9);
            row.document = Some(file);
        }
        let labels = |row: &Message| {
            [Kind::Link, Kind::File].map(|kind| kind.label(peer, row, "").is_some())
        };
        assert_eq!(labels(&row), [true, cfg!(feature = "lab")]);
        row.extra.protected = true;
        assert_eq!(labels(&row), [false, false]);
    }

    #[test]
    fn edits_restart_a_sparse_filtered_scan_in_bounded_slices_only_once() {
        let peer = PeerId(17);
        let mut t = Timeline::default();
        let count = (ROW_BUDGET * 2 + 7) as i32;
        let row = |id, text: &str| Message {
            byline: Default::default(),
            peer,
            id: MessageId(id),
            text: text.into(),
            text_kind: TextKind::Other,
            outgoing: false,
            date: 1,
            edited: false,
            document: None,
            extra: Default::default(),
        };
        t.page(peer, (1..=count).map(|id| row(id, "text")).collect());
        let mut page = Page::new(Id::unique("filtered"), Kind::Link, &t);
        page.previous.push(MessageId(count));
        page.reset(&t);
        for _ in 0..3 {
            page.scan(&t, peer, "match");
        }
        assert!(page.done && page.hits.is_empty());
        t.upsert(row(count, "https://match.invalid/newer-page"));
        t.upsert(row(6, "https://other.invalid"));
        t.upsert(row(4, "https://match.invalid"));
        for step in 1..=2 {
            page.scan(&t, peer, "match");
            assert!(!page.done && page.hits.is_empty());
            assert_eq!(
                page.before,
                Some(MessageId(count - step * ROW_BUDGET as i32))
            );
        }
        for _ in 0..3 {
            page.scan(&t, peer, "match");
            assert!(page.done);
            assert_eq!(page.hits, [MessageId(4)]);
        }
    }

    #[test]
    fn bounded_scan_pages_newest_first_and_filters_mismatched_and_pending_rows() {
        let peer = PeerId(17);
        let mut t = Timeline::default();
        for n in 1..=ROW_BUDGET + 17 {
            t.upsert(Message {
                byline: Default::default(),
                peer: if n == 10 { PeerId(81) } else { peer },
                id: MessageId(n as i32),
                text: if n <= 11 {
                    "https://example.invalid".into()
                } else {
                    "text".into()
                },
                text_kind: if n == 11 {
                    TextKind::Acknowledged
                } else {
                    TextKind::Other
                },
                outgoing: false,
                date: 1,
                edited: false,
                document: None,
                extra: Default::default(),
            });
        }
        let mut page = Page::new(Id::unique("test"), Kind::Link, &t);
        page.scan(&t, peer, "");
        assert!(!page.done && page.hits.is_empty());
        page.scan(&t, peer, "");
        assert!(page.done);
        assert_eq!(
            page.hits.iter().map(|id| id.0).collect::<Vec<_>>(),
            [9, 8, 7, 6, 5, 4]
        );
        page.previous.push(page.hits[PAGE - 1]);
        page.reset(&t);
        page.scan(&t, peer, "");
        assert_eq!(
            page.hits.iter().map(|id| id.0).collect::<Vec<_>>(),
            [4, 3, 2, 1]
        );
        let mut files = Page::new(page.owner, Kind::File, &t);
        files.scan(&t, peer, "");
        files.scan(&t, peer, "");
        assert!(files.done && files.hits.is_empty());
    }
    #[cfg(feature = "lab")]
    #[test]
    fn streamer_cancels_visible_and_pending_shared_page_before_paint_and_ax() {
        use oblique_telegram::{AccountId, Event, Scope, shared_history as sh};
        let scope = Scope {
            account: AccountId(2),
            generation: 3,
        };
        let peer = PeerId(1);
        let mut m = Model::new(scope);
        crate::model::fixture::load(&mut m, 3, 5);
        m.commands.clear();
        m.shared_history_start(peer, sh::Kind::Link);
        let Some(oblique_telegram::Command::SharedHistory {
            id,
            ref request,
            ref ticket,
        }) = m.commands.pop()
        else {
            panic!("explicit request");
        };
        let request = request.clone();
        let ticket = ticket.clone();
        m.ingest(
            scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&request)),
            },
        );
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |m: &mut Model, enabled: bool| {
            let mut theme = crate::theme::Theme::default();
            if enabled {
                theme.streamer = 3u32.into();
            }
            let p = theme.palette(false);
            let out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900., 800.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    m.shared_history_streamer(p.streamer);
                    server(ui, m, p, peer);
                },
            );
            let painted = out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("example.test")),
            );
            let spoken = out
                .platform_output
                .accesskit_update
                .as_ref()
                .is_some_and(|tree| {
                    tree.nodes.iter().any(|(_, n)| {
                        [n.label(), n.value(), n.description()]
                            .into_iter()
                            .flatten()
                            .any(|s| s.contains("example.test"))
                    })
                });
            out.drop_without_applying_deltas();
            (painted, spoken)
        };
        assert_eq!(draw(&mut m, false), (true, true));
        assert_eq!(draw(&mut m, true), (false, false));
        assert!(m.shared_history_display(peer).is_none());
        assert_eq!(ticket.strong_count(), 0);
        m.ingest(
            scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&request)),
            },
        );
        assert!(m.shared_history_display(peer).is_none());
        assert!(m.commands.is_empty());
    }
}
