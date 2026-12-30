use super::*;
use tg::{Event as Telegram, MessageId, PeerId};

fn lab(temp: &tempfile::TempDir, viewport: Vec2) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("contacts"), true);
    lab.viewport = viewport;
    lab.app.model.notice = None;
    lab
}

/// Open the page with this many contacts, whose chats are mostly loaded.
fn fill(lab: &mut Lab, count: i64) {
    fill_from(lab, 1, count);
}

fn fill_from(lab: &mut Lab, first: i64, count: i64) {
    lab.app.go(Page::Contacts);
    // Taken before App::submit answers it with the five fixture contacts.
    lab.app.model.open_contacts();
    let Some(Command::Contacts { request }) = lab.app.model.commands.pop() else {
        panic!("no contact request")
    };
    let contacts = (1..=count)
        .map(|i| tg::Contact {
            peer: PeerId(first + i - 1),
            name: format!("Имя {i:03}"),
        })
        .collect();
    let scope = lab.app.model.scope;
    lab.app
        .model
        .ingest(scope, Telegram::Contacts { request, contacts });
    lab.draw(vec![]);
    lab.draw(vec![]);
}

/// Texts which are really visible, not cut off by a scrolling area.
fn visible(out: &egui::FullOutput) -> Vec<String> {
    let inside =
        |clip: Rect, text: Rect| clip.top() <= text.top() && text.bottom() <= clip.bottom();
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if inside(s.clip_rect, crate::text_layout_bounds(t)) => {
                Some(t.galley.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_rail_button_leads_to_a_contact_and_its_chat() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.ctx.enable_accesskit();
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    let (_, button) = nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Контакты"))
        .unwrap();
    let at = button.bounds().unwrap();
    let pos = Pos2::new(
        (at.x0 + at.x1) as f32 / 2. / lab.ctx.pixels_per_point(),
        (at.y0 + at.y1) as f32 / 2. / lab.ctx.pixels_per_point(),
    );
    let press = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    lab.draw(vec![Event::PointerMoved(pos), press(true)]);
    lab.draw(vec![press(false)]);
    assert!(lab.app.page == Page::Contacts);
    lab.click("Елена");
    assert!(lab.app.page == Page::Chats);
    assert_eq!(lab.app.model.primary, Some(PeerId(2)));
}

#[test]
fn title_and_buttons_stay_visible_in_every_window() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(900., 700.));
    fill(&mut lab, 200);
    for size in [
        vec2(420., 480.),
        vec2(900., 700.),
        vec2(1600., 1000.),
        vec2(2560., 1440.),
    ] {
        lab.viewport = size;
        lab.draw(vec![]);
        lab.draw(vec![]);
        let texts = visible(&lab.draw(vec![]));
        for label in ["Контакты", "Назад", "Обновить", "Имя 001"] {
            assert!(texts.iter().any(|t| t == label), "{label} at {size:?}");
        }
    }
}

#[test]
fn tab_reaches_contacts_below_the_visible_part() {
    // The second list has no loaded chats, so none of its rows can be opened.
    for first in [1, 100_000] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp, vec2(900., 700.));
        fill_from(&mut lab, first, 200);
        for _ in 0..40 {
            lab.draw(vec![Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }]);
            lab.draw(vec![]);
        }
        let texts = visible(&lab.draw(vec![]));
        assert!(
            texts
                .iter()
                .any(|t| t.as_str() > "Имя 030" && t.starts_with("Имя")),
            "from {first}"
        );
    }
}

#[test]
fn settings_saved_before_the_page_still_export_after_a_mawgram_import() {
    use oblique_migration::{MawGramVersion, preview_mawgram};
    let temp = tempfile::tempdir().unwrap();
    let folder = crate::lab_dir(&temp).unwrap().join("tdata");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("extera.json"), br#"{"maw_glass":true}"#).unwrap();
    let plan = preview_mawgram(&folder, MawGramVersion::V0_7_0).unwrap();
    let mut current = Settings::default();
    current.restore_import(Some(plan.profile()));
    let mut old = serde_json::to_value(&current).unwrap();
    for list in ["main", "bottom"] {
        let items = old["theme"]["navigation"][list].as_array_mut().unwrap();
        items.retain(|item| item != "Contacts");
        items.resize(6, serde_json::Value::Null);
    }
    let old: Settings = serde_json::from_value(old).unwrap();
    assert!(!old.theme.navigation.lists_contacts());
    let file = old.appearance_profile(Some(plan.profile())).unwrap();
    let mut reopened = Settings::default();
    reopened.restore_import(Some(&file));
    assert!(reopened.theme.navigation.lists_contacts());
}

// The path through the offline stand, without a worker or a network.
const FAR: PeerId = PeerId(900_001);
const NAMELESS: PeerId = PeerId(900_002);

#[test]
fn a_contact_outside_the_list_opens_from_the_stand() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.click("Анна Синтетическая");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    let m = &lab.app.model;
    assert_eq!(m.primary, Some(FAR));
    assert_eq!(m.timelines[&FAR].rows.len(), 35);
    assert_eq!(m.dialogs[m.filtered[m.filtered.len() - 1]].peer, FAR);
}

#[test]
fn the_first_message_to_a_contact_is_written_in_an_empty_chat() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.click("Контакт без имени");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    let texts = visible(&lab.draw(vec![]));
    let empty = "Нет доступных текстовых сообщений";
    assert!(texts.iter().any(|t| t == empty));
    let m = &mut lab.app.model;
    assert_eq!(m.primary, Some(NAMELESS));
    assert!(m.timelines[&NAMELESS].rows.is_empty());
    m.drafts.insert(NAMELESS.0, "Привет".into());
    m.request_send(NAMELESS);
    lab.draw(vec![]);
    let m = &lab.app.model;
    let rows = &m.timelines[&NAMELESS].rows;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].outgoing && rows[0].text == "Привет");
    assert_ne!(m.dialog(NAMELESS).unwrap().top_message, MessageId(0));
}

#[test]
fn leaving_the_page_cancels_the_choice() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    // The answer arrives in the same frame in which the page is left.
    assert!(!lab.app.model.open_contact(FAR));
    for command in std::mem::take(&mut lab.app.model.commands) {
        lab.app.submit(command);
    }
    lab.app.go(Page::Settings);
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Contacts);
    assert_ne!(lab.app.model.primary, Some(FAR));
}
