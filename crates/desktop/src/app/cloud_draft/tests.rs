// SPDX-License-Identifier: GPL-3.0-or-later
//! Native App/host boundary using disposable encrypted profiles and scripted
//! worker echoes only. Most narrow host tests supply deterministic marks;
//! native route tests use the actual Model revision and writer mark chain.
use super::*;
use crate::{Startup, model::fixture, profile::Settings};
use oblique_store::{AccountGuard, DraftVersion, Store};
use std::{
    cell::Cell,
    path::PathBuf,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const PEER: PeerId = PeerId(1);
const OTHER: PeerId = PeerId(2);
const OWNER: i64 = 77;
const PANE: Pane = Pane {
    peer: PEER,
    secondary: false,
};
const PASS: &str = "fixture-only-profile-password";

struct Fixture {
    app: App,
    ctx: Context,
    _dir: tempfile::TempDir,
    root: PathBuf,
    lease: Option<AccountGuard>,
    version: DraftVersion,
    revision: Cell<u64>,
    next_mark: Cell<u64>,
    native_time: f64,
    native_viewport: egui::Vec2,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("profile");
        let ctx = Context::default();
        let mut app = App::new(
            Startup {
                root: root.clone(),
                lab: false,
                #[cfg(feature = "lab")]
                fixture: false,
                #[cfg(feature = "lab")]
                _temp: None,
            },
            &ctx,
        );
        let (local, settings) = Local::unlock(
            &root,
            Zeroizing::new(PASS.into()),
            true,
            Settings::default(),
            ctx.clone(),
        )
        .unwrap();
        let lease = local.store.lease(1).unwrap();
        assert_eq!(
            lease.publish_session(OWNER, b"synthetic session only"),
            Ok(true)
        );
        app.local = Some(local);
        app.settings = settings;
        app.page = super::super::Page::Chats;
        fixture::load(&mut app.model, 3, 5);
        app.model.notify_defaults.owner = Some(PeerId(OWNER));
        app.model.drafts_ready = true;
        app.model.drawn = [Some(PEER), None];
        app.model.drafts.insert(PEER.0, "local".into());
        app.model.drafts.insert(OTHER.0, "other".into());
        app.model.resume.view.set_cursor(PEER, Some(2));
        app.model
            .resume
            .view
            .set_second(OTHER, "paired next".into());
        app.model.resume.view.set_cursor(OTHER, Some(3));
        app.model.draft_changed = false;
        app.model.commands.clear();
        let version = DraftVersion::new(1, PEER.0);
        let other_version = DraftVersion::new(1, OTHER.0);
        let local = app.local.as_mut().unwrap();
        local
            .save_drafts(
                1,
                &app.model.drafts,
                &app.model.resume.view,
                vec![version.at(1), other_version.at(1)],
            )
            .unwrap();
        let started = Instant::now();
        loop {
            match local.next_reply().unwrap() {
                Some(crate::profile::Reply::DraftSaved) => break,
                Some(_) => panic!("synthetic snapshot not committed"),
                None => std::thread::sleep(Duration::from_millis(2)),
            }
            assert!(started.elapsed() < Duration::from_secs(5));
        }
        Self {
            app,
            ctx,
            _dir: dir,
            root,
            lease: Some(lease),
            version,
            revision: Cell::new(1),
            next_mark: Cell::new(3),
            native_time: 0.,
            native_viewport: egui::vec2(1340., 720.),
        }
    }
    fn proof(&self) -> impl Fn(&Model, Pane) -> EditorProof + '_ {
        |_, _| EditorProof {
            revision: self.revision.get(),
            ordinary: true,
        }
    }
    fn issue(&mut self, host: &mut Host, action: panel::view::Action) -> Work {
        let ctx = self.ctx.clone();
        let mut result = None;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let proof = self.proof();
            let (current, local) = editor(
                &self.app.model,
                PANE,
                proof(&self.app.model, PANE),
                self.app.cloud_draft_gate(ui.ctx()),
            )
            .expect("real App admission");
            host.intent = Some(Intent {
                pass: ui.ctx().cumulative_pass_nr(),
                pane: PANE,
                current,
                local,
                action,
            });
            result = host.perform(&self.app, ui.ctx(), proof);
        })
        .drop_without_applying_deltas();
        result.unwrap()
    }
    fn finish(&mut self, host: &mut Host, drained: bool, events: Vec<egui::Event>) {
        let ctx = self.ctx.clone();
        let revision = &self.revision;
        let version = &self.version;
        let next_mark = &self.next_mark;
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                host.finish_ingress(
                    &mut self.app,
                    ui.ctx(),
                    drained,
                    |_, _| EditorProof {
                        revision: revision.get(),
                        ordinary: true,
                    },
                    |model, current| {
                        assert_eq!(current.key.peer, PEER);
                        assert_eq!(model.owner_peer(), Some(PeerId(current.key.owner)));
                        let id = next_mark.get();
                        next_mark.set(id + 2);
                        Ok((id, version.at(id)))
                    },
                    |_| revision.set(revision.get() + 1),
                );
            },
        )
        .drop_without_applying_deltas();
    }
    fn persisted(&self) -> serde_json::Value {
        let bytes = self
            .app
            .local
            .as_ref()
            .unwrap()
            .store
            .read(Record::Drafts(1))
            .unwrap()
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    fn status(&self, host: &Host) -> panel::Status {
        let current = Current {
            key: Key {
                scope: self.app.model.scope,
                peer: PEER,
                owner: self.app.model.owner_peer().unwrap().0,
            },
            revision: self.revision.get(),
            ordinary: true,
        };
        host.panel.status(
            current,
            &Body::new(self.app.model.composer(PEER).to_owned()).unwrap(),
        )
    }
    fn native_setup(&mut self) {
        use oblique_telegram::{NotifyDefaults, dialog_mute::MuteSetting};
        self.app.startup.lab = true;
        // The fixture already owns this synthetic account's positive
        // defaults; don't let the generic Lab reply replace its owner.
        self.app.model.request_notify_defaults();
        self.app.model.notify_defaults = NotifyDefaults {
            users: Some(MuteSetting::Audible),
            groups: Some(MuteSetting::Audible),
            channels: Some(MuteSetting::Audible),
            owner: Some(PeerId(OWNER)),
        };
        for timeline in self.app.model.timelines.values_mut() {
            timeline.passive = true;
        }
        self.app.model.capture_view();
        let marks = self.app.model.draft_marks().unwrap();
        let local = self.app.local.as_mut().unwrap();
        local
            .save_drafts(
                1,
                &self.app.model.drafts,
                &self.app.model.resume.view,
                marks,
            )
            .unwrap();
        let began = Instant::now();
        loop {
            match local.next_reply().unwrap() {
                Some(crate::profile::Reply::DraftSaved) => break,
                Some(_) => panic!("actual model fixture snapshot refused"),
                None => std::thread::sleep(Duration::from_millis(2)),
            }
            assert!(began.elapsed() < Duration::from_secs(5));
        }
        self.app.model.draft_changed = false;
        self.app.model.commands.clear();
        self.app.cloud_draft.test_commands = Some(Vec::new());
    }

    fn native_draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        use eframe::App as _;
        self.native_time += 0.18;
        let mut frame = eframe::Frame::_new_kittest();
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                self.native_viewport,
            )),
            events,
            time: Some(self.native_time),
            focused: true,
            ..Default::default()
        };
        let viewport = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        viewport.focused = Some(true);
        viewport.minimized = Some(false);
        let mut out = self.ctx.run_ui(raw, |ui| {
            self.app.logic(ui.ctx(), &mut frame);
            self.app.ui(ui, &mut frame);
        });
        self.app.output_hook(&self.ctx, &mut out);
        out.textures_delta.clear();
        out
    }

    fn native_click(&mut self, label: &str) {
        let start = Instant::now();
        let mut prior = None;
        let pos = loop {
            let frame = self.native_draw(vec![]);
            let found = frame.shapes.iter().find_map(|s| {
                let egui::Shape::Text(text) = &s.shape else {
                    return None;
                };
                let pos = crate::text_layout_bounds(text).center();
                (text.galley.text() == label && s.clip_rect.contains(pos)).then_some(pos)
            });
            let ready = !self.app.model.draft_changed
                && self.app.save_at.is_none()
                && self.app.draft_writes == 0;
            if ready
                && let (Some(pos), Some(old)) = (found, prior)
                && pos.distance(old) <= 1.
            {
                break pos;
            }
            prior = if ready { found } else { None };
            assert!(
                start.elapsed() < Duration::from_secs(6),
                "missing visible {label}; page={:?}, writer={}, ready={}, changed={}, away={}, auth={:?}, error={}",
                self.app.page,
                self.app.draft_writes,
                self.app.model.drafts_ready,
                self.app.model.draft_changed,
                self.app.model.away,
                self.app.model.auth,
                self.app.save_error
            );
            std::thread::sleep(Duration::from_millis(8));
        };
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        self.native_draw(vec![egui::Event::PointerMoved(pos), button(true)])
            .drop_without_applying_deltas();
        self.native_draw(vec![button(false)])
            .drop_without_applying_deltas();
    }

    fn native_status(&self) -> panel::Status {
        let proof = self.app.model.cloud_draft_proof(PEER);
        let current = Current {
            key: Key {
                scope: self.app.model.scope,
                peer: PEER,
                owner: self.app.model.owner_peer().unwrap().0,
            },
            revision: proof.revision,
            ordinary: proof.ordinary,
        };
        self.app.cloud_draft.panel.status(
            current,
            &Body::new(self.app.model.composer(PEER).to_owned()).unwrap(),
        )
    }

    fn native_command(&mut self) -> oblique_telegram::Command {
        let commands = self.app.cloud_draft.test_commands.as_mut().unwrap();
        assert_eq!(commands.len(), 1, "one actual visible action");
        commands.pop().unwrap()
    }

    fn native_receipt(&mut self, event: Event, drained: bool) {
        let mut event = Some(event);
        let ctx = self.ctx.clone();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            // Script an already scoped worker event and a known exhausted
            // synthetic ingress pass. This is the actual App receive/durable
            // path; the worker's real queue is tested in oblique-telegram.
            self.app.receive(ui.ctx(), event.take().unwrap());
            self.app.cloud_draft_after_poll(ui.ctx(), drained);
        })
        .drop_without_applying_deltas();
    }

    fn reopen(&mut self) -> serde_json::Value {
        drop(self.lease.take());
        self.app.local.take().unwrap().finish();
        let store = Store::open(&self.root, PASS.as_bytes(), false).unwrap();
        let bytes = store.read(Record::Drafts(1)).unwrap().unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.lease.take());
        if let Some(local) = self.app.local.take() {
            local.finish();
        }
    }
}

