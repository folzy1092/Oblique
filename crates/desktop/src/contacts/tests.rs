use super::*;
use crate::model::fixture;
use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use oblique_telegram::{AccountId, Command, Event as Telegram, Failure, Scope};

struct Page {
    ctx: Context,
    m: Model,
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
        }
    }

    /// Visible texts with their centers, and the choice made in this frame.
    fn frame(&mut self, events: Vec<Event>) -> (Vec<(String, Pos2)>, Option<Choice>) {
        let mut choice = None;
        let p = crate::theme::Theme::default().palette(true);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 700.))),
            events,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(input, |ui| {
            // App::ui draws every page inside a scrolling card.
            ScrollArea::vertical().show(ui, |ui| {
                let layout = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(vec2(486., 0.), layout, |ui| {
                    ui.set_width(434.);
                    choice = show(ui, &mut self.m, p);
                });
            });
        });
        out.textures_delta.clear();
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
fn a_loaded_contact_opens_and_an_unknown_chat_only_explains_itself() {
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
    assert!(has(&texts, "Чат ещё не загружен"));
    assert!(page.click(at(&texts, "Анна Синтетическая")).is_none());
    assert!(page.click(at(&texts, UNNAMED)).is_none());
    let Some(Choice::Open(peer)) = page.click(at(&texts, "Елена")) else {
        panic!("a loaded contact must open");
    };
    assert_eq!(peer, PeerId(2));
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
