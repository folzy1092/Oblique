use super::*;
use crate::{chats, model::fixture, profile::Settings};
use eframe::egui::{Event as Input, Modifiers};
use oblique_telegram::{AccountId, Command, Event};

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(2);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(8),
        generation: 3,
    });
    fixture::load(&mut m, 4, 16);
    m.split_pick = true;
    m.open(B);
    fixture::populate(&mut m, B, 16);
    m.commands.clear();
    m
}

#[test]
fn silent_override_expires_on_cancel_and_confirmation_binds_both_choices() {
    use oblique_telegram::SendOptions;
    let mut m = model();
    m.update_composer(&Context::default(), B, "Пин-код: 1111".into());
    m.send_silently(B);
    assert!(m.guard.pending.take().is_some());
    m.request_send(B);
    assert!(!m.guard.pending.as_ref().unwrap().force_silent);
    let selected = SendOptions {
        silent: false,
        no_webpage: true,
        schedule_date: Some(i32::try_from(jiff::Timestamp::now().as_second() + 600).unwrap()),
    };
    m.set_send_options(B, selected);
    m.confirm_send();
    assert!(m.commands.is_empty());
    m.send_silently(B);
    m.set_send_options(
        B,
        SendOptions {
            schedule_date: None,
            ..selected
        },
    );
    m.confirm_send();
    assert!(m.commands.is_empty());
    m.set_send_options(B, selected);
    m.send_silently(B);
    m.confirm_send();
    assert!(
        matches!(m.commands.as_slice(), [Command::Send {peer: B, draft: None, options, ..}] if options.silent && options.no_webpage && options.schedule_date == selected.schedule_date)
    );
    assert_eq!(m.send_options(B), SendOptions::default());
    assert_eq!(m.send_options(A), SendOptions::default());
    assert!(m.composer(B).is_empty());
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer: B,
            request: 1,
            error: oblique_telegram::Failure::Busy,
        },
    );
    assert_eq!(m.send_options(B), selected);
    assert_eq!(m.composer(B), "Пин-код: 1111");
    assert!(m.needs_warning(B));
}

#[test]
fn signature_families_accept_synthetic_boundary_lengths() {
    // Construct repeated characters, never use live credential material.
    for (length, prefixes) in [
        (
            4,
            "sk-proj- sk-ant- sk-admin- sk-or-v1- sk-svcacct- sk-live- sk-test-",
        ),
        (
            10,
            "sk_live_ sk_test_ pk_live_ rk_test_ xoxa- xoxb- xapp-0-",
        ),
        (
            16,
            "sk- whsec_ AQ. GOCSPX- glpat- gldt- glrt- glptt- glcbt- glsoat- glft- glimt- glagent- gsk_ fw_ dckr_pat_ sb_secret_",
        ),
        (
            20,
            "AIza ya29. ghp_ gho_ ghu_ ghs_ ghr_ github_pat_ ATBB ATATT3 hf_ r8_ xai- pplx- nvapi- npm_ pypi- sbp_ nfp_ hrku- vercel_ lin_api_ figd_ shpat_ shpca_ shppa_ shpss_ hooks.slack.com/services/ discord.com/api/webhooks/0/ discordapp.com/api/webhooks/0/ sntrys_ sntryu_ glsa_ glc_ y0_ AQVN",
        ),
        (30, "secret_ ntn_ 000000:AA"),
        (32, "SK AC key- dop_v1_ doo_v1_ dor_v1_"),
        (33, "000000000000:"),
        (64, "0x"),
    ] {
        for prefix in prefixes.split_ascii_whitespace() {
            let input = format!("example {prefix}{}", "a".repeat(length));
            assert!(looks_like_secret(&input), "missed prefix {prefix}");
        }
    }
    for prefix in ["AKIA", "ASIA", "AGPA", "AIDA", "AROA", "NRAK-"] {
        let n = if prefix == "NRAK-" { 20 } else { 16 };
        assert!(looks_like_secret(&format!(
            "note {prefix}{}",
            "Z".repeat(n)
        )));
    }
    for (i, value) in [
        format!("{}-us1", "a".repeat(32)),
        format!("PMAK-{}-{}", "a".repeat(24), "f".repeat(34)),
        format!("SG.{0}.{0}", "a".repeat(16)),
        format!("M{}.{}.{}", "a".repeat(23), "a".repeat(6), "a".repeat(27)),
        format!("t1.{0}.{0}", "a".repeat(20)),
        format!("eyJ{0}.{0}.{0}", "a".repeat(10)),
        "f".repeat(64),
        "-----BEGIN PRIVATE KEY-----".into(),
        "-----BEGIN PGP PRIVATE KEY BLOCK-----".into(),
        "test@example.invalid:aaaa".into(),
    ]
    .iter()
    .enumerate()
    {
        assert!(looks_like_secret(&format!("note {value}")), "case {i}");
    }
    for scheme in [
        "postgres",
        "postgresql",
        "mysql",
        "mariadb",
        "mongodb",
        "mongodb+srv",
        "redis",
        "rediss",
        "amqp",
        "amqps",
        "mssql",
        "sqlserver",
        "ftp",
        "sftp",
        "ssh",
        "smtp",
    ] {
        assert!(looks_like_secret(&format!(
            "{}://a:b@example.invalid",
            scheme.to_uppercase()
        )));
    }
}