fn text(value: &str) -> Remote {
    if value.is_empty() {
        Remote::Empty(Some(3))
    } else {
        Remote::Text {
            date: 3,
            body: Body::new(value.into()).unwrap(),
        }
    }
}
fn read(work: Work) -> panel::Read {
    let Work::Read(read) = work else {
        panic!("expected inspect, not mutation")
    };
    read
}
fn write(work: Work) -> panel::Write {
    let Work::Write(write) = work else {
        panic!("expected explicit write")
    };
    write
}
fn echo(host: &mut Host, read: &panel::Read, remote: &str) {
    host.receive(
        read.request.serial(),
        read.request.current,
        Receipt::Read(Ok(text(remote))),
    );
}
fn comparison(f: &mut Fixture, host: &mut Host, remote: &str) -> panel::Read {
    let first = read(f.issue(host, panel::view::Action::Inspect));
    echo(host, &first, remote);
    f.finish(host, true, vec![]);
    first
}

#[test]
fn actual_local_cas_after_two_explicit_reads_and_writer_receipts_preserves_other_entries() {
    for cloud in ["remote 😀", ""] {
        let mut f = Fixture::new();
        let mut host = Host::default();
        let before = f.persisted();
        let ctx = f.ctx.clone();
        // Passive native paint cannot inspect, upload or alter the editor.
        ctx.run_ui(egui::RawInput::default(), |ui| {
            host.draw(
                ui,
                &f.app.model,
                PANE,
                f.proof()(&f.app.model, PANE),
                f.app.cloud_draft_gate(ui.ctx()),
            );
            assert!(host.intent.is_none() && host.waiting.is_none());
        })
        .drop_without_applying_deltas();
        let first = comparison(&mut f, &mut host, cloud);
        assert_eq!(f.app.model.composer(PEER), "local");
        assert_eq!(f.persisted(), before);
        assert!(f.app.model.commands.is_empty());
        let second = read(f.issue(&mut host, panel::view::Action::UseCloud));
        assert_eq!(first.lease.strong_count(), 0);
        echo(&mut host, &second, cloud);
        assert_eq!(f.persisted(), before, "buffered read is not a commit");
        f.finish(&mut host, true, vec![]);
        assert_eq!(f.app.model.composer(PEER), cloud);
        assert_eq!(f.app.model.composer(OTHER), "paired next");
        assert_eq!(f.revision.get(), 2);
        assert_eq!(second.lease.strong_count(), 0);
        assert_eq!(f.status(&host), panel::Status::LocalSaved);
        assert!(!f.app.model.draft_changed && f.app.model.commands.is_empty());
        assert_eq!(
            f.app.model.resume.view.cursor(PEER),
            (!cloud.is_empty()).then_some(cloud.chars().count())
        );
        let after = f.reopen();
        assert_eq!(after["drafts"]["2"], before["drafts"]["2"]);
        assert_eq!(after["view"]["pairs"], before["view"]["pairs"]);
        if cloud.is_empty() {
            assert!(after["drafts"].get("1").is_none());
        } else {
            assert_eq!(after["drafts"]["1"], cloud);
        }
    }
}

