// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_telegram::{Message, TextKind};

fn row(peer: PeerId, n: i32) -> Message {
    Message {
        byline: Default::default(),
        peer,
        id: MessageId(n),
        text: if n == 9 {
            "Материал https://example.invalid/article".into()
        } else {
            format!("Строка {n}")
        },
        text_kind: TextKind::Other,
        outgoing: false,
        date: 1_750_000_000 + n,
        edited: false,
        document: None,
        extra: Default::default(),
    }
}

fn history(m: &mut Model, peer: PeerId) {
    let mut group = forum();
    group.protected = false;
    m.ingest(
        m.scope,
        Network::Groups(vec![(peer, GroupInfo::Active(group).into())]),
    );
    crate::model::fixture::history(m, peer, None, (1..=140).map(|n| row(peer, n)).collect());
}

fn click(ctx: &Context, m: &mut Model, s: &mut Settings, size: Vec2, label: &str) -> FullOutput {
    draw(ctx, m, s, size, vec![]);
    let output = draw(ctx, m, s, size, vec![]);
    let pos = position(&output, label).unwrap_or_else(|| panic!("Missing {label}"));
    for pressed in [true, false] {
        let out = draw(
            ctx,
            m,
            s,
            size,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert!(
            !out.platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::OutputCommand::OpenUrl(_)))
        );
    }
    draw(ctx, m, s, size, vec![])
}

#[test]
fn shared_links_jump_passively_in_docked_compact_and_secondary_profiles() {
    for (split, modal, size) in [
        (false, false, vec2(1440., 960.)),
        (false, true, vec2(460., 760.)),
        (true, true, vec2(1440., 960.)),
    ] {
        let ctx = Context::default();
        let mut s = Settings::default();
        let mut m = model(split);
        let peer = if split { SECOND } else { FIRST };
        history(&mut m, peer);
        if modal {
            m.details = Some((peer, egui::Id::unique("opener")));
        }
        click(&ctx, &mut m, &mut s, size, "Ссылки");
        let out = click(&ctx, &mut m, &mut s, size, "example.invalid");
        assert!(position(&out, "Материал https://example.invalid/article").is_some());
        assert_eq!(m.timelines[&peer].anchor.map(|a| a.0), Some(MessageId(9)));
        assert!(m.details.is_none() && s.profile);
        assert!(m.timelines.values().all(|t| t.passive));
        assert_eq!(
            (m.primary, m.secondary),
            (Some(FIRST), split.then_some(SECOND))
        );
        if split {
            assert!(m.timelines[&FIRST].anchor.is_none());
        }
    }
}

#[test]
fn shared_links_follow_edits_deletes_restrictions_and_scope_changes() {
    let ctx = Context::default();
    let mut m = model(false);
    let mut s = Settings::default();
    let size = vec2(1440., 960.);
    history(&mut m, FIRST);
    let visible = |out: &FullOutput| position(out, "example.invalid").is_some();
    assert!(visible(&click(&ctx, &mut m, &mut s, size, "Ссылки")));
    let mut edit = row(FIRST, 9);
    edit.text = "Новая версия".into();
    m.ingest(m.scope, Network::Message(edit));
    assert!(!visible(&draw(&ctx, &mut m, &mut s, size, vec![])));
    m.ingest(m.scope, Network::Message(row(FIRST, 9)));
    assert!(visible(&draw(&ctx, &mut m, &mut s, size, vec![])));
    m.ingest(
        m.scope,
        Network::Deleted {
            peer: Some(FIRST),
            ids: vec![MessageId(9)],
        },
    );
    assert!(!visible(&draw(&ctx, &mut m, &mut s, size, vec![])));
    m.ingest(m.scope, Network::Message(row(FIRST, 9)));
    assert!(visible(&draw(&ctx, &mut m, &mut s, size, vec![])));
    m.scope.generation += 1;
    assert!(!visible(&draw(&ctx, &mut m, &mut s, size, vec![])));
    assert!(visible(&click(&ctx, &mut m, &mut s, size, "Ссылки")));
    m.ingest(
        m.scope,
        Network::Groups(vec![(FIRST, GroupInfo::Active(forum()).into())]),
    );
    let out = draw(&ctx, &mut m, &mut s, size, vec![]);
    assert!(!visible(&out) && position(&out, "Ссылки").is_none());
}

#[cfg(feature = "lab")]
#[test]
fn shared_links_do_not_name_a_site_below_a_spoiler() {
    use oblique_telegram::{Mark, Marks, Style};
    let ctx = Context::default();
    let mut m = model(false);
    let mut s = Settings::default();
    let size = vec2(1440., 960.);
    history(&mut m, FIRST);
    let mut hidden = row(FIRST, 9);
    let start = hidden.text.find("https").unwrap();
    let cover = Mark::lab(start..hidden.text.len(), Style::Spoiler);
    hidden.extra.marks = Marks::lab(vec![cover]);
    m.ingest(m.scope, Network::Message(hidden));
    let out = click(&ctx, &mut m, &mut s, size, "Ссылки");
    assert!(position(&out, "example.invalid").is_none());
}

#[test]
fn shared_links_pick_up_a_new_domain_in_an_old_non_matching_row() {
    let ctx = Context::default();
    let mut m = model(false);
    let mut s = Settings::default();
    let size = vec2(1440., 960.);
    history(&mut m, FIRST);
    let out = click(&ctx, &mut m, &mut s, size, "Ссылки");
    assert!(position(&out, "example.invalid").is_some());
    assert!(position(&out, "new.invalid").is_none());
    let mut edit = row(FIRST, 23);
    edit.edited = true;
    edit.text = "См. https://new.invalid/path?q=1".into();
    m.ingest(m.scope, Network::Message(edit));
    let out = draw(&ctx, &mut m, &mut s, size, vec![]);
    let old = position(&out, "example.invalid").unwrap();
    let new = position(&out, "new.invalid").unwrap();
    assert!(new.y < old.y);
    click(&ctx, &mut m, &mut s, size, "new.invalid");
    assert_eq!(m.timelines[&FIRST].anchor.map(|a| a.0), Some(MessageId(23)));
    assert!(m.timelines[&FIRST].passive);
}

#[test]
fn shared_files_require_a_real_document_and_links_wait_for_loading() {
    let ctx = Context::default();
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    let mut s = Settings::default();
    let size = vec2(1440., 960.);
    let peer = PeerId(1);
    crate::model::fixture::load(&mut m, 1, 140);
    m.timelines.get_mut(&peer).unwrap().passive = true;
    let mut text = row(peer, 9);
    text.text = "notes.txt https://example.invalid".into();
    m.ingest(m.scope, Network::Message(text));
    let out = click(&ctx, &mut m, &mut s, size, "Файлы");
    assert!(position(&out, "Нет доступных файлов").is_some());
    assert!(m.save_document.is_none());
    click(&ctx, &mut m, &mut s, size, "Ссылки");
    m.timelines.get_mut(&peer).unwrap().loading = true;
    click(&ctx, &mut m, &mut s, size, "example.invalid");
    let t = &m.timelines[&peer];
    assert_ne!(t.anchor.map(|a| a.0), Some(MessageId(9)));
    assert!(t.passive && m.save_document.is_none());
}