#[test]
fn guard_matches_russian_and_english_keywords_and_excludes_ordinary_links() {
    for (i, text) in [
        "ПАРОЛЬ от сервера Demo1",
        "мой пин-код = １２３４",
        "ключ это Пример",
        "Код доступа: 0000",
        "пароль: обычный\nпароль: А3бв",
        "Сид-фраза example one two",
        "Recovery phrase: one two three",
        "Bearer aaaaaaaaaaaaaaaa",
        "API_KEY for app Test",
        "passcode: '0000'.",
        "password is Test1",
        "secret: 1тест",
        "TEST_ACCESS_TOKEN='ABCd'",
        "  LongWord1 ",
        "строка!1",
        "note a123456789012345678B",
        "note x12345678901234567890123",
    ]
    .iter()
    .enumerate()
    {
        assert!(looks_like_secret(text), "missed case {i}");
    }
    for (i, text) in [
        "",
        "Test1",
        "Где найти пароль?",
        "секрет: справка",
        "PIN 1234",
        "example pin=123.",
        "password is obvious",
        "Ключ от машины на столе",
        "this is a perfectly ordinary draft",
        "test@example.invalid",
        "redis://example.invalid/cache",
        "https://example.invalid/a123456789012345678B",
        "www.example.invalid/a123456789012345678B",
        "example.invalid/a123456789012345678B",
        "@Example1",
        "#Example1",
        "/Example1",
        "+Example1",
        "1234567890",
        "ABCDEF0123456789ABCDEF01",
        "note 12345:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "note ghp_aaaaaaaaaaaaaaaaaaa",
        "note fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
    ]
    .iter()
    .enumerate()
    {
        assert!(!looks_like_secret(text), "false positive {i}");
    }
}

#[test]
fn approval_is_single_use_and_bound_to_revision_reply_chat_and_scope() {
    let ctx = Context::default();
    let mut m = model();
    m.drafts.insert(A.0, "ordinary draft".to_owned());
    m.update_composer(&ctx, B, "Пин-код: 0000".to_owned());
    assert!(m.guard.transient(B));
    m.request_send(B);
    m.request_send(A);
    assert!(m.commands.is_empty() && m.send_requested.is_empty());
    m.replies.insert(B, MessageId(2));
    m.confirm_send();
    assert!(m.commands.is_empty());
    m.request_send(B);
    m.scope.generation += 1;
    m.confirm_send();
    assert!(m.commands.is_empty());
    m.request_send(B);
    m.scope.account = AccountId(9);
    m.confirm_send();
    assert!(m.commands.is_empty());
    m.request_send(B);
    m.secondary = None;
    m.confirm_send();
    assert!(m.commands.is_empty());
    m.secondary = Some(B);
    m.request_send(B);
    m.update_composer(&ctx, B, "Пин-код: 1111".to_owned());
    m.confirm_send();
    assert!(m.commands.is_empty());

    m.request_send(B);
    m.confirm_send();
    m.confirm_send();
    m.request_send(B);
    assert!(matches!(m.commands.as_slice(),
        [Command::Send {request:1, peer:B, reply_to:Some(MessageId(2)),text, draft:None, ..}] if text=="Пин-код: 1111"));
    m.commands.clear();
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer: B,
            request: 1,
            error: oblique_telegram::Failure::Denied,
        },
    );
    m.request_send(B);
    assert!(m.commands.is_empty() && m.guard.pending.is_some());
    m.confirm_send();
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Send {
            request: 2,
            peer: B,
            ..
        }]
    ));
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            request: Some(2),
            peer: B,
            random_id: 44,
            text: "Пин-код: 1111".into(),
        },
    );
    assert!(!m.guard.transient(B));
    assert!(!m.replies.contains_key(&B));
    assert_eq!(m.composer(A), "ordinary draft");
    assert!(m.composer(B).is_empty());
}

fn stage_last_send(m: &mut Model) {
    let command = m.commands.pop().unwrap();
    let Command::Send {
        peer,
        request,
        ref text,
        ..
    } = command
    else {
        panic!("expected a send");
    };
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            peer,
            request: Some(request),
            random_id: peer.0,
            text: text.clone(),
        },
    );
}

#[test]
fn pending_preserves_retyped_draft_cursor_and_reply_across_disconnect() {
    let ctx = Context::default();
    let mut m = model();
    for peer in [A, B] {
        m.update_composer(&ctx, peer, "Да 🌕".into());
        m.replies.insert(peer, MessageId(2));
        m.request_send(peer);
    }
    m.update_composer(&ctx, A, String::new());
    m.update_composer(&ctx, A, "Да 🌕".into());
    // A reply selected again for the new text belongs to the new draft.
    assert!(!m.replies.contains_key(&A));
    m.replies.insert(A, MessageId(2));
    m.resume.view.set_cursor(A, Some(3));
    stage_last_send(&mut m);
    stage_last_send(&mut m);
    assert!(m.send_requested.is_empty());
    assert_eq!(m.pending.len(), 2);
    assert!(m.composer(B).is_empty() && !m.replies.contains_key(&B));
    assert_eq!(m.replies.get(&A), Some(&MessageId(2)));
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert_eq!(m.resume.drafts(&m.drafts)[&A.0], "Да 🌕");
    assert_eq!(m.resume.view.cursor(A), Some(3));
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    assert_eq!(m.composer(A), "Да 🌕");
}

#[test]
fn pending_consumes_only_the_original_draft_under_a_transient_edit() {
    let ctx = Context::default();
    let mut m = model();
    for peer in [A, B] {
        m.update_composer(&ctx, peer, "safe".into());
        m.request_send(peer);
        if peer == B {
            m.update_composer(&ctx, peer, "another draft".into());
            m.update_composer(&ctx, peer, "safe".into());
        }
        m.resume.view.set_cursor(peer, Some(2));
        m.update_composer(&ctx, peer, "pin=0000".into());
        m.update_composer(&ctx, peer, "pin=1111".into());
        stage_last_send(&mut m);
        assert_eq!(m.composer(peer), "pin=1111");
    }
    assert!(m.send_requested.is_empty());
    assert!(!m.drafts.contains_key(&A.0));
    assert_eq!(m.resume.view.cursor(A), None);
    assert_eq!(m.drafts[&B.0], "safe");
    assert_eq!(m.resume.view.cursor(B), Some(2));
}

