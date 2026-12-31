//! All bytes and peers are local. Any unexpected request fails the test.
use super::*;
use crate::Document;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROW: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const FILE: u32 = f::upload::GetFile::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;

fn message(dc: i32, reference: u8) -> t::Message {
    let mut row = text(11);
    row.message.clear();
    let file = t::Document {
        id: 42,
        access_hash: 81,
        file_reference: vec![reference],
        date: 120,
        mime_type: "text/plain".to_owned(),
        size: 5,
        thumbs: None,
        video_thumbs: None,
        dc_id: dc,
        attributes: vec![
            t::DocumentAttributeFilename {
                file_name: "note.txt".into(),
            }
            .into(),
        ],
    };
    let mut media = t::MessageMediaDocument::from_bytes(&[0; 4]).unwrap();
    media.document = Some(file.into());
    row.media = Some(media.into());
    row
}

fn rows(row: Option<t::Message>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: row.into_iter().map(Into::into).collect(),
        chats: vec![],
        topics: vec![],
        users: vec![],
    })
    .to_bytes()
}

pub(super) fn full(protected: bool) -> Vec<u8> {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&6i64.to_le_bytes());
    bare.extend_from_slice(&t::PeerSettings::CONSTRUCTOR_ID.to_le_bytes());
    bare.extend_from_slice(&[0; 4]);
    bare.extend_from_slice(&t::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
    bare.extend_from_slice(&[0; 8]);
    let mut info = t::UserFull::from_bytes(&bare).unwrap();
    info.noforwards_peer_enabled = protected;
    e::users::UserFull::Full(t::users::UserFull {
        full_user: info.into(),
        chats: vec![],
        users: vec![user(6, false)],
    })
    .to_bytes()
}

/// The check also learns whether the person forbids to take files out.
fn quiet(events: &mut mpsc::Receiver<Event>) {
    while let Ok(event) = events.try_recv() {
        assert!(matches!(event, Event::Sharing(_)));
    }
}

fn bytes(data: &[u8]) -> Vec<u8> {
    e::upload::File::File(t::upload::File {
        r#type: e::storage::FileType::FileUnknown,
        mtime: 123,
        bytes: data.to_vec(),
    })
    .to_bytes()
}
fn dc() -> i32 {
    grammers_session::SessionData::default().home_dc
}
fn obtain(c: &mut Connected<'_>) -> Document {
    let raw = message(dc(), 1).into();
    c.targets.observe(&raw, 5).unwrap();
    c.targets.documents.get(&raw, dc()).unwrap()
}
fn request(doc: &Document, ticket: &Arc<()>) -> Command {
    Command::Download {
        request: 7,
        document: doc.clone(),
        ticket: Arc::downgrade(ticket),
    }
}