#[test]
fn no_commit_when_fifo_is_not_drained_or_raw_input_or_old_writer_remains() {
    for mode in 0..5 {
        let mut f = Fixture::new();
        let mut host = Host::default();
        let before = f.persisted();
        comparison(&mut f, &mut host, "cloud");
        let reread = read(f.issue(&mut host, panel::view::Action::UseCloud));
        echo(&mut host, &reread, "cloud");
        let mut events = vec![];
        match mode {
            0 => (),
            1 => events.push(egui::Event::Text("new input".into())),
            2 => f.app.draft_writes = 1,
            3 => f.app.save_error = true,
            4 => f.app.model.draft_changed = true,
            _ => unreachable!(),
        }
        f.finish(&mut host, mode != 0, events);
        assert_eq!(f.persisted(), before);
        assert_eq!(f.app.model.composer(PEER), "local");
        assert_eq!(f.next_mark.get(), 3, "not even a CAS reservation");
        assert_ne!(f.status(&host), panel::Status::LocalSaved);
        assert_eq!(reread.lease.strong_count(), 0);
    }
}

#[test]
fn stale_same_bytes_wrong_owner_and_duplicate_receipts_do_not_commit() {
    for mode in 0..5 {
        let mut f = Fixture::new();
        let mut host = Host::default();
        let before = f.persisted();
        comparison(&mut f, &mut host, "cloud");
        let reread = read(f.issue(&mut host, panel::view::Action::UseCloud));
        let req = reread.request;
        match mode {
            0 => f.revision.set(2),
            1 => {
                host.before_event(f.app.model.scope, &Event::Owner(PeerId(99)));
                f.app.model.notify_defaults.owner = Some(PeerId(99));
            }
            2 => host.hint(req.current.key),
            3 => host.receive(
                req.serial(),
                Current {
                    key: Key {
                        owner: 99,
                        ..req.current.key
                    },
                    ..req.current
                },
                Receipt::Read(Ok(text("cloud"))),
            ),
            4 => echo(&mut host, &reread, "cloud"),
            _ => unreachable!(),
        }
        if mode != 3 {
            echo(&mut host, &reread, "cloud");
        }
        f.finish(&mut host, true, vec![]);
        assert_eq!(f.persisted(), before);
        assert_eq!(f.app.model.composer(PEER), "local");
        assert_eq!(f.next_mark.get(), 3);
        assert_ne!(f.status(&host), panel::Status::LocalSaved);
    }
}