#[test]
fn pending_never_discards_a_retyped_transient_edit_or_its_safe_draft() {
    let ctx = Context::default();
    let mut m = model();
    m.update_composer(&ctx, A, "safe".into());
    m.update_composer(&ctx, A, "pin=0000".into());
    m.request_send(A);
    m.confirm_send();
    m.update_composer(&ctx, A, "pin=1111".into());
    m.update_composer(&ctx, A, "pin=0000".into());
    stage_last_send(&mut m);
    assert!(m.send_requested.is_empty());
    assert_eq!(m.composer(A), "pin=0000");
    assert!(m.needs_warning(A));
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert_eq!(m.resume.drafts(&m.drafts)[&A.0], "safe");
}

#[test]
fn volatile_text_never_enters_draft_or_resume_when_warnings_are_off() {
    let ctx = Context::default();
    let mut m = model();
    m.guard.enabled = false;
    m.drafts.insert(A.0, "safe".to_owned());
    m.resume.view.set_cursor(A, Some(2));
    m.update_composer(&ctx, A, "pin=0000".to_owned());
    m.update_composer(&ctx, A, "in=000".to_owned());
    assert!(m.guard.transient(A));
    assert_eq!(m.drafts[&A.0], "safe");
    assert_eq!(m.resume.view.cursor(A), Some(2));
    assert!(!m.draft_changed);
    m.request_send(A);
    assert!(m.guard.pending.is_none());
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Send { peer: A, .. }]
    ));
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert!(m.guard.pending.is_none() && m.guard.volatile.is_empty());
    assert_eq!(m.resume.drafts(&m.drafts)[&A.0], "safe");
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    assert_eq!(m.composer(A), "safe");
}

#[test]
fn import_presets_undo_and_older_preferences_preserve_the_reviewed_choice() {
    use oblique_migration::{preview_preset, rollback};
    use std::{fs, sync::atomic::AtomicBool};
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap();
    let input = root.join("safety.mawpreset");
    let dest = root.join("selection");
    fs::write(
        &input,
        br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":false}}"#,
    )
    .unwrap();
    let plan = preview_preset(&input)
        .unwrap()
        .review_against(None)
        .unwrap();
    let patch = plan.sparse_overrides().cloned().unwrap();
    let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
    assert!(!imported(Some(&current)));
    let mut old = serde_json::to_value(Settings::default()).unwrap();
    old.as_object_mut().unwrap().remove("paste_guard");
    let mut settings: Settings = serde_json::from_value(old).unwrap();
    assert!(settings.paste_guard);
    settings.apply_change(None, Some(&current), false, Some(&patch), true);
    assert!(!settings.paste_guard);
    settings.overlay(&oblique_migration::Preferences::default());
    assert!(!settings.paste_guard);
    let mut restored: Settings =
        serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert!(!restored.paste_guard);
    let previous = rollback(&dest).unwrap();
    restored.apply_change(Some(&current), previous.as_ref(), true, None, true);
    assert!(restored.paste_guard);
    restored.apply_change(None, Some(&current), false, None, true);
    assert!(!restored.paste_guard);
}

fn draw(ctx: &Context, m: &mut Model, events: Vec<Input>, label: &str) -> Option<egui::Pos2> {
    let mut settings = Settings {
        active: m.scope.account.0,
        paste_guard: m.guard.enabled,
        ..Settings::default()
    };
    let mut wallpaper = Default::default();
    let input = egui::RawInput {
        focused: true,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440., 840.),
        )),
        events,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| {
        let p = settings.theme.palette(false);
        chats::render(ui, m, &mut settings, p, &mut wallpaper);
        crate::actions::confirm(ctx, m, p);
    });
    let hit = output.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => {
            Some(crate::text_layout_bounds(t).center())
        }
        _ => None,
    });
    output.drop_without_applying_deltas();
    hit
}

fn click(ctx: &Context, m: &mut Model, label: &str) {
    draw(ctx, m, vec![], "");
    let pos = draw(ctx, m, vec![], label).expect("visible button");
    let button = |pressed| Input::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    draw(ctx, m, vec![Input::PointerMoved(pos), button(true)], "");
    draw(ctx, m, vec![button(false)], "");
}