#[tokio::test]
async fn selected_captionless_file_uses_refreshed_reference_and_exact_user_scope() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let initial = rows(Some(message(dc(), 1)));
    let fresh = rows(Some(message(dc(), 2)));
    let script = scripted(vec![
        (HISTORY, Ok(initial)),
        (USER, Ok(full(false))),
        (ROW, Ok(fresh.clone())),
        (FILE, Ok(bytes(b"hello"))),
        (USER, Ok(full(false))),
        (ROW, Ok(fresh)),
    ]);
    let rpc: Script = Box::new(move |raw| {
        match u32::from_le_bytes(raw[..4].try_into().unwrap()) {
            USER => {
                let get = f::users::GetFullUser::from_boxed_bytes(&raw).unwrap();
                assert!(matches!(get.id,e::InputUser::User(u) if u.user_id==6));
            }
            ROW => {
                let get = f::messages::GetMessages::from_boxed_bytes(&raw).unwrap();
                assert!(matches!(get.id.as_slice(), [e::InputMessage::Id(i)] if i.id == 11));
            }
            FILE => {
                let get = f::upload::GetFile::from_boxed_bytes(&raw).unwrap();
                assert!(
                    !get.cdn_supported
                        && !get.precise
                        && get.offset == 0
                        && get.limit == 256 * 1024
                );
                assert!(
                    matches!(get.location, e::InputFileLocation::InputDocumentFileLocation(l)
                    if l.id==42 && l.access_hash==81 && l.file_reference==[2] && l.thumb_size.is_empty())
                );
            }
            HISTORY => (),
            _ => panic!("unexpected call"),
        }
        script(raw)
    });
    let mut c = authorized_fixture(&a, rpc).await;
    c.command(Command::History {
        request: 1,
        peer: PeerId(6),
        before: None,
    })
    .await
    .unwrap();
    let Event::History { messages, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    let doc = messages[0].document.as_ref().unwrap();
    assert_eq!((doc.name(), doc.size()), ("note.txt", 5));
    assert!(messages[0].text.is_empty());
    let consent = Arc::new(());
    c.command(request(doc, &consent)).await.unwrap();
    assert!(
        matches!(events.try_recv(),Ok(Event::Downloaded {document,bytes,ticket})
        if &document==doc && bytes.as_slice()==b"hello" && ticket.ptr_eq(&Arc::downgrade(&consent)))
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn revoked_deleted_stale_and_foreign_selections_never_issue_requests() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let doc = obtain(&mut c);
    let consent = Arc::new(());
    assert!(doc == obtain(&mut c));
    let cancelled = request(&doc, &Arc::new(()));
    assert_eq!(c.command(cancelled).await, Err(Failure::Stale));
    c.targets.deleted(None, &[11]);
    assert_eq!(
        c.command(request(&doc, &consent)).await,
        Err(Failure::Changed)
    );
    let new_doc = obtain(&mut c);
    assert_eq!(
        c.command(request(&doc, &consent)).await,
        Err(Failure::Changed)
    );
    c.transition(Auth::Login).await.unwrap();
    assert_eq!(
        c.command(request(&new_doc, &consent)).await,
        Err(Failure::State)
    );
    c.transition(Auth::Authorized).await.unwrap();
    assert_eq!(
        c.command(request(&new_doc, &consent)).await,
        Err(Failure::Changed)
    );
}

#[tokio::test]
async fn restricted_messages_and_unsupported_media_have_no_export_action() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    for kind in 0..18 {
        let mut row = message(dc(), 1);
        let Some(e::MessageMedia::Document(media)) = &mut row.media else {
            panic!()
        };
        let Some(e::Document::Document(file)) = &mut media.document else {
            panic!()
        };
        match kind {
            0 => row.noforwards = true,
            1 => row.ttl_period = Some(0),
            2 => row.paid_message_stars = Some(2),
            3 => row.fwd_from = Some(t::MessageFwdHeader::from_bytes(&[0; 8]).unwrap().into()),
            4 => row.saved_peer_id = Some(peer()),
            5 => row.restriction_reason = Some(vec![]),
            6 => media.spoiler = true,
            7 => media.nopremium = true,
            8 => media.ttl_seconds = Some(5),
            9 => media.voice = true,
            10 => file.size = 256 * 1024 + 1,
            11 => file.size = -1,
            12 => file.file_reference.clear(),
            13 => file.dc_id += 1,
            14 => file.mime_type = "application/octet-stream".into(),
            15 => {
                file.attributes = vec![
                    t::DocumentAttributeFilename {
                        file_name: "../file.txt".into(),
                    }
                    .into(),
                ]
            }
            16 => row.peer_id = t::PeerChannel { channel_id: 23 }.into(),
            _ => row.via_bot_id = Some(4),
        }
        let raw = row.into();
        c.targets.observe(&raw, 5).unwrap();
        assert!(
            c.targets.documents.get(&raw, dc()).is_none(),
            "variant {kind}"
        );
    }
}