#[test]
fn one_explicit_upload_then_unknown_or_ack_is_not_a_local_write_or_retry() {
    for outcome in [Outcome::Unconfirmed, Outcome::AcceptedNeedsReadback] {
        let mut f = Fixture::new();
        let mut host = Host::default();
        let before = f.persisted();
        comparison(&mut f, &mut host, "");
        let sent = write(f.issue(&mut host, panel::view::Action::KeepLocal));
        assert_eq!(sent.upload.current(), sent.request.current);
        host.receive(
            sent.request.serial(),
            sent.request.current,
            Receipt::Write(Ok(outcome)),
        );
        f.finish(&mut host, true, vec![]);
        assert_eq!(
            f.status(&host),
            if outcome == Outcome::Unconfirmed {
                panel::Status::Unconfirmed
            } else {
                panel::Status::AcceptedNeedsReadback
            }
        );
        assert_eq!(sent.lease.strong_count(), 0);
        assert_eq!(f.persisted(), before);
        assert_eq!(f.next_mark.get(), 3);
        assert_eq!(f.app.model.composer(PEER), "local");
        f.finish(&mut host, true, vec![]);
        assert!(host.waiting.is_none() && host.intent.is_none() && f.app.model.commands.is_empty());
    }
}

#[test]
fn actual_store_record_mismatch_and_owner_binding_refuse_local_success() {
    for mode in 0..2 {
        let mut f = Fixture::new();
        let mut host = Host::default();
        if mode == 1 {
            // Synthetic current model/worker both claim another owner; the
            // durable slot is still bound to OWNER. Only the Store can reject
            // this otherwise freshly matching comparison.
            f.app.model.notify_defaults.owner = Some(PeerId(99));
        }
        comparison(&mut f, &mut host, "cloud");
        let reread = read(f.issue(&mut host, panel::view::Action::UseCloud));
        if mode == 0 {
            let local = f.app.local.as_ref().unwrap();
            local
                .store
                .write(
                    Record::Drafts(1),
                    br#"{"1":"not the expected local","2":"other"}"#,
                )
                .unwrap();
        }
        let before = f.persisted();
        echo(&mut host, &reread, "cloud");
        f.finish(&mut host, true, vec![]);
        assert_eq!(f.persisted(), before);
        assert_eq!(f.app.model.composer(PEER), "local");
        assert_eq!(f.next_mark.get(), 5, "ran native codec/store gate");
        assert_ne!(f.status(&host), panel::Status::LocalSaved);
    }
}