#[test]
fn empty_edits_in_the_submitted_field_preserve_the_draft_and_reply() {
    let press = |key| {
        [true, false].map(|pressed| Input::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    };
    let preedit = |text: &str| {
        Input::Ime(egui::ImeEvent::Preedit {
            text: text.into(),
            active_range_chars: None,
        })
    };
    for events in [
        press(egui::Key::Backspace),
        press(egui::Key::Delete),
        [preedit("に"), preedit("")],
        [
            preedit("に"),
            Input::Ime(egui::ImeEvent::Commit(String::new())),
        ],
    ] {
        let ctx = Context::default();
        let mut m = model();
        draw(&ctx, &mut m, vec![], "");
        let id = chat_keys::composer_id(m.scope, B);
        ctx.memory_mut(|mem| mem.request_focus(id));
        draw(&ctx, &mut m, vec![Input::Text("Привет".into())], "");
        m.replies.insert(B, MessageId(3));
        m.request_send(B);
        let send = m.commands.pop().unwrap();
        m.draft_changed = false;
        draw(&ctx, &mut m, events.into(), "");
        assert!(m.awaiting_submission(B) && m.composer(B).is_empty());
        assert!(!m.draft_changed && m.resume.view.valid(&m.drafts));
        assert_eq!(m.resume.view.cursor(B), Some(6));
        let data =
            crate::profile::encode_drafts(m.scope.account.0, &m.drafts, &m.resume.view).unwrap();
        assert!(String::from_utf8_lossy(&data).contains("Привет"));
        m.ingest(
            m.scope,
            send.failure_scope().failed(oblique_telegram::Failure::Busy),
        );
        assert_eq!(m.composer(B), "Привет");
        assert_eq!(m.replies[&B], MessageId(3));
    }
}

#[test]
fn narrow_pair_menu_shows_both_full_texts_and_never_sends_on_choice() {
    let prefix = "одинаковое начало\n".repeat(75);
    let first = format!("{prefix}первый");
    let second = format!("{prefix}второй");
    for action in [
        "Отмена",
        "Удалить второй и вернуть первый",
        "Удалить первый и оставить второй",
    ] {
        let ctx = Context::default();
        let mut m = model();
        m.secondary = None;
        m.update_composer(&ctx, A, first.clone());
        m.request_send(A);
        let failed = m
            .commands
            .pop()
            .unwrap()
            .failure_scope()
            .failed(oblique_telegram::Failure::Busy);
        m.update_composer(&ctx, A, second.clone());
        m.ingest(m.scope, failed);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 480.));
        let mut render = |events| {
            let mut s = Settings::default();
            ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let p = s.theme.palette(false);
                    p.apply(ui);
                    chats::render(ui, &mut m, &mut s, p, &mut Default::default());
                },
            )
        };
        for label in ["Выбрать черновик", action] {
            for _ in 0..3 {
                render(vec![]).drop_without_applying_deltas();
            }
            let out = render(vec![]);
            let find = |value: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == value => {
                        Some((t.visual_bounding_rect(), s.clip_rect))
                    }
                    _ => None,
                })
            };
            if label == action {
                for text in [&first, &second] {
                    let (_, clip) = find(text).expect("entire draft in scroll area");
                    assert!(screen.intersect(clip).is_positive());
                }
            }
            let (bounds, clip) = find(label).unwrap_or_else(|| panic!("missing {label}"));
            assert!(
                screen.intersect(clip).contains_rect(bounds),
                "{label}: {bounds:?}"
            );
            let pos = bounds.center();
            out.drop_without_applying_deltas();
            let button = |pressed| Input::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            };
            render(vec![Input::PointerMoved(pos), button(true)]).drop_without_applying_deltas();
            render(vec![button(false)]).drop_without_applying_deltas();
        }
        assert!(m.commands.is_empty());
        assert_eq!(m.draft_pair(A).is_some(), action == "Отмена");
        assert_eq!(
            m.composer(A),
            if action.contains("вернуть") {
                &first
            } else {
                &second
            }
        );
    }
}

fn erase_all(ctx: &Context, m: &mut Model) {
    let events = [egui::Key::A, egui::Key::Backspace]
        .into_iter()
        .flat_map(|key| {
            [true, false].map(move |pressed| Input::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: if key == egui::Key::A {
                    Modifiers::CTRL.plus(Modifiers::COMMAND)
                } else {
                    Modifiers::NONE
                },
            })
        })
        .collect();
    draw(ctx, m, events, "");
}

#[test]
fn erase_all_after_refusal_keeps_both_drafts_and_their_unicode_cursors() {
    for overlay in [false, true] {
        let ctx = Context::default();
        let mut m = model();
        m.drafts.insert(B.0, "а🌕б".into());
        m.timelines.get_mut(&B).unwrap().restore_cursor = Some(2);
        draw(&ctx, &mut m, vec![], "");
        ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
        draw(&ctx, &mut m, vec![], "");
        assert_eq!(m.resume.view.cursor(B), Some(2));
        m.request_send(B);
        let send = m.commands.pop().unwrap();
        draw(&ctx, &mut m, vec![Input::Text("文🌿в".into())], "");
        m.ingest(
            m.scope,
            send.failure_scope().failed(oblique_telegram::Failure::Busy),
        );
        m.timelines.get_mut(&B).unwrap().restore_cursor = Some(1);
        draw(&ctx, &mut m, vec![], "");
        assert_eq!(m.resume.view.cursor(B), Some(1));
        if overlay {
            draw(&ctx, &mut m, vec![Input::Paste("pin=0000".into())], "");
            assert!(m.guard.transient(B));
        }
        m.draft_changed = false;
        erase_all(&ctx, &mut m);
        assert!(!m.guard.transient(B));
        assert_eq!(m.draft_pair(B), Some(("а🌕б", "文🌿в")));
        assert_eq!(m.resume.view.cursor(B), Some(1));
        assert!(!m.draft_changed);
        draw(&ctx, &mut m, vec![Input::Text("!".into())], "");
        assert_eq!(m.composer(B), "文!🌿в");
        m.commands.clear();
        m.request_send(B);
        assert!(m.commands.is_empty());
        m.keep_saved_draft(B);
        assert_eq!(m.composer(B), "а🌕б");
        assert_eq!(m.resume.view.cursor(B), Some(2));
    }
}

