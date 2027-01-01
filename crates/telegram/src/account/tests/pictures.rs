// SPDX-License-Identifier: GPL-3.0-or-later
//! The queue of pictures beside the real loop of the account. The clock is
//! paused, and every answer of the scripted server comes after its own delay.
use super::*;
use crate::{LoadedPicture, PictureFailure, WantedPicture, picture, wire::FileRefusal};
use f::channels::GetMessages as ChannelMessages;
use f::messages::GetMessages as Messages;
use f::upload::GetFile;
use std::cell::Cell;

const PART: usize = 128 * 1024;
const FIRST: usize = 32 * 1024;
const CHANNEL: PeerId = PeerId(-1_000_000_000_074);

type Answer = (u64, Result<Vec<u8>, RpcFailure>);
type Events = mpsc::Receiver<Event>;

mod abroad;
mod faces;
mod sign_out;
pub(super) mod slow;

struct Window {
    commands: mpsc::Sender<Dispatch>,
    events: Events,
    wanted: Arc<watch::Sender<Vec<WantedPicture>>>,
    asked: Rc<RefCell<Vec<Vec<u8>>>>,
}

impl Window {
    fn want(&self, pictures: &[WantedPicture]) {
        self.wanted.send_replace(pictures.to_vec());
    }

    async fn picture(&mut self) -> (WantedPicture, Result<LoadedPicture, PictureFailure>) {
        loop {
            match self.events.recv().await.unwrap() {
                Event::Picture {
                    photo,
                    file,
                    result,
                } => {
                    let wanted = self.wanted.borrow();
                    let mut same = wanted
                        .iter()
                        .filter(|w| w.picture.id() == photo && w.file == file);
                    return (same.next().expect("nobody asked").clone(), result);
                }
                Event::Repairing | Event::Auth(Auth::Offline) => {
                    panic!("a picture has ended the connection")
                }
                _ => (),
            }
        }
    }

    fn files(&self) -> Vec<GetFile> {
        let asked = self.asked.borrow();
        let files = asked.iter().filter(|call| method(call) == FILE);
        files
            .map(|call| GetFile::from_boxed_bytes(call).unwrap())
            .collect()
    }

    fn count(&self, wanted: u32) -> usize {
        let asked = self.asked.borrow();
        asked.iter().filter(|call| method(call) == wanted).count()
    }

    async fn rest(&mut self, seconds: u64) {
        tokio::time::sleep(Duration::from_millis(seconds * 1000 + 1)).await;
    }

    fn submit(&self, command: Command) {
        let command = Dispatch {
            observed: 1,
            ..disconnected(command)
        };
        self.commands.try_send(command).unwrap();
    }
}

const FILE: u32 = GetFile::CONSTRUCTOR_ID;

fn method(call: &[u8]) -> u32 {
    u32::from_le_bytes(call[..4].try_into().unwrap())
}

/// Delays are in milliseconds. `answer` is asked for files and messages only.
async fn run(
    answer: impl Fn(&[u8]) -> Answer + 'static,
    ui: impl AsyncFnOnce(&mut Window) + 'static,
) {
    let vault = Arc::new(TestVault::default());
    start(&vault, answer, ui).await;
}

thread_local! {
    /// What the server says about the session of the account, and how often it
    /// has been asked for missed updates.
    static ENDED: Cell<Option<Failure>> = const { Cell::new(None) };
    static MISSED: Cell<usize> = const { Cell::new(0) };
}

async fn start(
    vault: &Arc<TestVault>,
    answer: impl Fn(&[u8]) -> Answer + 'static,
    ui: impl AsyncFnOnce(&mut Window) + 'static,
) {
    start_in(vault, Arc::new(crate::wire::Nowhere), answer, ui).await;
}