#[tokio::test]
async fn changed_permissions_bad_lengths_unknown_flags_and_cdn_never_release_bytes() {
    let consent = Arc::new(());
    for kind in 0..12 {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let row = rows(Some(message(dc(), 2)));
        let mut script = vec![
            (USER, Ok(full(false))),
            (ROW, Ok(row.clone())),
            (FILE, Ok(bytes(b"hello"))),
            (USER, Ok(full(false))),
            (ROW, Ok(row.clone())),
        ];
        let mut changed = message(dc(), 2);
        match kind {
            0 => script[0].1 = Ok(full(true)),
            1 => script[3].1 = Ok(full(true)),
            2 => script[4].1 = Ok(rows(None)),
            3 => {
                changed.noforwards = true;
                script[4].1 = Ok(rows(Some(changed)));
            }
            4 => {
                changed.id += 1;
                script[1].1 = Ok(rows(Some(changed)));
            }
            5 => {
                changed.peer_id = t::PeerUser { user_id: 7 }.into();
                script[1].1 = Ok(rows(Some(changed)));
            }
            6 => script[2].1 = Ok(bytes(b"hell")),
            7 => script[2].1 = Ok(bytes(b"hello!")),
            8 => script[2].1 = Ok(bytes(&[0xff; 5])),
            9 => script[2].1 = Err(RpcFailure::Other(Failure::Denied)),
            10 => {
                script[2].1 = Ok(e::upload::File::CdnRedirect(t::upload::FileCdnRedirect {
                    dc_id: 1,
                    file_token: vec![],
                    encryption_key: vec![],
                    encryption_iv: vec![],
                    file_hashes: vec![],
                })
                .to_bytes())
            }
            _ => {
                let mut unknown = row;
                let pos = unknown
                    .windows(4)
                    .position(|w| w == t::MessageMediaDocument::CONSTRUCTOR_ID.to_le_bytes())
                    .unwrap();
                unknown[pos + 7] |= 128;
                script[1].1 = Ok(unknown);
            }
        }
        let mut c = authorized_fixture(&a, scripted(script)).await;
        let doc = obtain(&mut c);
        assert!(
            c.command(request(&doc, &consent)).await.is_err(),
            "variant {kind}"
        );
        quiet(&mut events);
    }
}

fn image_message(png: bool, size: usize, dims: (i32, i32)) -> t::Message {
    let mut row = message(dc(), 1);
    let Some(e::MessageMedia::Document(media)) = &mut row.media else {
        panic!()
    };
    let Some(e::Document::Document(file)) = &mut media.document else {
        panic!()
    };
    file.mime_type = if png { "image/png" } else { "image/jpeg" }.into();
    file.size = size as i64;
    file.attributes = vec![
        t::DocumentAttributeImageSize {
            w: dims.0,
            h: dims.1,
        }
        .into(),
        t::DocumentAttributeFilename {
            file_name: if png { "Фото.png" } else { "Фото.jpg" }.into(),
        }
        .into(),
    ];
    row
}

#[tokio::test]
async fn image_selection_rejects_mismatched_metadata_and_special_media() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    for variant in 0..10 {
        let mut row = image_message(
            true,
            64,
            match variant {
                0 => (0, 10),
                1 => (2049, 10),
                2 => (2048, 2048),
                _ => (20, 10),
            },
        );
        let Some(e::MessageMedia::Document(media)) = &mut row.media else {
            panic!()
        };
        let Some(e::Document::Document(file)) = &mut media.document else {
            panic!()
        };
        match variant {
            3 => file.mime_type = "image/jpeg".into(),
            4 => file.attributes.push(e::DocumentAttribute::Animated),
            5 => media.spoiler = true,
            6 => row.noforwards = true,
            7 => file.size = 256 * 1024 + 1,
            8 => file.mime_type = "image/gif".into(),
            9 => file.attributes.push(file.attributes[0].clone()),
            _ => (),
        }
        let raw = row.into();
        c.targets.observe(&raw, 5).unwrap();
        assert!(
            c.targets.documents.get(&raw, dc()).is_none(),
            "variant {variant}"
        );
    }
}