#[test]
fn erase_all_after_ime_commit_does_not_restore_an_old_candidate() {
    let ctx = Context::default();
    let mut m = model();
    draw(&ctx, &mut m, vec![], "");
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
    draw(&ctx, &mut m, vec![Input::Text("Привет".into())], "");
    m.request_send(B);
    let send = m.commands.pop().unwrap();
    draw(
        &ctx,
        &mut m,
        vec![Input::Ime(egui::ImeEvent::Preedit {
            text: "に".into(),
            active_range_chars: None,
        })],
        "",
    );
    assert_eq!(m.composer(B), "に");
    draw(
        &ctx,
        &mut m,
        vec![Input::Ime(egui::ImeEvent::Commit("日本".into()))],
        "",
    );
    assert_eq!(m.composer(B), "日本");
    erase_all(&ctx, &mut m);
    assert!(m.awaiting_submission(B));
    assert_eq!(m.composer(B), "");
    m.ingest(
        m.scope,
        send.failure_scope().failed(oblique_telegram::Failure::Busy),
    );
    assert_eq!(m.composer(B), "Привет");
    assert_eq!(m.resume.view.cursor(B), Some(6));
}

#[test]
fn cancelled_preedit_across_frames_keeps_the_submission_until_refusal() {
    let preedit = |text: &str| {
        Input::Ime(egui::ImeEvent::Preedit {
            text: text.into(),
            active_range_chars: None,
        })
    };
    for finish in [
        preedit(""),
        Input::Ime(egui::ImeEvent::Commit(String::new())),
        Input::Ime(egui::ImeEvent::Commit("日本".into())),
        Input::Text("B".into()),
    ] {
        let cancelled = matches!(&finish, Input::Ime(egui::ImeEvent::Preedit { .. }))
            || matches!(&finish, Input::Ime(egui::ImeEvent::Commit(s)) if s.is_empty());
        let ctx = Context::default();
        let mut m = model();
        draw(&ctx, &mut m, vec![], "");
        ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
        draw(&ctx, &mut m, vec![Input::Text("Привет".into())], "");
        m.replies.insert(B, MessageId(3));
        m.request_send(B);
        let send = m.commands.pop().unwrap();
        m.draft_changed = false;
        draw(&ctx, &mut m, vec![preedit("に")], "");
        assert_eq!(m.composer(B), "に");
        draw(&ctx, &mut m, vec![finish], "");
        let next = m.composer(B).to_owned();
        if cancelled {
            assert!(next.is_empty());
        } else {
            assert!(matches!(next.as_str(), "日本" | "B"));
        }
        m.ingest(
            m.scope,
            send.failure_scope().failed(oblique_telegram::Failure::Busy),
        );
        assert_eq!(m.composer(B), if cancelled { "Привет" } else { &next });
        assert_eq!(
            m.replies.get(&B).copied(),
            cancelled.then_some(MessageId(3))
        );
        assert!(m.resume.view.valid(&m.drafts));
        if cancelled {
            assert_eq!(m.resume.view.cursor(B), Some(6));
            assert!(!m.draft_changed);
        }
    }
}

#[test]
fn truncated_or_deleted_preedit_across_frames_never_consumes_the_saved_text() {
    let preedit = |text| {
        Input::Ime(egui::ImeEvent::Preedit {
            text,
            active_range_chars: None,
        })
    };
    let key = |key| {
        [true, false].map(|pressed| Input::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    };
    let limit = chats::indicators::TEXT_LIMIT;
    for (input, delete) in [
        ("あ".repeat(limit + 1), None),
        ("🙃".repeat(limit + 1), None),
        ("に".into(), Some(egui::Key::Backspace)),
        ("に".into(), Some(egui::Key::Delete)),
    ] {
        let ctx = Context::default();
        let mut m = model();
        draw(&ctx, &mut m, vec![], "");
        ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
        draw(&ctx, &mut m, vec![Input::Text("Привет".into())], "");
        m.request_send(B);
        let send = m.commands.pop().unwrap();
        m.draft_changed = false;
        draw(&ctx, &mut m, vec![preedit(input)], "");
        if let Some(delete) = delete {
            draw(&ctx, &mut m, key(delete).into(), "");
        } else {
            assert_eq!(m.composer(B).chars().count(), limit);
        }
        assert_eq!(m.drafts[&B.0], "Привет");
        draw(&ctx, &mut m, vec![preedit(String::new())], "");
        assert!(m.composer(B).is_empty() && !m.draft_changed);
        m.ingest(
            m.scope,
            send.failure_scope().failed(oblique_telegram::Failure::Busy),
        );
        assert_eq!(m.composer(B), "Привет");
        assert_eq!(m.resume.view.cursor(B), Some(6));
    }
}

#[test]
fn pending_or_busy_during_preedit_across_frames_keeps_the_correct_revision() {
    let preedit = |text: &str| {
        Input::Ime(egui::ImeEvent::Preedit {
            text: text.into(),
            active_range_chars: None,
        })
    };
    for (stage, commit) in [(true, true), (true, false), (false, false), (false, true)] {
        let ctx = Context::default();
        let mut m = model();
        draw(&ctx, &mut m, vec![], "");
        ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
        draw(&ctx, &mut m, vec![Input::Text("Привет".into())], "");
        m.request_send(B);
        m.draft_changed = false;
        draw(&ctx, &mut m, vec![preedit("に")], "");
        draw(&ctx, &mut m, vec![preedit("にほ")], "");
        assert_eq!(m.composer(B), "にほ");
        assert_eq!(m.drafts[&B.0], "Привет");
        assert_eq!(m.resume.view.cursor(B), Some(6));
        assert!(!m.draft_changed);
        m.commands.retain(|c| matches!(c, Command::Send { .. }));
        assert_eq!(m.commands.len(), 1);
        if stage {
            stage_last_send(&mut m);
        } else {
            let failed = m
                .commands
                .pop()
                .unwrap()
                .failure_scope()
                .failed(oblique_telegram::Failure::Busy);
            m.ingest(m.scope, failed);
        }
        if commit {
            draw(&ctx, &mut m, vec![preedit("にほん")], "");
            draw(
                &ctx,
                &mut m,
                vec![Input::Ime(egui::ImeEvent::Commit("日本".into()))],
                "",
            );
            assert_eq!(
                m.composer(B),
                if stage {
                    "日本"
                } else {
                    "Привет日本"
                }
            );
        } else {
            draw(&ctx, &mut m, vec![preedit("")], "");
            assert_eq!(m.composer(B), if stage { "" } else { "Привет" });
        }
        assert!(m.resume.view.valid(&m.drafts));
        assert!(!m.commands.iter().any(|c| matches!(c, Command::Send { .. })));
    }
}

#[test]
fn private_preedit_across_frames_is_not_saved_or_moved_to_another_pane() {
    let ctx = Context::default();
    let mut m = model();
    draw(&ctx, &mut m, vec![], "");
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
    draw(&ctx, &mut m, vec![Input::Text("Привет".into())], "");
    m.request_send(B);
    let send = m.commands.pop().unwrap();
    let preedit = Input::Ime(egui::ImeEvent::Preedit {
        text: "pin=0000".into(),
        active_range_chars: None,
    });
    draw(&ctx, &mut m, vec![preedit], "");
    assert_eq!(m.composer(B), "pin=0000");
    let encoded =
        crate::profile::encode_drafts(m.scope.account.0, &m.drafts, &m.resume.view).unwrap();
    assert!(!String::from_utf8_lossy(&encoded).contains("0000"));
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, A)));
    draw(&ctx, &mut m, vec![Input::Text("Другая строка".into())], "");
    m.ingest(
        m.scope,
        send.failure_scope().failed(oblique_telegram::Failure::Busy),
    );
    draw(&ctx, &mut m, vec![], "");
    assert_eq!(m.composer(A), "Другая строка");
    assert_eq!(m.composer(B), "Привет");
    assert!(m.resume.view.valid(&m.drafts));
    assert!(!m.commands.iter().any(|c| matches!(c, Command::Send { .. })));
}