/// With other data centres than the one of the account.
async fn start_in(
    vault: &Arc<TestVault>,
    centres: Arc<dyn crate::wire::Centres>,
    answer: impl Fn(&[u8]) -> Answer + 'static,
    ui: impl AsyncFnOnce(&mut Window) + 'static,
) {
    let (a, events) = account(vault.clone());
    let c = prepared_fixture(&a, 5, scripted(vec![])).await;
    let channel = t::ChannelForbidden {
        broadcast: true,
        megagroup: false,
        monoforum: false,
        id: 74,
        access_hash: 740,
        title: "Канал".into(),
        until_date: None,
    };
    let channel = e::Chat::ChannelForbidden(channel);
    let known = vec![PeerInfo::from(&channel)];
    c.wire.session.cache_peers(known).await.unwrap();
    c.wire.session.publish(a.vault.as_ref(), 5).unwrap();
    drop(c);
    let (tx, commands) = mpsc::channel(8);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let mut window = Window {
        commands: tx.clone(),
        events,
        wanted: a.wanted.clone(),
        asked: asked.clone(),
    };
    let answer = Rc::new(answer);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let (answer, asked) = (answer.clone(), asked.clone());
        Wire::fixture_far(
            session,
            Box::new(move |call| {
                let (delay, reply) = match method(&call) {
                    f::users::GetUsers::CONSTRUCTOR_ID => (0, Ok(vec![user(5, true)].to_bytes())),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                        let empty = e::updates::Difference::Empty(empty).to_bytes();
                        MISSED.set(MISSED.get() + 1);
                        (
                            0,
                            ENDED.get().map_or(Ok(empty), |e| Err(RpcFailure::Other(e))),
                        )
                    }
                    _ => {
                        asked.borrow_mut().push(call.clone());
                        answer(&call)
                    }
                };
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    reply
                })
            }),
            centres.clone(),
        )
    });
    let ui = async move {
        tx.try_send(disconnected(Command::Connect)).unwrap();
        while !matches!(
            window.events.recv().await,
            Some(Event::Auth(Auth::Authorized))
        ) {}
        ui(&mut window).await;
    };
    tokio::select! {
        biased;
        () = ui => (),
        result = worker => panic!("the worker stopped: {result:?}"),
    }
}

fn media(id: i64, dc: i32, reference: u8, size: usize) -> t::MessageMediaPhoto {
    let photo = t::Photo {
        has_stickers: false,
        id,
        access_hash: id * 10,
        file_reference: vec![reference],
        date: 1,
        sizes: vec![
            t::PhotoSize {
                r#type: "x".into(),
                w: 800,
                h: 600,
                size: size as i32,
            }
            .into(),
        ],
        video_sizes: None,
        dc_id: dc,
    };
    t::MessageMediaPhoto {
        spoiler: false,
        live_photo: false,
        photo: Some(photo.into()),
        ttl_seconds: None,
        video: None,
    }
}

/// Message `id` shows photograph `id`. The home data centre is 2.
fn want_from(peer: PeerId, id: i32, dc: i32, size: usize) -> WantedPicture {
    let picture = picture::of(&media(id.into(), dc, 1, size), false).unwrap();
    let file = picture.file((400, 300)).unwrap();
    WantedPicture {
        peer,
        message: MessageId(id),
        picture,
        file,
        answers: 0,
    }
}

fn want(id: i32, size: usize) -> WantedPicture {
    want_from(PeerId(6), id, 2, size)
}

fn jpeg(size: usize) -> Vec<u8> {
    let mut bytes = vec![7; size];
    bytes[..3].copy_from_slice(b"\xff\xd8\xff");
    bytes
}

fn part(r#type: e::storage::FileType, bytes: &[u8]) -> Vec<u8> {
    let bytes = bytes.to_vec();
    let file = t::upload::File {
        r#type,
        mtime: 0,
        bytes,
    };
    e::upload::File::File(file).to_bytes()
}

fn good(call: &[u8], size: usize) -> Result<Vec<u8>, RpcFailure> {
    let request = GetFile::from_boxed_bytes(call).unwrap();
    let (from, limit) = (request.offset as usize, request.limit as usize);
    assert!(from.is_multiple_of(limit));
    let whole = jpeg(size);
    let bytes = &whole[from..size.min(from + limit)];
    Ok(part(e::storage::FileType::FileJpeg, bytes))
}

fn asked_photo(call: &[u8]) -> i64 {
    let e::InputFileLocation::InputPhotoFileLocation(place) =
        GetFile::from_boxed_bytes(call).unwrap().location
    else {
        panic!("not a photograph")
    };
    place.id
}

fn later() -> RpcFailure {
    RpcFailure::Other(Failure::Timeout)
}