#[tokio::test]
async fn image_download_checks_type_signature_and_permissions_before_release() {
    use e::storage::FileType;
    use image::{ExtendedColorType, ImageEncoder};
    for png in [false, true] {
        let mut picture = vec![];
        if png {
            image::codecs::png::PngEncoder::new(&mut picture)
                .write_image(&[97; 18], 3, 2, ExtendedColorType::Rgb8)
                .unwrap();
        } else {
            image::codecs::jpeg::JpegEncoder::new(&mut picture)
                .write_image(&[97; 18], 3, 2, ExtendedColorType::Rgb8)
                .unwrap();
        }
        for variant in 0..6 {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let original = image_message(png, picture.len(), (3, 2));
            let changed = image_message(png, picture.len(), (2, 3));
            let mut data = picture.clone();
            if variant == 2 {
                data[0] ^= 1;
            }
            let storage = if variant == 1 {
                FileType::FileUnknown
            } else if png {
                FileType::FilePng
            } else {
                FileType::FileJpeg
            };
            let kind = if png {
                crate::DocumentKind::Png
            } else {
                crate::DocumentKind::Jpeg
            };
            let file = e::upload::File::File(t::upload::File {
                r#type: storage,
                mtime: 123,
                bytes: data,
            })
            .to_bytes();
            let script = scripted(vec![
                (USER, Ok(full(false))),
                (ROW, Ok(rows(Some(original.clone())))),
                (FILE, Ok(file)),
                (USER, Ok(full(variant == 3))),
                (
                    ROW,
                    Ok(rows(Some(if variant == 4 {
                        changed
                    } else {
                        original.clone()
                    }))),
                ),
            ]);
            let consent = Arc::new(());
            let mut c = authorized_fixture(&a, script).await;
            let raw = original.into();
            c.targets.observe(&raw, 5).unwrap();
            let doc = c.targets.documents.get(&raw, dc()).unwrap();
            assert_eq!(doc.kind(), kind);
            assert_eq!(doc.dimensions(), Some((3, 2)));
            let cmd = request(&doc, &consent);
            if variant == 5 {
                drop(consent);
            }
            let result = c.command(cmd).await;
            if variant == 0 {
                result.unwrap();
                assert!(
                    matches!(events.try_recv(),Ok(Event::Downloaded{document,bytes,..}) if document==doc && *bytes==picture)
                );
            } else {
                assert!(result.is_err(), "variant {variant}");
            }
            quiet(&mut events);
        }
    }
}

const RANGE: usize = 64 * 1024;
fn ranged_message(size: usize, reference: u8) -> t::Message {
    let mut row = message(dc(), reference);
    let Some(e::MessageMedia::Document(media)) = &mut row.media else {
        panic!()
    };
    let Some(e::Document::Document(file)) = &mut media.document else {
        panic!()
    };
    file.size = size as i64;
    row
}