#[test]
fn blank_input_after_a_transient_send_preserves_the_underlying_safe_draft() {
    let ctx = Context::default();
    let mut m = model();
    m.drafts.insert(A.0, "safe".into());
    m.resume.view.set_cursor(A, Some(2));
    m.update_composer(&ctx, A, "pin=0000".into());
    m.request_send(A);
    m.confirm_send();
    m.update_composer(&ctx, A, String::new());
    assert!(m.awaiting_submission(A) && m.guard.transient(A));
    stage_last_send(&mut m);
    assert_eq!(m.composer(A), "safe");
    assert_eq!(m.resume.view.cursor(A), Some(2));
    assert!(!m.guard.transient(A) && !m.draft_changed);
}

#[test]
fn repeated_text_is_a_new_draft_and_paste_checks_still_apply_to_identical_bytes() {
    let text = "я ".repeat(2048);
    for sensitive in [false, true] {
        let ctx = Context::default();
        let mut m = model();
        draw(&ctx, &mut m, vec![], "");
        let id = chat_keys::composer_id(m.scope, A);
        ctx.memory_mut(|mem| mem.request_focus(id));
        draw(&ctx, &mut m, vec![], "");
        m.update_composer(&ctx, A, text.clone());
        m.request_send(A);
        let input = if sensitive {
            Input::Paste(format!("{text}pin=0000"))
        } else {
            Input::Text(text.clone())
        };
        draw(&ctx, &mut m, vec![input], "");
        assert_eq!(m.composer(A), text);
        assert_eq!(m.guard.transient(A), sensitive);
        m.commands.retain(|c| matches!(c, Command::Send { .. }));
        stage_last_send(&mut m);
        assert_eq!(m.composer(A), text);
        assert_eq!(m.needs_warning(A), sensitive);
        assert_eq!(m.drafts.contains_key(&A.0), !sensitive);
    }
}

#[test]
fn focused_volatile_send_restores_the_safe_cursor_before_the_next_keystroke() {
    for immediate in [false, true] {
        let ctx = Context::default();
        let mut m = model();
        m.guard.enabled = false;
        m.drafts.insert(A.0, "first pane".into());
        m.drafts.insert(B.0, "🌕 тест".into());
        m.timelines.get_mut(&B).unwrap().restore_cursor = Some(1);
        draw(&ctx, &mut m, vec![], "");
        let id = chat_keys::composer_id(m.scope, B);
        ctx.memory_mut(|mem| mem.request_focus(id));
        draw(&ctx, &mut m, vec![], "");
        assert_eq!(m.resume.view.cursor(B), Some(1));
        m.draft_changed = false;
        draw(&ctx, &mut m, vec![Input::Paste("pin=0000".into())], "");
        assert!(m.guard.transient(B));
        assert_eq!(m.composer(B), "🌕pin=0000 тест");
        m.commands.clear();
        let submit = [true, false].map(|pressed| Input::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::CTRL.plus(Modifiers::COMMAND),
        });
        draw(&ctx, &mut m, submit.into(), "");
        assert!(ctx.memory(|mem| mem.has_focus(id)));
        stage_last_send(&mut m);
        assert_eq!(m.composer(B), "🌕 тест");
        if !immediate {
            draw(&ctx, &mut m, vec![], "");
            assert_eq!(m.resume.view.cursor(B), Some(1));
            assert!(!m.draft_changed);
        }
        draw(&ctx, &mut m, vec![Input::Text("!".into())], "");
        assert_eq!(m.composer(B), "🌕! тест");
        assert_eq!(m.resume.view.cursor(B), Some(2));
        assert!(m.draft_changed && m.resume.view.valid(&m.drafts));
        assert_eq!(m.composer(A), "first pane");
    }
}

