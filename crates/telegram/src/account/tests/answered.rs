// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-QUOTE-01. The window asks for the messages which rows on the screen
//! answer. Synthetic TL only.
use super::*;
use crate::{Answered, GroupInfo};
use grammers_session::types::{ChannelKind, PeerAuth};

const PEER: PeerId = PeerId(6);
const GROUP: PeerId = PeerId(-1_000_000_000_042);

fn ask(peer: PeerId, ids: impl IntoIterator<Item = i32>) -> Command {
    Command::Answered {
        request: 9,
        peer,
        ids: ids.into_iter().map(MessageId).collect(),
    }
}

fn page(messages: Vec<e::Message>, chats: Vec<e::Chat>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages,
        users: vec![user(6, false)],
        chats,
        topics: vec![],
    })
    .to_bytes()
}

type Answers = Result<Vec<(MessageId, Option<Answered>)>, Failure>;

fn told(events: &mut mpsc::Receiver<Event>, chat: PeerId) -> Answers {
    while let Ok(event) = events.try_recv() {
        if let Event::Answered {
            request,
            peer,
            result,
        } = event
        {
            assert_eq!((request, peer), (9, chat));
            return result;
        }
    }
    panic!("no answer")
}

fn lines(answers: Answers) -> Vec<(i32, Option<String>)> {
    let answers = answers.expect("answers");
    let line = |answered: Answered| answered.line.into_string();
    let all = answers.into_iter();
    all.map(|(id, found)| (id.0, found.map(line))).collect()
}

fn line(id: i32, line: &str) -> (i32, Option<String>) {
    (id, Some(line.into()))
}

fn asked(ids: &[e::InputMessage]) -> Vec<i32> {
    let ids = ids.iter().map(|id| match id {
        e::InputMessage::Id(id) => id.id,
        _ => panic!("not a number"),
    });
    ids.collect()
}

async fn group(c: &mut Connected<'_>, info: GroupInfo) {
    let kind = Some(ChannelKind::Megagroup);
    let auth = Some(PeerAuth::from_hash(1));
    let known = PeerInfo::Channel { id: 42, auth, kind };
    c.wire.session.cache_peer(known).await.unwrap();
    c.groups.watch(&[crate::Dialog {
        peer: GROUP,
        group: Some(info.into()),
        title: String::new(),
        preview: String::new(),
        read_inbox_max_id: MessageId(0),
        top_message: MessageId(201),
        unread: 0,
        head: Default::default(),
        unread_mark: None,
        mute: crate::dialog_mute::DialogMute::Unknown,
        pinned: false,
        archived: false,
    }]);
}

#[tokio::test]
async fn every_asked_message_gets_an_answer_and_only_from_this_chat() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        Box::new(|bytes| {
            let q = f::messages::GetMessages::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(asked(&q.id), [3, 4, 5, 8]);
            let mut other = text(4);
            other.peer_id = t::PeerUser { user_id: 7 }.into();
            let mut last = text(8);
            last.message = "два\nслова".into();
            last.ttl_period = Some(60);
            let gone = t::MessageEmpty {
                id: 5,
                peer_id: Some(peer()),
            };
            // The server decides about the order.
            Ok(page(
                vec![last.into(), gone.into(), other.into(), text(3).into()],
                vec![],
            ))
        }),
    )
    .await;
    c.command(ask(PEER, [3, 4, 5, 8])).await.unwrap();
    let answers = told(&mut events, PEER);
    let last = answers.as_ref().ok().unwrap()[3].1.clone().unwrap();
    assert_eq!(last.expires, Some(183));
    assert_eq!(&*last.author.unwrap().name, "Local fixture");
    assert_eq!(
        lines(answers),
        [line(3, "test"), (4, None), (5, None), line(8, "два слова")]
    );
}

