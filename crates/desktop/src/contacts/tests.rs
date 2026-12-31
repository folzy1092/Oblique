use super::*;
use crate::model::fixture;
use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use oblique_telegram::{AccountId, Command, Event as Telegram, Failure, Scope};

mod people;

struct Page {
    ctx: Context,
    m: Model,
    size: egui::Vec2,
    streamer: crate::streamer::Streamer,
}

impl Page {
    fn new() -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 20, 3);
        Self {
            ctx: Context::default(),
            m,
            size: vec2(520., 700.),
            streamer: Default::default(),
        }
    }

    /// Visible texts with their centers, and the choice made in this frame.
    fn frame(&mut self, events: Vec<Event>) -> (Vec<(String, Pos2)>, Option<Choice>) {
        let (out, choice) = self.output(events);
        let texts = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    crate::text_layout_bounds(&text).center(),
                )),
                _ => None,
            })
            .collect();
        (texts, choice)
    }

    fn output(&mut self, events: Vec<Event>) -> (egui::FullOutput, Option<Choice>) {
        let mut choice = None;
        let theme = crate::theme::Theme {
            streamer: self.streamer,
            ..Default::default()
        };
        let p = theme.palette(true);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(input, |ui| {
            // App::ui draws every page inside a scrolling card.
            ScrollArea::vertical().show(ui, |ui| {
                let layout = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(vec2(self.size.x - 34., 0.), layout, |ui| {
                    ui.set_width(self.size.x - 86.);
                    choice = show(ui, &mut self.m, p);
                });
            });
            window::show(ui.ctx(), &mut self.m, p);
        });
        out.textures_delta.clear();
        (out, choice)
    }

    fn answer(&mut self) {
        let commands = std::mem::take(&mut self.m.commands);
        let [Command::Contacts { request }] = commands[..] else {
            panic!("expected one contact request");
        };
        let contacts = fixture::contacts(&self.m);
        self.m
            .ingest(self.m.scope, Telegram::Contacts { request, contacts });
    }

    fn click(&mut self, at: Pos2) -> Option<Choice> {
        self.frame(vec![Event::PointerMoved(at)]);
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]).1
    }
}

fn at(texts: &[(String, Pos2)], text: &str) -> Pos2 {
    texts
        .iter()
        .find(|(found, _)| found == text)
        .unwrap_or_else(|| panic!("{text} is not visible"))
        .1
}

fn has(texts: &[(String, Pos2)], text: &str) -> bool {
    texts.iter().any(|(found, _)| found == text)
}

#[test]
fn every_contact_opens_and_an_unloaded_chat_is_requested_first() {
    let mut page = Page::new();
    let (texts, _) = page.frame(vec![]);
    assert!(has(&texts, "Загрузка…"));
    page.answer();
    page.frame(vec![]);
    let (texts, _) = page.frame(vec![]);
    // Every contact is on the screen at once, in order and without overlaps.
    let names = ["Анна Синтетическая", "Елена", "Кирилл", "Мария", UNNAMED];
    let lines = names.map(|name| at(&texts, name).y);
    assert!(
        lines.windows(2).all(|y| y[1] - y[0] > ROW - 15.),
        "{lines:?}"
    );
    assert!(!has(&texts, "Чат ещё не загружен"));
    for (name, id) in [("Елена", 2), (UNNAMED, 900_002), (names[0], 900_001)] {
        let Some(Choice::Open(peer)) = page.click(at(&texts, name)) else {
            panic!("{name} must open");
        };
        assert_eq!(peer, PeerId(id));
    }
    let peer = PeerId(900_001);
    // As App does with the choice.
    assert!(!page.m.open_contact(peer));
    let (texts, choice) = page.frame(vec![]);
    assert!(has(&texts, "Загрузка чата…") && choice.is_none());
    let Some(Command::PeerDialog { request, .. }) = page.m.commands.pop() else {
        panic!("the chat must be requested");
    };
    let dialog = fixture::contact_dialog(peer);
    page.m
        .ingest(page.m.scope, Telegram::PeerDialog { request, dialog });
    let (texts, choice) = page.frame(vec![]);
    assert!(matches!(choice, Some(Choice::Open(found)) if found == peer));
    assert!(!has(&texts, "Загрузка чата…"));
    // One answer opens the chat once.
    assert!(page.frame(vec![]).1.is_none());
    assert!(matches!(
        page.click(at(&texts, "Назад")),
        Some(Choice::Back)
    ));
    assert!(page.m.commands.is_empty());
    page.click(at(&texts, "Обновить"));
    page.answer();
}