#[test]
fn raw_pre_poll_and_actual_drawn_pane_fence_revokes_pending_or_hidden_proof() {
    let mut f = Fixture::new();
    let mut host = Host::default();
    let first = comparison(&mut f, &mut host, "cloud");
    let reread = read(f.issue(&mut host, panel::view::Action::UseCloud));
    let ctx = f.ctx.clone();
    ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Text("typed before paint".into())],
            ..Default::default()
        },
        |ui| {
            host.before_poll(&f.app, ui.ctx(), f.proof());
        },
    )
    .drop_without_applying_deltas();
    assert_eq!(reread.lease.strong_count(), 0);
    echo(&mut host, &reread, "cloud");
    f.finish(&mut host, true, vec![]);
    assert_eq!(f.app.model.composer(PEER), "local");
    assert_eq!(first.lease.strong_count(), 0);
    let current = read(f.issue(&mut host, panel::view::Action::Inspect));
    f.app.model.drawn = [None; 2];
    ctx.run_ui(egui::RawInput::default(), |ui| {
        host.after_draw(&f.app, ui.ctx(), f.proof());
    })
    .drop_without_applying_deltas();
    assert_eq!(current.lease.strong_count(), 0);
    assert!(host.pane.is_none());
}

#[test]
fn intent_from_previous_pass_cannot_dispatch() {
    let fixture = Fixture::new();
    let mut host = Host::default();
    let ctx = fixture.ctx.clone();
    ctx.run_ui(egui::RawInput::default(), |ui| {
        let (current, local) = editor(
            &fixture.app.model,
            PANE,
            fixture.proof()(&fixture.app.model, PANE),
            fixture.app.cloud_draft_gate(ui.ctx()),
        )
        .unwrap();
        host.intent = Some(Intent {
            pass: ui.ctx().cumulative_pass_nr(),
            pane: PANE,
            current,
            local,
            action: panel::view::Action::Inspect,
        });
    })
    .drop_without_applying_deltas();
    ctx.run_ui(egui::RawInput::default(), |ui| {
        assert!(
            host.perform(&fixture.app, ui.ctx(), fixture.proof())
                .is_none()
        );
        assert!(
            host.perform(&fixture.app, ui.ctx(), fixture.proof())
                .is_none()
        );
        assert!(host.waiting.is_none());
    })
    .drop_without_applying_deltas();
}

#[test]
fn actual_painted_compare_two_read_route_uses_live_model_mark_and_durable_cas() {
    use oblique_telegram::Command;

    let mut f = Fixture::new();
    f.native_setup();
    let before = f.persisted();
    f.native_draw(vec![]).drop_without_applying_deltas();
    assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
    assert_eq!(f.app.model.composer(PEER), "local");
    f.native_click("Сверить облачный черновик");
    let Command::InspectCloudDraft {
        request: first,
        ref ticket,
    } = f.native_command()
    else {
        panic!("visible compare did not issue actual InspectCloudDraft");
    };
    assert!(ticket.strong_count() > 0);
    assert_eq!(first.current.key.peer, PEER);
    assert_eq!(first.current.key.owner, OWNER);
    assert_eq!(
        first.current.revision,
        f.app.model.cloud_draft_proof(PEER).revision
    );
    f.native_receipt(
        Event::CloudDraftRead {
            request: first,
            result: Ok(text("cloud 😀")),
        },
        true,
    );
    assert_eq!(f.app.model.composer(PEER), "local");
    assert_eq!(f.persisted()["drafts"], before["drafts"]);
    assert!(
        matches!(f.native_status(), panel::Status::Compare(_)),
        "first receipt status {:?}, pane={}, epoch={} expected={}",
        f.native_status(),
        f.app.cloud_draft.pane.is_some(),
        f.app.model.cloud_draft_proof(PEER).revision,
        first.current.revision
    );
    for _ in 0..4 {
        f.native_draw(vec![]).drop_without_applying_deltas();
    }
    assert!(matches!(f.native_status(), panel::Status::Compare(_)));
    assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());

    f.native_click("Заменить локальный облачным");
    let Command::InspectCloudDraft {
        request: second,
        ref ticket,
    } = f.native_command()
    else {
        panic!("explicit cloud choice must issue a fresh read, never a write");
    };
    assert!(ticket.strong_count() > 0 && second.serial > first.serial);
    assert_eq!(second.current, first.current);
    assert_eq!(f.persisted()["drafts"], before["drafts"]);
    f.native_receipt(
        Event::CloudDraftRead {
            request: second,
            result: Ok(text("cloud 😀")),
        },
        true,
    );
    assert_eq!(f.app.model.composer(PEER), "cloud 😀");
    assert_eq!(f.app.model.composer(OTHER), "paired next");
    assert!(f.app.model.cloud_draft_proof(PEER).revision > first.current.revision);
    assert!(!f.app.model.draft_changed);
    let after = f.reopen();
    assert_eq!(after["drafts"]["1"], "cloud 😀");
    assert_eq!(after["drafts"]["2"], before["drafts"]["2"]);
    assert_eq!(after["view"]["pairs"], before["view"]["pairs"]);
}