#[tokio::test]
async fn bounded_ranges_refresh_reference_and_assemble_exact_tail() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for size in [1, RANGE - 1, RANGE, RANGE + 1, 4 * RANGE - 1, 4 * RANGE] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let expected = vec![b'x'; size];
        let mut script = vec![
            (USER, Ok(full(false))),
            (ROW, Ok(rows(Some(ranged_message(size, 2))))),
        ];
        for (i, chunk) in expected.chunks(RANGE).enumerate() {
            script.push((FILE, Ok(bytes(chunk))));
            script.push((USER, Ok(full(false))));
            script.push((ROW, Ok(rows(Some(ranged_message(size, 3 + i as u8))))));
        }
        let execute = scripted(script);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let rpc: Script = Box::new(move |raw| {
            if u32::from_le_bytes(raw[..4].try_into().unwrap()) == FILE {
                let req = f::upload::GetFile::from_boxed_bytes(&raw).unwrap();
                let i = count.fetch_add(1, Ordering::SeqCst);
                assert_eq!(req.offset, (i * RANGE) as i64);
                assert_eq!(
                    req.limit,
                    if size <= RANGE {
                        4 * RANGE as i32
                    } else {
                        RANGE as i32
                    }
                );
                assert!(!req.precise && !req.cdn_supported);
                assert!(
                    matches!(req.location,e::InputFileLocation::InputDocumentFileLocation(l) if l.id==42 && l.file_reference==[2+i as u8])
                );
            }
            execute(raw)
        });
        let mut c = authorized_fixture(&a, rpc).await;
        let raw = ranged_message(size, 1).into();
        c.targets.observe(&raw, 5).unwrap();
        let doc = c.targets.documents.get(&raw, dc()).unwrap();
        let consent = Arc::new(());
        c.command(request(&doc, &consent)).await.unwrap();
        assert!(
            matches!(events.try_recv(),Ok(Event::Downloaded{bytes,document,..}) if bytes.as_slice()==expected.as_slice() && document==doc)
        );
        assert_eq!(calls.load(Ordering::SeqCst), size.div_ceil(RANGE));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn ranges_fail_closed_on_revocation_revision_mtime_type_tail_or_cancel() {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    let size = RANGE + 2;
    for variant in 0..7 {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let first = bytes(&vec![b'a'; RANGE]);
        let raw = ranged_message(size, 1);
        let row = rows(Some(ranged_message(size, 2)));
        let mut script = vec![
            (USER, Ok(full(false))),
            (ROW, Ok(row.clone())),
            (FILE, Ok(first)),
        ];
        if variant != 6 {
            script.push((USER, Ok(full(variant == 0))));
            if variant != 0 {
                script.push((
                    ROW,
                    Ok(rows(Some(ranged_message(
                        if variant == 1 { size + 1 } else { size },
                        3,
                    )))),
                ));
            }
        }
        if (2..=5).contains(&variant) {
            script.push((
                FILE,
                Ok(e::upload::File::File(t::upload::File {
                    r#type: if variant == 3 {
                        e::storage::FileType::FilePng
                    } else {
                        e::storage::FileType::FileUnknown
                    },
                    mtime: if variant == 2 { 124 } else { 123 },
                    bytes: if variant == 4 {
                        vec![b'b']
                    } else {
                        vec![b'b'; 2]
                    },
                })
                .to_bytes()),
            ));
            if variant == 5 {
                script.push((USER, Ok(full(true))));
            }
        }
        let execute = scripted(script);
        let consent = Arc::new(Mutex::new(Some(Arc::new(()))));
        let ticket = Arc::downgrade(consent.lock().unwrap().as_ref().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let holder = consent.clone();
        let rpc: Script = Box::new(move |raw| {
            if u32::from_le_bytes(raw[..4].try_into().unwrap()) == FILE {
                count.fetch_add(1, Ordering::SeqCst);
                if variant == 6 {
                    holder.lock().unwrap().take();
                }
            }
            execute(raw)
        });
        let mut c = authorized_fixture(&a, rpc).await;
        let raw = raw.into();
        c.targets.observe(&raw, 5).unwrap();
        let doc = c.targets.documents.get(&raw, dc()).unwrap();
        assert!(
            c.command(Command::Download {
                request: 7,
                document: doc,
                ticket
            })
            .await
            .is_err(),
            "variant {variant}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            if (2..=5).contains(&variant) { 2 } else { 1 }
        );
        quiet(&mut events);
    }
}