#[test]
fn a_refusal_is_explained_and_retried_only_on_request() {
    let mut page = Page::new();
    page.frame(vec![]);
    let Some(Command::Contacts { request }) = page.m.commands.pop() else {
        panic!()
    };
    page.m.ingest(
        page.m.scope,
        Telegram::ContactsFailed {
            request,
            error: Failure::Timeout,
        },
    );
    page.frame(vec![]);
    let (texts, _) = page.frame(vec![]);
    assert!(has(&texts, &crate::errors::network(Failure::Timeout)));
    assert!(!has(&texts, "В этом аккаунте нет контактов."));
    assert!(page.m.commands.is_empty());
    page.click(at(&texts, "Повторить"));
    assert_eq!(page.m.commands.len(), 1);
}

#[test]
fn a_refused_chat_is_explained_and_only_a_click_asks_again() {
    let mut page = Page::new();
    page.frame(vec![]);
    page.answer();
    let peer = PeerId(900_001);
    page.m.open_contact(peer);
    let Some(Command::PeerDialog { request, .. }) = page.m.commands.pop() else {
        panic!()
    };
    let error = Failure::FloodWait(30);
    let event = Telegram::PeerDialogFailed { request, error };
    page.m.ingest(page.m.scope, event);
    page.frame(vec![]);
    let (texts, choice) = page.frame(vec![]);
    assert!(choice.is_none() && page.m.commands.is_empty());
    let reason = crate::errors::network(Failure::FloodWait(30));
    let shown = |text: &str| texts.iter().any(|(found, _)| found.contains(text));
    assert!(shown("Не удалось открыть чат.") && shown(&reason));
    // The list stays usable and the buttons stay on the screen.
    assert!(has(&texts, "Елена") && at(&texts, "Назад").y < 700.);
    let choice = page.click(at(&texts, "Повторить"));
    assert!(matches!(choice, Some(Choice::Open(again)) if again == peer));
}

/// The user has asked for a chat and then for a new list. Both requests.
fn both_requested(peer: PeerId) -> (Page, u64, u64) {
    let mut page = Page::new();
    page.frame(vec![]);
    page.answer();
    page.m.open_contact(peer);
    page.m.request_contacts();
    let commands = std::mem::take(&mut page.m.commands);
    let [
        Command::PeerDialog { request: chat, .. },
        Command::Contacts { request: list },
    ] = commands[..]
    else {
        panic!("expected both requests");
    };
    (page, chat, list)
}

#[test]
fn a_refused_chat_is_explained_in_every_state_of_the_list() {
    let peer = PeerId(900_001);
    let (mut page, request, list) = both_requested(peer);
    let scope = page.m.scope;
    let error = Failure::Denied;
    page.m
        .ingest(scope, Telegram::PeerDialogFailed { request, error });
    let explained = |page: &mut Page, state: State| {
        assert_eq!(page.m.contacts.state(), state);
        page.frame(vec![]);
        let (texts, choice) = page.frame(vec![]);
        assert!(choice.is_none());
        let reason = texts
            .iter()
            .find(|(text, _)| text.starts_with("Не удалось открыть чат."));
        let below = reason.unwrap_or_else(|| panic!("{state:?}")).1.y;
        // Its own button is the nearest one below the reason.
        let retry = texts
            .iter()
            .filter(|(text, at)| text == "Повторить" && at.y > below)
            .min_by(|a, b| a.1.y.total_cmp(&b.1.y));
        let choice = page.click(retry.unwrap().1);
        assert!(matches!(choice, Some(Choice::Open(again)) if again == peer));
    };
    explained(&mut page, State::Loading);
    page.m.ingest(
        scope,
        Telegram::ContactsFailed {
            request: list,
            error,
        },
    );
    explained(&mut page, State::Failed(error));
    page.m.request_contacts();
    let Some(Command::Contacts { request }) = page.m.commands.pop() else {
        panic!()
    };
    let contacts = vec![];
    page.m
        .ingest(scope, Telegram::Contacts { request, contacts });
    assert_eq!(page.m.contacts.total(), 0);
    explained(&mut page, State::Ready);
}

#[test]
fn a_chat_opens_even_if_it_arrives_while_the_list_is_loading() {
    let peer = PeerId(900_001);
    let (mut page, request, _) = both_requested(peer);
    let dialog = fixture::contact_dialog(peer);
    page.m
        .ingest(page.m.scope, Telegram::PeerDialog { request, dialog });
    assert_eq!(page.m.contacts.state(), State::Loading);
    let (_, choice) = page.frame(vec![]);
    assert!(matches!(choice, Some(Choice::Open(found)) if found == peer));
}