#[test]
fn actual_painted_keep_local_is_one_typed_write_and_unknown_result_never_retries() {
    use oblique_telegram::Command;

    let mut f = Fixture::new();
    f.native_setup();
    f.native_viewport = egui::vec2(420., 720.);
    let before = f.persisted();
    f.native_click("Сверить облачный черновик");
    let Command::InspectCloudDraft { request: first, .. } = f.native_command() else {
        panic!("inspection is not a write");
    };
    f.native_receipt(
        Event::CloudDraftRead {
            request: first,
            result: Ok(text("cloud")),
        },
        true,
    );
    assert!(
        matches!(f.native_status(), panel::Status::Compare(_)),
        "first receipt status {:?}, pane={}, epoch={} expected={}",
        f.native_status(),
        f.app.cloud_draft.pane.is_some(),
        f.app.model.cloud_draft_proof(PEER).revision,
        first.current.revision
    );
    for _ in 0..4 {
        f.native_draw(vec![]).drop_without_applying_deltas();
    }
    f.native_click("Сохранить локальный в облаке");
    let command = f.native_command();
    let Command::SaveCloudDraft {
        request,
        ref ticket,
        ref upload,
    } = command
    else {
        panic!("explicit keep local did not issue typed SaveCloudDraft");
    };
    assert!(request.serial > first.serial && ticket.strong_count() > 0);
    assert_eq!(request.current, first.current);
    assert_eq!(upload.as_ref().unwrap().current(), first.current);
    f.native_receipt(
        Event::CloudDraftWritten {
            request,
            result: Ok(Outcome::Unconfirmed),
        },
        true,
    );
    assert_eq!(f.app.model.composer(PEER), "local");
    for _ in 0..4 {
        f.native_draw(vec![]).drop_without_applying_deltas();
    }
    assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
    assert_eq!(f.persisted()["drafts"], before["drafts"]);
}

#[test]
fn actual_painted_second_read_refuses_same_byte_new_editor_or_undrained_fifo() {
    use oblique_telegram::Command;

    for mode in 0..2 {
        let mut f = Fixture::new();
        f.native_setup();
        let before = f.persisted();
        f.native_click("Сверить облачный черновик");
        let Command::InspectCloudDraft { request: first, .. } = f.native_command() else {
            panic!("expected actual read");
        };
        f.native_receipt(
            Event::CloudDraftRead {
                request: first,
                result: Ok(text("cloud")),
            },
            true,
        );
        for _ in 0..4 {
            f.native_draw(vec![]).drop_without_applying_deltas();
        }
        f.native_click("Заменить локальный облачным");
        let Command::InspectCloudDraft {
            request: second,
            ref ticket,
        } = f.native_command()
        else {
            panic!("expected actual second read");
        };
        if mode == 0 {
            let ctx = f.ctx.clone();
            ctx.run_ui(egui::RawInput::default(), |ui| {
                f.app
                    .model
                    .update_composer(ui.ctx(), PEER, "local".to_owned());
            })
            .drop_without_applying_deltas();
            assert_ne!(
                f.app.model.cloud_draft_proof(PEER).revision,
                second.current.revision
            );
        }
        f.native_receipt(
            Event::CloudDraftRead {
                request: second,
                result: Ok(text("cloud")),
            },
            mode == 0,
        );
        assert_eq!(f.app.model.composer(PEER), "local");
        assert_eq!(f.persisted()["drafts"], before["drafts"]);
        assert_eq!(ticket.strong_count(), 0);
        assert_ne!(f.native_status(), panel::Status::LocalSaved);
    }
}