/// Every answer of the scripted server takes `delay` of the paused clock.
/// Returns the events of the command and of a history request after it.
/// The worker may connect only once.
pub(super) async fn slow_server(
    delay: Duration,
    raw: t::Message,
    size: usize,
    command: impl FnOnce(&crate::Message) -> Command,
) -> Vec<Event> {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let mut started = false;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        assert!(!std::mem::replace(&mut started, true), "a reconnect");
        let page = rows(Some(raw.clone()));
        let mut wire = Wire::fixture_active(
            session,
            Box::new(
                move |call| match u32::from_le_bytes(call[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    HISTORY | ROW => Ok(page.clone()),
                    USER => Ok(full(false)),
                    FILE => {
                        let part = f::upload::GetFile::from_boxed_bytes(&call).unwrap();
                        let left = size - part.offset as usize;
                        Ok(bytes(&vec![b'x'; left.min(RANGE)]))
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        );
        wire.delay = delay;
        wire
    });
    let ui = async move {
        let send = |observed, command| {
            let dispatch = Dispatch {
                observed,
                ..disconnected(command)
            };
            tx.try_send(dispatch).unwrap();
        };
        let history = |request| Command::History {
            request,
            peer: PeerId(6),
            before: None,
        };
        send(0, Command::Connect);
        while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        send(1, history(1));
        let row = loop {
            if let Event::History { mut messages, .. } = events.recv().await.unwrap() {
                break messages.remove(0);
            }
        };
        send(1, command(&row));
        send(1, history(2));
        let mut seen = vec![];
        loop {
            let event = events.recv().await.unwrap();
            let done = matches!(event, Event::History { request: 2, .. });
            seen.push(event);
            if done {
                return seen;
            }
        }
    };
    tokio::select! {
        biased;
        seen = ui => seen,
        result = worker => panic!("the worker stopped: {result:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_server_delays_a_file_and_never_ends_the_session() {
    let size = 4 * RANGE;
    for (millis, arrives) in [(1_200, true), (2_600, true), (3_200, false)] {
        let consent = Arc::new(());
        let row = ranged_message(size, 1);
        let seen = slow_server(Duration::from_millis(millis), row, size, |row| {
            request(row.document.as_ref().unwrap(), &consent)
        })
        .await;
        match seen.as_slice() {
            [Event::Downloaded { bytes, .. }, Event::History { .. }] => {
                assert!(arrives && bytes.len() == size);
            }
            [
                Event::DownloadFailed {
                    request: 7,
                    error: Failure::Slow,
                },
                Event::History { .. },
            ] => assert!(!arrives),
            _ => panic!("{millis} ms: {} events", seen.len()),
        }
    }
}

#[tokio::test]
async fn a_full_table_forgets_the_file_seen_longest_ago() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let file = |id: i32| -> e::Message {
        let mut row = message(dc(), 1);
        row.id = id;
        row.into()
    };
    for id in 1..=2048 {
        c.targets.observe(&file(id), 5).unwrap();
    }
    // The first one is on the screen again.
    c.targets.observe(&file(1), 5).unwrap();
    c.targets.observe(&file(2049), 5).unwrap();
    let known = |id| c.targets.documents.get(&file(id), dc()).is_some();
    assert!(known(1) && !known(2) && (3..=2049).all(known));
}

/// The queue of the account must not wait for an answer nobody needs.
#[tokio::test(start_paused = true)]
async fn giving_up_does_not_wait_for_the_request_in_flight() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let raw = rows(Some(message(dc(), 1)));
    let answer = move |call: Vec<u8>| match u32::from_le_bytes(call[..4].try_into().unwrap()) {
        ROW => Ok(raw.clone()),
        USER => Ok(full(false)),
        _ => panic!("unexpected RPC"),
    };
    let mut c = authorized_fixture(&a, Box::new(answer)).await;
    let doc = obtain(&mut c);
    let consent = Arc::new(());
    let command = request(&doc, &consent);
    c.wire.delay = Duration::from_secs(9);
    let started = tokio::time::Instant::now();
    let (result, ()) = tokio::join!(c.command(command), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(consent);
    });
    assert_eq!(result, Err(Failure::Stale));
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// Silence after a good start is a lost connection as well.
#[tokio::test(start_paused = true)]
async fn only_a_recent_answer_means_a_slow_server() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let answer = |_| Ok(vec![user(5, true)].to_bytes());
    let c = authorized_fixture(&a, Box::new(answer)).await;
    let seconds = Duration::from_secs;
    let get = f::users::GetUsers {
        id: vec![e::InputUser::UserSelf],
    };
    for (last, expected) in [
        (0, Failure::Timeout),
        (4, Failure::Timeout),
        (6, Failure::Slow),
        (9, Failure::Slow),
    ] {
        tokio::time::sleep(seconds(60)).await;
        let reads = async {
            c.wire.checked(&get).await?;
            tokio::time::sleep(seconds(last)).await;
            c.wire.checked(&get).await?;
            std::future::pending::<Result<(), Failure>>().await
        };
        assert_eq!(c.wire.within(seconds(10), reads).await, Err(expected));
    }
}