#[tokio::test(start_paused = true)]
async fn a_picture_comes_in_parts_from_the_place_named_in_the_message() {
    let size = PART + 1000;
    let ui = async move |w: &mut Window| {
        w.want(&[want(9, size)]);
        let (_, result) = w.picture().await;
        assert!(*result.ok().unwrap() == *jpeg(size));
        let files = w.files();
        let place = |offset: usize, limit: usize| GetFile {
            precise: false,
            cdn_supported: false,
            location: t::InputPhotoFileLocation {
                id: 9,
                access_hash: 90,
                file_reference: vec![1],
                thumb_size: "x".into(),
            }
            .into(),
            offset: offset as i64,
            limit: limit as i32,
        };
        // The first one is small. The others are, until a multiple of a large
        // one is reached.
        let small = (0..4).map(|n| place(n * FIRST, FIRST));
        let all: Vec<_> = small.chain([place(PART, PART)]).collect();
        assert!(files == all);
        // Told once, although the list still names it.
        w.rest(30).await;
        w.want(&[want(9, size), want(10, size)]);
        assert!(w.picture().await.1.is_ok());
        assert_eq!(w.files().len(), 7);
        // Named again after it had left the list.
        w.want(&[]);
        w.rest(1).await;
        w.want(&[want(9, size)]);
        assert!(w.picture().await.1.is_ok());
        assert_eq!(w.files().len(), 9);
    };
    run(move |call| (50, good(call, size)), ui).await;
}