#[test]
fn direct_eframe_exit_drops_exact_pending_write_lease_before_app_drop() {
    use eframe::App as _;
    use oblique_telegram::Command;

    let mut f = Fixture::new();
    let mut host = Host::default();
    comparison(&mut f, &mut host, "cloud");
    let queued = f
        .issue(&mut host, panel::view::Action::KeepLocal)
        .into_command();
    let Command::SaveCloudDraft { ref ticket, .. } = queued else {
        panic!("expected externally retained queued mutation");
    };
    assert!(ticket.strong_count() > 0);
    f.app.cloud_draft = host;
    f.app.on_exit(None);
    assert_eq!(
        ticket.strong_count(),
        0,
        "actual exit revokes before App disposal"
    );
    assert!(f.app.local.is_none() && f.app.cloud_draft.waiting.is_none());
}

#[test]
fn actual_scoped_recovery_hint_retires_same_and_ready_comparisons_without_new_read() {
    use oblique_telegram::Command;
    for cloud in ["local", "new cloud"] {
        let mut f = Fixture::new();
        f.native_setup();
        f.native_click("Сверить облачный черновик");
        let Command::InspectCloudDraft { request, .. } = f.native_command() else {
            panic!("expected real read");
        };
        f.native_receipt(
            Event::CloudDraftRead {
                request,
                result: Ok(text(cloud)),
            },
            true,
        );
        assert!(matches!(
            f.native_status(),
            panel::Status::Same | panel::Status::Compare(_)
        ));
        f.native_receipt(Event::CloudDraftHint(request.current.key), true);
        assert_eq!(f.native_status(), panel::Status::Changed);
        for _ in 0..3 {
            f.native_draw(vec![]).drop_without_applying_deltas();
        }
        assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
        assert_eq!(f.app.model.composer(PEER), "local");
    }
}

#[cfg(feature = "lab")]
#[test]
fn actual_actionable_call_receipt_retires_cloud_editor_before_late_read() {
    use oblique_telegram::{Command, IncomingCall};
    let mut f = Fixture::new();
    f.native_setup();
    f.native_click("Сверить облачный черновик");
    let Command::InspectCloudDraft {
        request,
        ref ticket,
    } = f.native_command()
    else {
        panic!("expected actual read");
    };
    assert!(ticket.strong_count() > 0);
    let hint = IncomingCall::lab_decline_hint(f.app.model.scope, OWNER).unwrap();
    f.native_receipt(Event::IncomingCall(Some(hint)), true);
    assert_eq!(ticket.strong_count(), 0);
    assert!(!f.app.cloud_draft.foreground());
    assert!(f.app.model.cloud_draft_competing_call());
    f.native_receipt(
        Event::CloudDraftRead {
            request,
            result: Ok(text("late cloud")),
        },
        true,
    );
    let visible = (0..4).any(|_| {
        f.native_draw(vec![]).shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Отклонить"
            && s.clip_rect.contains(crate::text_layout_bounds(t).center()))
        })
    });
    assert!(
        visible,
        "call route={} modal={} owner={:?} current={} surface={}",
        f.app.shared_history_route_allowed(),
        crate::chats::calls::modal_free(&f.app.model),
        f.app.model.owner_peer(),
        f.app.model.cloud_draft_competing_call(),
        f.app.model.call_surface_active
    );
    assert!(!f.app.cloud_draft.foreground());
    assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
}

#[cfg(feature = "lab")]
#[test]
fn actual_cloud_foreground_revokes_competing_stale_call_intent_before_submit() {
    use oblique_telegram::{Command, IncomingCall};
    let mut f = Fixture::new();
    f.native_setup();
    f.native_click("Сверить облачный черновик");
    let _draft = f.native_command();
    assert!(f.app.cloud_draft.foreground());
    // Simulate a stale renderer Model still holding an offer before the
    // normal App receive hook invalidates the editor. The actual submit and
    // raw route guards must each refuse this overlapping private action.
    let scope = f.app.model.scope;
    f.app.model.ingest(
        scope,
        Event::IncomingCall(IncomingCall::lab_decline_hint(scope, OWNER)),
    );
    f.app.model.call_surface_active = true;
    assert!(crate::chats::calls::begin(&mut f.app.model));
    let command = f.app.model.commands.pop().unwrap();
    let Command::DeclineIncoming {
        request,
        ref intent,
    } = command
    else {
        panic!("expected actual call action");
    };
    assert!(crate::chats::calls::admits(&f.app.model, request, intent));
    let before = f.app.start.let_through;
    f.app.submit(command);
    assert_eq!(f.app.start.let_through, before);
    f.ctx
        .run_ui(egui::RawInput::default(), |ui| {
            f.app.revoke_call_decline(ui.ctx());
        })
        .drop_without_applying_deltas();
    assert!(!f.app.model.call_surface_active);
}

