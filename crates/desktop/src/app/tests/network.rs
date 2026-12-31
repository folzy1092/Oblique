// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const DIRECT: &str = "Напрямую";
const PROXY: &str = "Через SOCKS5";
const ADDRESS: &str = "192.0.2.27:1080";
const CONNECT: &str = "Подключиться к Telegram";
const EMPTY: &str = "Место свободно. Вход не выполнен.";

fn text(lab: &mut Lab) -> String {
    lab.draw(vec![])
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_route(lab: &mut Lab, route: &str) {
    let labels = text(lab);
    assert!(
        labels.contains("Сеть") && labels.contains(route),
        "{labels}"
    );
    assert!(!labels.contains(if route == DIRECT { PROXY } else { DIRECT }));
}

// Start an idle worker with synthetic material. Wait for its initial
// Offline event before injecting a reply. Never submit Connect to it.
pub(super) fn attach_idle_worker(lab: &mut Lab) {
    let scope = lab.app.model.scope;
    let mut client = Telegram::with_profile(
        scope,
        lab.app.local.as_ref().unwrap().store.clone(),
        tg::Credentials::new(1, "0".repeat(32)).unwrap(),
        Network {
            ipv6: lab.app.settings.use_ipv6,
            socks5: lab.app.settings.proxy,
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let start = Instant::now();
    let initial = loop {
        if let Some(event) = client.poll_scoped(scope).unwrap() {
            break event;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::yield_now();
    };
    assert!(matches!(initial, tg::Event::Auth(Auth::Offline)));
    lab.app.client = Some(client);
}

#[test]
fn api_settings_error_explains_when_to_reopen_the_profile_before_retrying() {
    const RETRY: &str = "Повторить подключение";
    let temp = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(&crate::lab_dir(&temp).unwrap().join("api-error"), true);
    // Both Connect buttons are inert in lab mode. Never read the OS keyring.
    lab.app.startup.lab = true;
    lab.viewport = vec2(420., 480.);
    let message = crate::errors::network(tg::Failure::Credentials);
    assert!(message.contains("параметры API Oblique в системном хранилище"));
    assert!(message.contains(RETRY) && message.contains("заблокируйте и разблокируйте профиль"));
    let check = |lab: &mut Lab, action: &str, absent: &str| {
        lab.wait_for_labels(EMPTY, &[(action, 1), (absent, 0), (&message, 1)]);
        let out = lab.draw(vec![]);
        for label in [message.as_str(), action] {
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
                if t.galley.text() == label && s.clip_rect.contains_rect(crate::text_layout_bounds(t)))));
        }
    };

    // Simulate the failed lookup through the same job completion path.
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
    lab.click(CONNECT);
    assert!(lab.app.client.is_none() && lab.app.job.is_none());
    lab.app.run(&lab.ctx, || {
        Err(crate::errors::network(tg::Failure::Credentials))
    });
    wait_for_slot(&mut lab);
    check(&mut lab, CONNECT, RETRY);
    lab.click("Закрыть");

    // An idle worker retains its original configuration until lock.
    let scope = lab.app.model.scope;
    attach_idle_worker(&mut lab);
    lab.app
        .model
        .ingest(scope, tg::Event::Failed(tg::Failure::Credentials));
    check(&mut lab, RETRY, CONNECT);
    lab.click("Закрыть");
    lab.click("Заблокировать");
    wait_for_slot(&mut lab);
    assert!(lab.app.client.is_none() && lab.app.page == Page::Unlock);
    *lab.app.entry = "synthetic-local-pass".into();
    lab.click("Разблокировать");
    wait_for_slot(&mut lab);
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1), (RETRY, 0), (&message, 0)]);
    assert_ne!(lab.app.model.scope.generation, scope.generation);
    lab.click(CONNECT);
    assert!(lab.app.client.is_none() && lab.app.job.is_none() && lab.app.model.commands.is_empty());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn idle_and_restore_rejected_workers_keep_their_route_until_slot_switch() {
    let temp = tempfile::tempdir().unwrap();
    let base = crate::lab_dir(&temp).unwrap();
    for (name, route, socks5) in [
        ("direct", DIRECT, None),
        ("proxy", PROXY, Some(ADDRESS.parse().unwrap())),
    ] {
        let mut lab = slot_lab(&base.join(name), true);
        lab.viewport.y = 2400.;
        lab.app.settings.proxy = socks5;
        lab.app.settings.use_ipv6 = socks5.is_some();
        if socks5.is_some() {
            lab.app.proxy = ADDRESS.to_owned();
        }
        attach_idle_worker(&mut lab);
        for auth in [Auth::Offline, Auth::RestoreRejected, Auth::Authorized] {
            lab.app.model.auth = auth;
            if auth != Auth::Authorized {
                lab.app.go(Page::Login);
                lab.wait_for_labels("Повторить подключение", &[(CONNECT, 0)]);
                check_route(&mut lab, route);
            }
            lab.app.go(Page::Settings);
            check_route(&mut lab, route);
            let labels = text(&mut lab);
            for control in [
                "IPv6",
                "Сохранить",
                "Отменить правку",
                "IP:порт или [IPv6]:порт",
                "Прокси SOCKS5",
                ADDRESS,
            ] {
                assert!(!labels.lines().any(|s| s == control), "{control}");
            }
            assert!(lab.app.client.is_some() && lab.app.model.commands.is_empty());
        }
        lab.app.switch(&lab.ctx, 7);
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.settings.active, 7);
        assert!(lab.app.client.is_none());
        assert_eq!(saved_slot(&lab).proxy, socks5);
        assert_eq!(saved_slot(&lab).use_ipv6, socks5.is_some());
        lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
        check_route(&mut lab, route);
        lab.app.go(Page::Settings);
        lab.wait_for_labels("IPv6", &[("Сохранить", 1), ("Прокси SOCKS5", 1)]);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn pending_proxy_edits_block_connect_until_discarded_or_saved() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("route");
    let mut lab = slot_lab(&root, true);
    lab.viewport.y = 2400.;
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
    check_route(&mut lab, DIRECT);
    lab.app.go(Page::Settings);
    check_route(&mut lab, DIRECT);
    lab.click("IPv6");
    assert!(lab.app.settings.use_ipv6);
    lab.app.proxy = ADDRESS.to_owned();
    lab.click("Готово");
    lab.wait_for_labels(EMPTY, &[(CONNECT, 0)]);
    assert_eq!(lab.app.settings.proxy, None);
    lab.app.go(Page::Settings);
    lab.click("Отменить правку");
    assert!(lab.app.proxy.is_empty());
    lab.click("Готово");
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
    lab.app.go(Page::Settings);
    lab.app.proxy = ADDRESS.to_owned();
    lab.click("Сохранить");
    let endpoint = Some(ADDRESS.parse().unwrap());
    assert_eq!(lab.app.settings.proxy, endpoint);
    check_route(&mut lab, PROXY);
    lab.click("Готово");
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
    check_route(&mut lab, PROXY);
    lab.app.go(Page::Settings);
    lab.app.proxy.clear();
    lab.click("Готово");
    lab.wait_for_labels(EMPTY, &[(CONNECT, 0)]);
    lab.app.go(Page::Settings);
    lab.click("Отменить правку");
    assert_eq!(lab.app.proxy, ADDRESS);
    assert_eq!(lab.app.settings.proxy, endpoint);
    lab.app.proxy.clear();
    lab.click("Сохранить");
    assert_eq!(lab.app.settings.proxy, None);
    lab.click("Готово");
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
    check_route(&mut lab, DIRECT);
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn invalid_port_blocks_connect_and_unlock_restores_only_the_saved_ipv6_route() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("ipv6");
    let mut lab = slot_lab(&root, true);
    lab.viewport.y = 2400.;
    lab.app.go(Page::Settings);
    lab.wait_for_labels(
        "IPv6",
        &[("IP:порт или [IPv6]:порт", 1), ("Прокси SOCKS5", 1)],
    );
    lab.click("IPv6");
    let address = "[2001:db8::1]:1080";
    let endpoint = Some(address.parse().unwrap());
    lab.app.proxy = address.to_owned();
    lab.click("Сохранить");
    assert_eq!(lab.app.settings.proxy, endpoint);
    lab.app.proxy = "[2001:db8::1]:0".into();
    lab.click("Сохранить");
    assert!(text(&mut lab).contains("Проверьте адрес и порт SOCKS5."));
    assert_eq!(lab.app.settings.proxy, endpoint);
    lab.click("Готово");
    lab.wait_for_labels(EMPTY, &[(CONNECT, 0)]);
    lab.app.lock(&lab.ctx);
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.page, Page::Unlock);
    assert!(lab.app.proxy.is_empty() && lab.app.local.is_none());
    // Use the real unlock completion to repopulate the editor from the vault.
    *lab.app.entry = "synthetic-local-pass".into();
    lab.click("Разблокировать");
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.page, Page::Login);
    let saved = saved_slot(&lab);
    assert_eq!(saved.proxy, endpoint);
    assert!(saved.use_ipv6);
    assert_eq!(lab.app.settings.proxy, endpoint);
    assert!(lab.app.settings.use_ipv6);
    assert_eq!(lab.app.proxy, address);
    lab.wait_for_labels(EMPTY, &[(CONNECT, 1)]);
    check_route(&mut lab, PROXY);
    lab.app.go(Page::Settings);
    lab.wait_for_labels("IPv6", &[(address, 1), ("Отменить правку", 0)]);
    check_route(&mut lab, PROXY);
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn cancelling_or_correcting_an_invalid_route_leaves_no_stale_error_on_connect() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("invalid-edit");
    let mut lab = slot_lab(&root, true);
    lab.viewport.y = 2400.;
    lab.app.go(Page::Settings);
    lab.app.proxy = ADDRESS.into();
    lab.click("Сохранить");
    let initial = Some(ADDRESS.parse().unwrap());
    for invalid in [
        "192.0.2.27:0",
        "192.0.2.27:65536",
        "0.0.0.0:1080",
        "[ff02::1]:1080",
        "invalid",
    ] {
        lab.app.proxy = invalid.into();
        lab.click("Сохранить");
        assert!(text(&mut lab).contains("Проверьте адрес и порт SOCKS5."));
        assert_eq!(lab.app.settings.proxy, initial);
        lab.click("Отменить правку");
        lab.click("Готово");
        lab.wait_for_labels(
            EMPTY,
            &[
                (CONNECT, 1),
                (PROXY, 1),
                ("Проверьте адрес и порт SOCKS5.", 0),
            ],
        );
        assert_eq!(lab.app.proxy, ADDRESS);
        lab.app.go(Page::Settings);
    }

    // Local form validation must not overwrite an unrelated error, even
    // if the operator corrects and saves without pressing Cancel first.
    let unrelated = "Не удалось сохранить настройки.";
    lab.app.model.fail(unrelated);
    lab.app.proxy = "[::]:1080".into();
    lab.click("Сохранить");
    assert_eq!(lab.app.model.notice.as_deref(), Some(unrelated));
    assert!(text(&mut lab).contains("Проверьте адрес и порт SOCKS5."));
    lab.app.proxy = "192.0.2.27:1081".into();
    lab.click("Сохранить");
    assert_eq!(
        lab.app.settings.proxy,
        Some("192.0.2.27:1081".parse().unwrap())
    );
    lab.click("Готово");
    lab.wait_for_labels(
        EMPTY,
        &[
            (CONNECT, 1),
            (unrelated, 1),
            ("Проверьте адрес и порт SOCKS5.", 0),
        ],
    );
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn the_worker_knows_which_chats_are_on_the_screen() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(&crate::lab_dir(&temp).unwrap().join("shown"), true);
    lab.app.startup.lab = true;
    attach_idle_worker(&mut lab);
    crate::model::fixture::load(&mut lab.app.model, 4, 3);
    let (one, two) = (Some(tg::PeerId(1)), Some(tg::PeerId(2)));
    for (page, primary, secondary, expected) in [
        (Page::Chats, one, None, [one, None]),
        (Page::Chats, two, one, [two, one]),
        (Page::Settings, two, one, [None, None]),
        (Page::Chats, two, None, [two, None]),
    ] {
        lab.app.page = page;
        (lab.app.model.primary, lab.app.model.secondary) = (primary, secondary);
        lab.draw(vec![]);
        assert_eq!(lab.app.client.as_ref().unwrap().shown(), expected);
    }
    // No room for the second one.
    lab.app.model.secondary = one;
    lab.viewport = vec2(500., 700.);
    lab.draw(vec![]);
    assert_eq!(lab.app.client.as_ref().unwrap().shown(), [two, None]);
    // The lock could not be saved: only «Данные скрыты» is drawn.
    lab.app.shield = Some(AfterSave::Lock);
    lab.draw(vec![]);
    assert_eq!(lab.app.client.as_ref().unwrap().shown(), [None, None]);
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
}