#[test]
fn real_split_composer_handles_paste_cancel_confirm_and_restore() {
    let ctx = Context::default();
    let mut m = model();
    m.drafts.insert(A.0, "first pane".into());
    m.drafts.insert(B.0, "safe 🌕 ".into());
    draw(&ctx, &mut m, vec![], "");
    let id = chat_keys::composer_id(m.scope, B);
    ctx.memory_mut(|mem| mem.request_focus(id));
    draw(&ctx, &mut m, vec![], "");
    let index = m.resume.view.cursor(B);
    m.commands.clear();
    m.draft_changed = false;
    draw(&ctx, &mut m, vec![Input::Paste("TestWord1".into())], "");
    assert!(m.guard.transient(B) && !m.guard.transient(A));
    assert!(m.composer(B).contains("TestWord1"));
    assert!(!looks_like_secret(m.composer(B)));
    assert_eq!(m.resume.view.cursor(B), index);
    assert!(!m.draft_changed && m.resume.view.valid(&m.drafts));
    assert!(m.drafts[&B.0] == "safe 🌕 ");
    assert!(m.commands.iter().all(|c| matches!(c, Command::Typing(B))));
    assert!(
        !egui::TextEdit::load_state(&ctx, id)
            .unwrap()
            .undoer()
            .has_undo(&Default::default())
    );
    m.commands.clear();
    click(&ctx, &mut m, "Вернуть черновик");
    assert!(!m.guard.transient(B) && m.composer(B) == "safe 🌕 ");
    ctx.memory_mut(|mem| mem.request_focus(id));
    draw(&ctx, &mut m, vec![Input::Text("pin=0000".into())], "");
    assert!(m.guard.transient(B));
    m.commands.clear();
    m.request_send(B);
    click(&ctx, &mut m, "Отмена");
    assert!(m.guard.pending.is_none() && m.guard.transient(B));
    assert!(m.commands.is_empty() && m.send_requested.is_empty());
    m.request_send(B);
    click(&ctx, &mut m, "Всё равно отправить");
    assert!(m.guard.pending.is_none() && m.send_requested.contains_key(&B));
    assert!(
        matches!(m.commands.as_slice(), [Command::Send {peer:B, text, ..}] if text.contains("pin=0000"))
    );
    assert!(m.composer(A) == "first pane" && m.drafts[&B.0] == "safe 🌕 ");
}

#[test]
fn oversized_pastes_and_pending_focus_loss_fail_closed() {
    let ctx = Context::default();
    let mut m = model();
    draw(&ctx, &mut m, vec![], "");
    let id = chat_keys::composer_id(m.scope, A);
    ctx.memory_mut(|mem| mem.request_focus(id));
    draw(
        &ctx,
        &mut m,
        vec![Input::Paste(format!("{}pin=0000", "a ".repeat(2048)))],
        "",
    );
    assert!(m.guard.transient(A) && !m.drafts.contains_key(&A.0));
    assert_eq!(m.composer(A).chars().count(), 4096);
    m.commands.clear();
    m.request_send(A);
    assert!(m.guard.pending.is_some());
    let mut settings = Settings::default();
    let mut wallpaper = Default::default();
    ctx.run_ui(
        egui::RawInput {
            focused: false,
            ..Default::default()
        },
        |ui| {
            let p = settings.theme.palette(false);
            chats::render(ui, &mut m, &mut settings, p, &mut wallpaper);
        },
    )
    .drop_without_applying_deltas();
    assert!(m.guard.pending.is_none() && m.commands.is_empty());
    m.update_composer(&ctx, A, String::new());
    m.update_composer(&ctx, A, "ordinary".into());
    assert!(!m.guard.transient(A));
    assert_eq!(m.drafts[&A.0], "ordinary");
}

#[test]
fn encrypted_reopen_keeps_only_the_safe_draft_and_cursor_before_confirmation() {
    use crate::profile::{Local, Reply};
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("synthetic");
    let ctx = Context::default();
    let mut m = model();
    let slot = m.scope.account.0;
    let open = |create| {
        Local::unlock(
            &root,
            Zeroizing::new("only-a-local-fixture".into()),
            create,
            Settings {
                active: slot,
                slots: vec![slot],
                ..Default::default()
            },
            ctx.clone(),
        )
        .unwrap()
    };
    let (local, mut settings) = open(true);
    m.drafts.insert(A.0, "safe 🌕".into());
    m.resume.view.set_cursor(A, Some(5));
    m.update_composer(&ctx, A, "pin=0000".into());
    m.update_composer(&ctx, B, "secret: Test".into());
    m.request_send(A);
    assert!(m.guard.pending.is_some() && m.commands.is_empty());
    m.capture_view();
    settings.paste_guard = false;
    local.settings(&settings).unwrap();
    local
        .drafts(slot, m.resume.drafts(&m.drafts), &m.resume.view)
        .unwrap();
    local.finish();
    let (local, restored) = open(false);
    assert!(!restored.paste_guard);
    local.read(m.scope).unwrap();
    let Ok(Reply::Drafts(scope, drafts, view)) = local
        .replies
        .recv_timeout(std::time::Duration::from_secs(5))
    else {
        panic!("could not reopen the synthetic draft record");
    };
    assert_eq!(scope, m.scope);
    assert_eq!(drafts.len(), 1);
    assert!(drafts.get(&A.0).is_some_and(|s| s == "safe 🌕"));
    assert!(view.valid(&drafts));
    assert_eq!(view.cursor(A), Some(5));
    assert_eq!(view.cursor(B), None);
    local.finish();
}

