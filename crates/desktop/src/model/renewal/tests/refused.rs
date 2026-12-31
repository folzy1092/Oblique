// SPDX-License-Identifier: GPL-3.0-or-later
//! An open chat about which Telegram does not answer after the return.
use super::*;
use oblique_telegram::folder_projection::lab_folders;
use oblique_telegram::{Dialog, GroupDetails, GroupInfo, GroupKind, GroupRole};

const GROUP: PeerId = PeerId(-1_000_000_000_003);
const SPINNER: &str = "Загружаем сообщения…";

fn with_group() -> Stand {
    let mut s = stand(60);
    let details = GroupDetails {
        kind: GroupKind::Supergroup,
        members: None,
        role: Some(GroupRole::Member),
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    s.m.indices.remove(&OTHER);
    s.m.indices.insert(GROUP, 2);
    s.m.dialogs[2].peer = GROUP;
    s.m.dialogs[2].group = Some(GroupInfo::Active(details).into());
    s.m.folders.book.activate(s.m.scope);
    s
}

/// The connection is back, and its first page names only the first chat.
fn returns(s: &mut Stand) {
    s.m.ingest(s.m.scope, Reply::Auth(Auth::Authorized));
    let page = Reply::Dialogs {
        archived: false,
        dialogs: vec![s.m.dialogs[0].clone()],
        more: true,
    };
    s.m.ingest(s.m.scope, page);
}

/// So many seconds pass. Returns how often Telegram was asked about chats.
fn live(
    s: &mut Stand,
    seconds: std::ops::Range<u64>,
    answer: impl Fn(u64, &[PeerId]) -> Option<Failure>,
) -> usize {
    let start = Instant::now();
    let mut asked = 0;
    for second in seconds {
        s.m.request_folders_at(start + Duration::from_secs(second));
        for command in std::mem::take(&mut s.m.commands) {
            let event = match command {
                Command::Folders { ticket } => Reply::Folders {
                    ticket,
                    result: Ok(lab_folders(&[])),
                    metadata: vec![],
                },
                Command::FolderChats { ticket, ref peers } => {
                    asked += 1;
                    let row = |peer: &PeerId| s.m.dialog(*peer).cloned().unwrap();
                    let rows: Vec<Dialog> = peers.iter().map(row).collect();
                    let result = answer(second, peers).map_or(Ok((rows, vec![])), Err);
                    Reply::FolderChats { ticket, result }
                }
                Command::History { .. } => {
                    s.m.commands.push(command);
                    continue;
                }
                _ => continue,
            };
            s.m.ingest(s.m.scope, event);
        }
    }
    s.rest();
    asked
}

fn history(s: &Stand, peer: PeerId) -> bool {
    let asked = |c: &Command| matches!(c, Command::History { peer: p, .. } if *p == peer);
    s.m.commands.iter().any(asked)
}

#[test]
fn a_group_which_refuses_offers_another_attempt_and_no_endless_spinner() {
    for open_before in [true, false] {
        let mut s = with_group();
        if open_before {
            s.m.open(GROUP);
            s.m.commands.clear();
        }
        s.cut();
        returns(&mut s);
        let closed = |_: u64, peers: &[PeerId]| peers.contains(&GROUP).then_some(Failure::Denied);
        live(&mut s, 0..30, closed);
        if !open_before {
            assert!(s.m.dialog(GROUP).is_some());
            s.m.open(GROUP);
            assert_eq!(live(&mut s, 30..60, closed), 1);
        }
        assert!(s.find(RENEW).is_some() && s.find(SPINNER).is_none());
        assert!(s.find("Telegram пока не показывает этот чат").is_some());
        assert_eq!(
            live(&mut s, 60..3600, closed),
            0,
            "only the button asks again"
        );
        s.click(RENEW);
        assert_eq!(live(&mut s, 3600..3630, |_, _| None), 1);
        assert!(!s.m.untold.contains(&GROUP) && history(&s, GROUP));
    }
}

#[test]
fn an_open_chat_is_renewed_after_the_last_refused_question() {
    let errors = [Failure::Timeout, Failure::Server, Failure::Slow];
    let cases = errors.map(|error| [(error, true), (error, false)]);
    for (error, by_hand) in cases.concat() {
        let mut s = with_group();
        // Both chats beside each other.
        s.size.x = 1400.;
        s.m.split_pick = true;
        s.m.open(GROUP);
        s.m.commands.clear();
        s.cut();
        s.server.insert(61, message(61));
        returns(&mut s);
        // Nothing can be pressed in vain meanwhile.
        s.rest();
        s.click("Предыдущие сообщения");
        assert!(s.requests().is_empty());
        let trouble = |second: u64, _: &[PeerId]| (second < 130).then_some(error);
        live(&mut s, 0..600, trouble);
        // The messages of a person can be read without the answer.
        s.serve_all();
        assert_eq!(s.ids().last(), Some(&61), "{error:?}");
        assert!(s.m.confirmed(PEER, MessageId(60)));
        // For a group the person can press the button, or wait for a while.
        assert!(s.m.untold.contains(&GROUP) && !history(&s, GROUP));
        if by_hand {
            s.click(RENEW);
        }
        let again = if by_hand { 600..630 } else { 600..1200 };
        assert_eq!(live(&mut s, again, trouble), 1, "{error:?}");
        assert!(!s.m.untold.contains(&GROUP) && history(&s, GROUP));
        assert!(s.find(RENEW).is_none());
    }
}