#[test]
fn actual_notice_without_authority_does_not_block_cloud_comparison() {
    use oblique_telegram::{Command, IncomingCall};
    let mut f = Fixture::new();
    f.native_setup();
    f.native_click("Сверить облачный черновик");
    let Command::InspectCloudDraft {
        request,
        ref ticket,
    } = f.native_command()
    else {
        panic!("expected real read");
    };
    let hint = IncomingCall::notice_only(
        false,
        std::time::SystemTime::now() + Duration::from_secs(30),
        Instant::now() + Duration::from_secs(30),
    );
    f.native_receipt(Event::IncomingCall(Some(hint)), true);
    assert!(!f.app.model.cloud_draft_competing_call());
    assert!(ticket.strong_count() > 0);
    f.native_receipt(
        Event::CloudDraftRead {
            request,
            result: Ok(text("cloud")),
        },
        true,
    );
    assert!(matches!(f.native_status(), panel::Status::Compare(_)));
    assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
}

#[test]
fn actual_poll_contact_and_settings_routes_revoke_pending_draft_receipts() {
    use oblique_telegram::{Command, TextKind};
    for mode in 0..3 {
        let mut f = Fixture::new();
        f.native_setup();
        f.native_click("Сверить облачный черновик");
        let Command::InspectCloudDraft {
            request,
            ref ticket,
        } = f.native_command()
        else {
            panic!("expected actual read");
        };
        match mode {
            0 => {
                #[cfg(feature = "lab")]
                {
                    f.app.model.offline_fixture = false;
                }
                let row = &mut f.app.model.timelines.get_mut(&PEER).unwrap().rows[2];
                row.text_kind = TextKind::Poll;
                let id = row.id;
                crate::chats::poll::begin(&mut f.app.model, PEER, id);
                assert!(f.app.model.poll.is_some());
            }
            1 => {
                // The built-in synthetic contacts list already contains
                // OTHER; adding an existing contact correctly opens nothing.
                assert!(f.app.model.contacts.listed(PEER).is_none());
                assert!(f.app.model.may_ask_about(PEER));
                f.app.model.begin_adding(
                    PEER,
                    "Fixture",
                    egui::Id::unique("open"),
                    egui::Id::unique("fallback"),
                );
                assert!(f.app.model.contacts.people.modal_open());
            }
            2 => f.app.go(super::super::Page::Settings),
            _ => unreachable!(),
        }
        f.native_receipt(
            Event::CloudDraftRead {
                request,
                result: Ok(text("late cloud")),
            },
            true,
        );
        assert_eq!(ticket.strong_count(), 0);
        assert!(!f.app.cloud_draft.foreground());
        assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
        assert_eq!(f.app.model.composer(PEER), "local");
    }
}

#[test]
fn actual_sync_transition_retires_both_cloud_and_mention_proofs() {
    use oblique_telegram::{
        Command,
        folder_projection::{DialogMetadata, Kind},
    };
    let mut f = Fixture::new();
    f.native_setup();
    let metadata = || {
        Event::FolderMetadata(vec![DialogMetadata {
            peer: PEER,
            kind: Kind::Contact,
            has_unread_mention: Some(true),
            activity: Some((5, 23)),
        }])
    };
    let mention = |m: &Model| {
        m.folders
            .current_mention(m.dialog(PEER).unwrap(), !m.sync_delayed)
    };
    f.native_receipt(metadata(), true);
    assert!(mention(&f.app.model));
    f.native_click("Сверить облачный черновик");
    let Command::InspectCloudDraft {
        request,
        ref ticket,
    } = f.native_command()
    else {
        panic!("expected actual read");
    };
    f.native_receipt(Event::SyncDelayed(true), true);
    f.native_receipt(metadata(), true);
    f.native_receipt(Event::SyncDelayed(false), true);
    assert!(!mention(&f.app.model));
    assert_eq!(ticket.strong_count(), 0);
    f.native_receipt(
        Event::CloudDraftRead {
            request,
            result: Ok(text("late cloud")),
        },
        true,
    );
    assert!(!f.app.cloud_draft.foreground());
    f.native_receipt(metadata(), true);
    assert!(mention(&f.app.model));
    assert!(f.app.cloud_draft.test_commands.as_ref().unwrap().is_empty());
}