#[test]
fn message_edit_requires_fresh_review_after_every_change() {
    let ctx = Context::default();
    let mut m = model();
    let row = &m.timelines[&A].rows[1];
    let editor = egui::Id::unique(("change", m.scope, A, row.id)).with("edit");
    m.change = crate::actions::Change::new(m.scope, row, crate::actions::Operation::Edit);
    draw(&ctx, &mut m, vec![], "");
    draw(&ctx, &mut m, vec![], "");
    m.commands.clear();
    let ack = "Я проверил чат и хочу сохранить изменения";
    let save = "Сохранить изменения";
    ctx.memory_mut(|mem| mem.request_focus(editor));
    draw(&ctx, &mut m, vec![Input::Paste(" pin=0000".into())], "");
    click(&ctx, &mut m, save);
    assert!(m.change.is_some() && m.commands.is_empty());
    click(&ctx, &mut m, ack);
    ctx.memory_mut(|mem| mem.request_focus(editor));
    draw(&ctx, &mut m, vec![Input::Text("1".into())], "");
    click(&ctx, &mut m, save);
    assert!(m.change.is_some() && m.commands.is_empty());
    click(&ctx, &mut m, ack);
    click(&ctx, &mut m, save);
    assert!(m.change.is_some());
    assert!(
        matches!(m.commands.as_slice(),[Command::Edit {peer:A, text, ..}] if text.contains("pin=00001"))
    );
    let scope = m.commands.pop().unwrap().failure_scope();
    m.ingest(m.scope, scope.failed(oblique_telegram::Failure::Busy));
    click(&ctx, &mut m, "Проверить сообщение");
    let Command::CheckEdit {
        peer, id, request, ..
    } = m.commands.pop().unwrap()
    else {
        panic!()
    };
    m.ingest(m.scope, Event::EditChecked { peer, id, request });
    click(&ctx, &mut m, save);
    assert!(m.change.is_some() && m.commands.is_empty());
    click(&ctx, &mut m, ack);
    click(&ctx, &mut m, save);
    assert!(
        matches!(m.commands.as_slice(),[Command::Edit {peer:A, text, ..}] if text.contains("pin=00001"))
    );
}

/// The window was busy, and egui gives the click to the place where the pointer
/// has gone in the meantime.
fn drift(ctx: &Context, m: &mut Model, label: &str, end: &str) {
    for _ in 0..3 {
        draw(ctx, m, vec![], "");
    }
    let pos = draw(ctx, m, vec![], label).expect("visible button");
    let end = draw(ctx, m, vec![], end).expect("visible button");
    let button = |pressed| Input::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    let events = vec![
        Input::PointerMoved(pos),
        button(true),
        button(false),
        Input::PointerMoved(end),
    ];
    draw(ctx, m, events, "");
}

#[test]
fn a_click_on_another_button_neither_sends_a_secret_nor_deletes_a_draft() {
    const SEND: &str = "Всё равно отправить";
    let ctx = Context::default();
    let mut m = model();
    m.secondary = None;
    m.update_composer(&ctx, A, "pin=0000".into());
    draw(&ctx, &mut m, vec![], "");
    m.request_send(A);
    m.commands.clear();
    for (label, end) in [("Отмена", SEND), (SEND, "Отмена")] {
        drift(&ctx, &mut m, label, end);
        assert!(m.guard.pending.is_some() && m.commands.is_empty());
    }
    click(&ctx, &mut m, SEND);
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Send { peer: A, .. }]
    ));

    const FIRST: &str = "Удалить первый и оставить второй";
    const SECOND: &str = "Удалить второй и вернуть первый";
    for (label, end) in [(FIRST, SECOND), (SECOND, FIRST), ("Отмена", FIRST)] {
        let ctx = Context::default();
        let mut m = model();
        m.secondary = None;
        m.update_composer(&ctx, A, "первый".into());
        m.request_send(A);
        let sent = m.commands.pop().unwrap().failure_scope();
        m.update_composer(&ctx, A, "второй".into());
        m.ingest(m.scope, sent.failed(oblique_telegram::Failure::Busy));
        click(&ctx, &mut m, "Выбрать черновик");
        drift(&ctx, &mut m, label, end);
        assert!(m.draft_pair(A).is_some(), "{label}");
    }
}

#[test]
fn multiline_title_keeps_both_secret_confirmation_choices_visible() {
    let ctx = Context::default();
    let mut m = model();
    m.dialogs.iter_mut().find(|d| d.peer == A).unwrap().title = format!("А{}Б", "\n".repeat(58));
    m.update_composer(&ctx, A, "pin=0000".into());
    m.request_send(A);
    let size = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 480.));
    let render = |m: &mut Model| {
        ctx.run_ui(
            egui::RawInput {
                focused: true,
                screen_rect: Some(size),
                ..Default::default()
            },
            |ui| {
                let p = Settings::default().theme.palette(false);
                p.apply(ui);
                confirm(&ctx, m, false, p);
            },
        )
    };
    for _ in 0..2 {
        render(&mut m).drop_without_applying_deltas();
    }
    let frame = render(&mut m);
    for caption in ["Аккаунт №8 · А Б", "Отмена", "Всё равно отправить"]
    {
        assert!(frame.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t)
            if t.galley.text()==caption && size.contains_rect(t.visual_bounding_rect()) && s.clip_rect.contains_rect(t.visual_bounding_rect()))), "{caption}");
    }
    assert!(m.guard.pending.is_some() && m.commands.is_empty());
    frame.drop_without_applying_deltas();
}