#[tokio::test]
async fn copies_which_disagree_show_only_what_both_allow() {
    let mut closed = text(3);
    closed.restriction_reason = Some(vec![]);
    for strict_first in [false, true] {
        let mut copies: Vec<e::Message> = vec![text(3).into(), closed.clone().into()];
        if strict_first {
            copies.reverse();
        }
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let answer = Ok(page(copies, vec![]));
        let script = scripted(vec![(f::messages::GetMessages::CONSTRUCTOR_ID, answer)]);
        let mut c = authorized_fixture(&a, script).await;
        c.command(ask(PEER, [3, 4])).await.unwrap();
        assert_eq!(
            lines(told(&mut events, PEER)),
            [line(3, "Сообщение недоступно"), (4, None)]
        );
    }
}

#[tokio::test]
async fn a_group_is_asked_by_its_own_numbers_until_it_closes() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let closed = e::Chat::ChannelForbidden(t::ChannelForbidden {
        broadcast: false,
        megagroup: true,
        monoforum: false,
        id: 42,
        access_hash: 1,
        title: "Клуб".into(),
        until_date: None,
    });
    let answers = RefCell::new(VecDeque::from([vec![], vec![closed]]));
    let mut c = authorized_fixture(
        &a,
        Box::new(move |bytes| {
            let q = f::channels::GetMessages::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(asked(&q.id), [3]);
            let mut m = text(3);
            m.peer_id = t::PeerChannel { channel_id: 42 }.into();
            let chats = answers.borrow_mut().pop_front().expect("unexpected RPC");
            Ok(page(vec![m.into()], chats))
        }),
    )
    .await;
    group(&mut c, GroupInfo::Partial).await;
    c.command(ask(GROUP, [3])).await.unwrap();
    assert_eq!(lines(told(&mut events, GROUP)), [line(3, "test")]);
    // The second answer says that the group is closed, and nobody asks again.
    for _ in 0..2 {
        let refused = c.command(ask(GROUP, [3])).await;
        assert_eq!(refused, Err(Failure::UnknownPeer));
    }
    assert!(matches!(events.try_recv(), Ok(Event::Groups(_))));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn trouble_with_answered_messages_stays_with_the_request() {
    let get = f::messages::GetMessages::CONSTRUCTOR_ID;
    for failure in [
        Failure::Server,
        Failure::Timeout,
        Failure::Offline,
        Failure::FloodWait(30),
        Failure::Denied,
    ] {
        let script = scripted(vec![(get, Err(RpcFailure::Other(failure)))]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, script).await;
        let result = c.command(ask(PEER, [3])).await;
        // A wait and a refusal go on to the account, which reports them.
        if matches!(failure, Failure::FloodWait(_) | Failure::Denied) {
            assert_eq!(result, Err(failure));
            assert!(events.try_recv().is_err());
            continue;
        }
        assert_eq!(result, Ok(()));
        assert_eq!(told(&mut events, PEER).err(), Some(failure));
    }
    // More than was asked for cannot be the answer.
    let answer = Ok(page(vec![text(3).into(), text(4).into()], vec![]));
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(get, answer)])).await;
    c.command(ask(PEER, [3])).await.unwrap();
    assert_eq!(told(&mut events, PEER).err(), Some(Failure::Protocol));

    let scope = ask(PEER, [3]).failure_scope();
    c.process(Input::Stale(scope)).await.unwrap();
    assert_eq!(told(&mut events, PEER).err(), Some(Failure::Stale));
}

#[test]
fn a_request_for_answered_messages_is_bounded() {
    let all = crate::ANSWERED as i32;
    assert_eq!(ask(PEER, 1..=all).validate(), Ok(()));
    let nobody = PeerId(0);
    for wrong in [
        ask(PEER, 1..=all + 1),
        ask(PEER, []),
        ask(PEER, [3, 0]),
        ask(PEER, [-3]),
        ask(nobody, [3]),
        Command::Answered {
            request: 0,
            peer: PEER,
            ids: vec![MessageId(3)],
        },
    ] {
        assert_eq!(wrong.validate(), Err(Failure::Input));
    }
}