#[tokio::test(start_paused = true)]
async fn commands_and_pictures_do_not_wait_for_each_other() {
    let history = f::messages::GetHistory::CONSTRUCTOR_ID;
    let answer = move |call: &[u8]| {
        if method(call) == history {
            let rows = t::messages::Messages {
                messages: vec![text(3).into()],
                topics: vec![],
                chats: vec![],
                users: vec![],
            };
            return (2000, Ok(e::messages::Messages::Messages(rows).to_bytes()));
        }
        let slow = asked_photo(call) == 1;
        (if slow { 20_000 } else { 100 }, good(call, 1000))
    };
    let ui = async move |w: &mut Window| {
        w.want(&[want(1, 1000), want(2, 1000)]);
        w.rest(0).await;
        let start = tokio::time::Instant::now();
        w.submit(Command::History {
            request: 1,
            peer: PeerId(6),
            before: None,
        });
        let first = w.picture().await.0;
        assert_eq!(first.message, MessageId(2));
        assert!(start.elapsed() < Duration::from_secs(1));
        while !matches!(w.events.recv().await, Some(Event::History { .. })) {}
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(w.picture().await.0.message, MessageId(1));
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn only_two_load_at_a_time_and_whatever_left_the_screen_stops() {
    let ui = async |w: &mut Window| {
        let all: Vec<_> = (1..=9).map(|id| want(id, 3 * FIRST)).collect();
        w.want(&all);
        w.rest(0).await;
        assert_eq!(w.files().len(), 2);
        // The first one goes on, the second one has left the screen.
        w.want(&[all[8].clone(), all[0].clone()]);
        w.rest(0).await;
        assert_eq!(w.picture().await.0.message, MessageId(1));
        assert_eq!(w.picture().await.0.message, MessageId(9));
        let asked = w
            .asked
            .borrow()
            .iter()
            .map(|c| asked_photo(c))
            .collect::<Vec<_>>();
        assert_eq!(asked.iter().filter(|id| **id == 2).count(), 1);
        assert_eq!(asked.len(), 7);
    };
    run(|call| (1000, good(call, 3 * FIRST)), ui).await;
}

#[tokio::test(start_paused = true)]
async fn a_window_which_takes_nothing_stops_the_queue() {
    let ui = async |w: &mut Window| {
        w.want(&(1..=9).map(|id| want(id, 1000)).collect::<Vec<_>>());
        w.rest(60).await;
        assert_eq!(w.files().len(), 4);
        let first = w.picture().await.1.ok().unwrap();
        w.rest(60).await;
        assert_eq!(w.files().len(), 4);
        // Taking the bytes makes room, dropping the event as well.
        assert_eq!(first.take().len(), 1000);
        w.rest(60).await;
        assert_eq!(w.files().len(), 5);
        drop(w.picture().await);
        w.rest(60).await;
        assert_eq!(w.files().len(), 6);
    };
    run(|call| (10, good(call, 1000)), ui).await;
}

#[tokio::test(start_paused = true)]
async fn a_bad_answer_ends_this_picture_only() {
    use e::storage::FileType::FileJpeg;
    let cdn = t::upload::FileCdnRedirect {
        dc_id: 2,
        file_token: vec![],
        encryption_key: vec![],
        encryption_iv: vec![],
        file_hashes: vec![],
    };
    let cdn = e::upload::File::CdnRedirect(cdn).to_bytes();
    let answers = [
        (Ok(part(FileJpeg, &jpeg(999))), PictureFailure::Gone),
        (Ok(part(FileJpeg, &jpeg(1001))), PictureFailure::Gone),
        (Ok(part(FileJpeg, &[7; 1000])), PictureFailure::Gone),
        // The transport says the same about its own trouble.
        (Ok(vec![1, 2, 3]), PictureFailure::Later),
        (Ok(cdn), PictureFailure::Gone),
        (
            Err(RpcFailure::Other(Failure::Denied)),
            PictureFailure::Gone,
        ),
        (Err(later()), PictureFailure::Later),
        (
            Err(RpcFailure::Other(Failure::Server)),
            PictureFailure::Later,
        ),
        // The account notices this by itself, if it is true.
        (
            Err(RpcFailure::Other(Failure::Revoked)),
            PictureFailure::Later,
        ),
        (
            Err(RpcFailure::File(FileRefusal::Elsewhere)),
            PictureFailure::Elsewhere(900),
        ),
        (
            Err(RpcFailure::File(FileRefusal::Invalid)),
            PictureFailure::Gone,
        ),
    ];
    let count = answers.len() as i32;
    let expected: Vec<_> = answers.iter().map(|(_, failure)| *failure).collect();
    let answers = RefCell::new(answers.map(|(answer, _)| Some(answer)));
    let answer = move |call: &[u8]| {
        let index = asked_photo(call) as usize - 1;
        let bad = answers
            .borrow_mut()
            .get_mut(index)
            .map(|a| a.take().unwrap());
        (10, bad.unwrap_or_else(|| good(call, 1000)))
    };
    let ui = async move |w: &mut Window| {
        for (id, expected) in (1..).zip(expected) {
            w.want(&[want(id, 1000)]);
            assert_eq!(w.picture().await.1.err(), Some(expected), "{id}");
        }
        w.want(&[want(count + 1, 1000)]);
        assert!(w.picture().await.1.is_ok());
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn a_demanded_wait_stops_pictures_and_nothing_else() {
    let first = std::cell::Cell::new(true);
    let answer = move |call: &[u8]| match method(call) {
        FILE if first.take() => (10, Err(RpcFailure::Other(Failure::FloodWait(40)))),
        FILE => (10, good(call, 1000)),
        _ => (10, Err(RpcFailure::Other(Failure::Denied))),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 1000)]);
        w.rest(36).await;
        assert_eq!(w.files().len(), 1);
        // The window tries it again after the rest of the wait.
        let told = w.picture().await.1.err();
        assert!(matches!(told, Some(PictureFailure::Wait(39..=41))));
        w.want(&[]);
        w.rest(0).await;
        w.want(&[want(2, 1000), want(1, 1000)]);
        let asked = tokio::time::Instant::now();
        w.submit(Command::History {
            request: 1,
            peer: PeerId(6),
            before: None,
        });
        while !matches!(w.events.recv().await, Some(Event::HistoryFailed { .. })) {}
        assert!(asked.elapsed() < Duration::from_millis(500));
        assert_eq!(w.files().len(), 1);
        assert!(w.picture().await.1.is_ok() && w.picture().await.1.is_ok());
        assert!(asked.elapsed() < Duration::from_secs(5));
    };
    run(answer, ui).await;
}

/// The message as the server shows it now.
fn fresh(peer: PeerId, id: i32, photo: i64, reference: u8) -> t::Message {
    let mut message = text(id);
    if peer == CHANNEL {
        message.peer_id = t::PeerChannel { channel_id: 74 }.into();
    }
    message.media = Some(media(photo, 2, reference, 1000).into());
    message
}

fn found(peer: PeerId, message: t::Message) -> Vec<u8> {
    let messages = vec![message.into()];
    if peer == CHANNEL {
        let page = t::messages::ChannelMessages {
            inexact: false,
            pts: 1,
            count: 1,
            offset_id_offset: None,
            messages,
            topics: vec![],
            chats: vec![],
            users: vec![],
        };
        return e::messages::Messages::ChannelMessages(page).to_bytes();
    }
    let page = t::messages::Messages {
        messages,
        topics: vec![],
        chats: vec![],
        users: vec![],
    };
    e::messages::Messages::Messages(page).to_bytes()
}

#[tokio::test(start_paused = true)]
async fn an_old_reference_is_renewed_once_from_the_message() {
    for peer in [PeerId(6), CHANNEL] {
        let answer = move |call: &[u8]| {
            if method(call) != FILE {
                return (10, Ok(found(peer, fresh(peer, 9, 9, 2))));
            }
            let GetFile { location, .. } = GetFile::from_boxed_bytes(call).unwrap();
            let e::InputFileLocation::InputPhotoFileLocation(place) = location else {
                panic!("not a photograph")
            };
            let old = place.file_reference == [1];
            let expired = Err(RpcFailure::File(FileRefusal::Expired));
            (10, if old { expired } else { good(call, 1000) })
        };
        let ui = async move |w: &mut Window| {
            let wanted = want_from(peer, 9, 2, 1000);
            w.want(std::slice::from_ref(&wanted));
            assert!(w.picture().await.1.is_ok());
            assert_eq!(w.files().len(), 2);
            let id = vec![t::InputMessageId { id: 9 }.into()];
            let call = w.asked.borrow()[1].clone();
            if peer == CHANNEL {
                let request = ChannelMessages::from_boxed_bytes(&call).unwrap();
                let e::InputChannel::Channel(channel) = request.channel else {
                    panic!("not a channel")
                };
                assert_eq!((channel.channel_id, channel.access_hash), (74, 740));
                assert!(request.id == id);
            } else {
                assert!(Messages::from_boxed_bytes(&call).unwrap().id == id);
            }
            // The new one is kept with the photograph.
            w.want(&[]);
            w.rest(1).await;
            w.want(&[wanted]);
            assert!(w.picture().await.1.is_ok());
            assert_eq!(w.asked.borrow().len(), 4);
        };
        run(answer, ui).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_which_no_longer_shows_the_photograph_gives_no_reference() {
    let message = |photo, reference| fresh(PeerId(6), 9, photo, reference);
    let mut once = message(9, 2);
    let Some(e::MessageMedia::Photo(media)) = &mut once.media else {
        panic!()
    };
    media.ttl_seconds = Some(5);
    let mut other = message(9, 2);
    other.id = 8;
    let same = message(9, 1);
    for closed in [once, other, same, message(8, 2), text(9)] {
        let answer = move |call: &[u8]| match method(call) {
            FILE => (10, Err(RpcFailure::File(FileRefusal::Expired))),
            _ => (10, Ok(found(PeerId(6), closed.clone()))),
        };
        let ui = async |w: &mut Window| {
            w.want(&[want(9, 1000)]);
            assert_eq!(w.picture().await.1.err(), Some(PictureFailure::Gone));
            assert_eq!((w.files().len(), w.count(Messages::CONSTRUCTOR_ID)), (1, 1));
        };
        run(answer, ui).await;
    }
    // Refused again with the new one: no second round.
    let answer = move |call: &[u8]| match method(call) {
        FILE => (10, Err(RpcFailure::File(FileRefusal::Expired))),
        _ => (10, Ok(found(PeerId(6), fresh(PeerId(6), 9, 9, 2)))),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(9, 1000)]);
        assert_eq!(w.picture().await.1.err(), Some(PictureFailure::Gone));
        assert_eq!((w.files().len(), w.count(Messages::CONSTRUCTOR_ID)), (2, 1));
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn nothing_goes_on_after_the_connection_has_ended() {
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 3 * FIRST)]);
        w.rest(1).await;
        assert_eq!(w.files().len(), 1);
        w.submit(Command::Disconnect);
        while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Offline))) {}
        w.rest(60).await;
        assert!(w.events.try_recv().is_err());
        assert_eq!(w.files().len(), 1);
        // The list is still there for the next connection.
        w.submit(Command::Connect);
        while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        assert!(w.picture().await.1.is_ok());
        assert_eq!(w.files().len(), 4);
    };
    run(|call| (5000, good(call, 3 * FIRST)), ui).await;
}
