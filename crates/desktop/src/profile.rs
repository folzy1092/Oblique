use crate::notification_policy::Choices;
use crate::theme::Theme;
use crate::view::View;
use oblique_store::{Error, Record, Store, api_identity};
use oblique_telegram::{self as tg, Credentials, Network, Scope, Telegram};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use zeroize::Zeroizing;

pub fn connect(
    scope: Scope,
    store: Arc<Store>,
    network: Network,
    ctx: eframe::egui::Context,
    command: tg::Command,
) -> Result<Telegram, tg::Failure> {
    let (api_id, mut hash) = api_identity().map_err(|_| tg::Failure::Credentials)?;
    let credentials = Credentials::new(api_id, std::mem::take(&mut *hash))?;
    let client = Telegram::with_profile(
        scope,
        store,
        credentials,
        network,
        Arc::new(move || ctx.request_repaint()),
    )?;
    client.submit(scope, command)?;
    Ok(client)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub theme: Theme,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub import_undo: Vec<crate::appearance::Checkpoint>,
    #[serde(default)]
    pub wallpaper: oblique_wallpaper::Settings,
    pub slots: Vec<u64>,
    pub active: u64,
    pub compact: bool,
    pub quick: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub account_keys: bool,
    /// Missing in the profiles which used to send only with Ctrl+Enter.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enter_sends: bool,
    /// Load a photograph only after a click on it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub photos_by_hand: bool,
    /// Seconds without input before the lock. Zero, or no field, is never.
    #[serde(default, skip_serializing_if = "never")]
    pub auto_lock: u32,
    #[serde(default = "crate::paste_guard::default_enabled")]
    pub paste_guard: bool,
    #[serde(default, skip_serializing_if = "Choices::is_default")]
    pub notices: Choices,
    pub profile: bool,
    pub use_ipv6: bool,
    pub proxy: Option<std::net::SocketAddr>,
}
fn never(seconds: &u32) -> bool {
    *seconds == 0
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            import_undo: Vec::new(),
            wallpaper: Default::default(),
            slots: vec![1],
            active: 1,
            compact: false,
            quick: true,
            account_keys: false,
            enter_sends: true,
            photos_by_hand: false,
            auto_lock: crate::app::idle_lock::DEFAULT,
            paste_guard: crate::paste_guard::default_enabled(),
            notices: Default::default(),
            profile: true,
            use_ipv6: false,
            proxy: None,
        }
    }
}
impl Settings {
    pub fn available(&self) -> Option<u64> {
        (1..=100).find(|slot| !self.slots.contains(slot))
    }
    fn valid(&self) -> bool {
        self.import_undo.len() <= 1024
            && self.slots.len() <= 100
            && self.slots.contains(&self.active)
            && self.slots.iter().all(|s| (1..=100).contains(s))
            && self.slots.iter().collect::<HashSet<_>>().len() == self.slots.len()
    }
}

pub type Drafts = HashMap<i64, String>;
pub(crate) const MAX_DRAFT_PEERS: usize = 4096;
pub(crate) const MAX_DRAFT_BYTES: usize = 16_384;
const MAX_DRAFT_RECORD: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftRecord<D, V> {
    version: u8,
    slot: u64,
    drafts: D,
    view: V,
}

fn decode_drafts(slot: u64, bytes: &[u8]) -> Result<(Drafts, View), Error> {
    if !(1..=100).contains(&slot) || bytes.len() > MAX_DRAFT_RECORD {
        return Err(Error::Corrupt);
    }
    let (drafts, view) = match serde_json::from_slice::<DraftRecord<Drafts, View>>(bytes) {
        Ok(record) if record.version == record.view.draft_version() && record.slot == slot => {
            (record.drafts, record.view)
        }
        Ok(_) => return Err(Error::Corrupt),
        // Old records contain only numeric peer keys. A malformed or newer
        // envelope cannot be mistaken for this map and silently rewritten.
        Err(_) => (
            serde_json::from_slice::<Drafts>(bytes).map_err(|_| Error::Corrupt)?,
            View::default(),
        ),
    };
    if drafts.len() > MAX_DRAFT_PEERS
        || drafts.values().any(|s| s.len() > MAX_DRAFT_BYTES)
        || !view.valid(&drafts)
    {
        return Err(Error::Corrupt);
    }
    Ok((drafts, view))
}

fn read_drafts(store: &Store, slot: u64) -> Result<(Drafts, View), Error> {
    match store.read(Record::Drafts(slot))? {
        Some(bytes) => decode_drafts(slot, &bytes),
        None => Ok((Drafts::new(), View::default())),
    }
}

/// Called only inside the ordered writer or the leased account transaction.
/// Each mark consumes one revision per peer, never its successor.
pub(crate) fn prune_drafts(
    slot: u64,
    peers: &[i64],
    bytes: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let (mut drafts, mut view) = decode_drafts(slot, bytes)?;
    let mut changed = false;
    let mut seen = HashSet::new();
    for &peer in peers {
        if drafts.contains_key(&peer) && seen.insert(peer) {
            view.promote_second(tg::PeerId(peer), &mut drafts);
            changed = true;
        }
    }
    let result = if changed {
        encode_drafts(slot, &drafts, &view)
    } else {
        Ok(Zeroizing::new(bytes.to_vec()))
    };
    for text in drafts.values_mut() {
        zeroize::Zeroize::zeroize(text);
    }
    result
}

pub(crate) fn encode_drafts(
    slot: u64,
    drafts: &Drafts,
    view: &View,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let nonempty: HashMap<_, _> = drafts.iter().filter(|(_, v)| !v.is_empty()).collect();
    if !(1..=100).contains(&slot)
        || !view.valid(drafts)
        || nonempty.len() > MAX_DRAFT_PEERS
        || nonempty.values().any(|v| v.len() > MAX_DRAFT_BYTES)
    {
        return Err(Error::Invalid);
    }
    let bytes = Zeroizing::new(
        serde_json::to_vec(&DraftRecord {
            version: view.draft_version(),
            slot,
            drafts: nonempty,
            view,
        })
        .map_err(|_| Error::Invalid)?,
    );
    if bytes.len() > MAX_DRAFT_RECORD {
        return Err(Error::Invalid);
    }
    Ok(bytes)
}

/// A candidate has no effect on the active account until the source worker
/// has stopped and the replacement preference record is durable.
pub struct Selection {
    pub settings: Settings,
    pub drafts: Drafts,
    pub view: View,
}

impl Selection {
    fn prepare(store: &Store, mut settings: Settings, add: bool) -> Result<Box<Self>, Error> {
        // A gap in the roster must never make old data a new account.
        // Inspect presence only. Session data belongs to the transport.
        if add {
            for slot in settings.available().ok_or(Error::Invalid)?..=100 {
                if !settings.slots.contains(&slot) && store.vacant(slot)? {
                    settings.slots.push(slot);
                    settings.active = slot;
                    return Ok(Box::new(Self {
                        settings,
                        drafts: Drafts::new(),
                        view: View::default(),
                    }));
                }
            }
            return Err(Error::Invalid);
        }
        let slot = settings.active;
        if store.local_status(&[slot])?[0].1 == oblique_store::LocalStatus::MissingOwner {
            return Err(Error::Corrupt);
        }
        let (drafts, view) = read_drafts(store, slot)?;
        Ok(Box::new(Self {
            settings,
            drafts,
            view,
        }))
    }

    pub fn commit(&self, store: &Store, add: bool) -> Result<(), Error> {
        if !self.settings.valid() || (add && !store.vacant(self.settings.active)?) {
            return Err(Error::Invalid);
        }
        let bytes = Zeroizing::new(serde_json::to_vec(&self.settings).map_err(|_| Error::Invalid)?);
        store.write(Record::Preferences, &bytes)
    }
}

/// A bounded, ordered writer separates keystrokes and UI actions from fsync.
/// Every command already has its slot, independent of later account switches.
enum Request {
    Overview(
        Vec<u64>,
        mpsc::Sender<Result<crate::roster::Snapshot, Error>>,
    ),
    Save(Record, Zeroizing<Vec<u8>>),
    Drafts(u64, Zeroizing<Vec<u8>>, Vec<oblique_store::DraftMark>),
    Restore(
        Zeroizing<Vec<u8>>,
        Arc<AtomicBool>,
        mpsc::Sender<Result<(), oblique_migration::Error>>,
    ),
    Read(Scope),
    Prepare(Box<Settings>, bool),
    #[cfg(all(test, feature = "lab"))]
    StopAtBarrier,
    Barrier,
}
pub enum Reply {
    Drafts(Scope, Drafts, View),
    DraftSaved,
    Prepared(Result<Box<Selection>, Error>),
    Saved,
    ReadError(Scope),
    Error(Record),
}
pub struct Local {
    pub store: Arc<Store>,
    queue: mpsc::SyncSender<Request>,
    pub replies: mpsc::Receiver<Reply>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Local {
    pub fn unlock(
        root: &Path,
        pass: Zeroizing<String>,
        create: bool,
        initial: Settings,
        ctx: eframe::egui::Context,
    ) -> Result<(Self, Settings), Error> {
        let store = Arc::new(if create {
            if !initial.valid() {
                return Err(Error::Invalid);
            }
            let bytes = Zeroizing::new(serde_json::to_vec(&initial).map_err(|_| Error::Invalid)?);
            Store::create(root, pass.as_bytes(), &bytes)?
        } else {
            Store::open(root, pass.as_bytes(), false)?
        });
        drop(pass);
        let stored = store.read(Record::Preferences)?.ok_or(Error::Corrupt)?;
        let settings: Settings = serde_json::from_slice(&stored).map_err(|_| Error::Corrupt)?;
        if !settings.valid() {
            return Err(Error::Corrupt);
        }
        Ok((Self::start_writer(store, ctx)?, settings))
    }
    fn start_writer(store: Arc<Store>, ctx: eframe::egui::Context) -> Result<Self, Error> {
        let (tx, requests) = mpsc::sync_channel(16);
        let (out, replies) = mpsc::sync_channel(32);
        let data = store.clone();
        let worker = thread::Builder::new()
            .name("oblique-profile".into())
            .spawn(move || {
                #[cfg(all(test, feature = "lab"))]
                let mut stop_at_barrier = false;
                while let Ok(req) = requests.recv() {
                    let reply = match req {
                        #[cfg(all(test, feature = "lab"))]
                        Request::StopAtBarrier => {
                            stop_at_barrier = true;
                            continue;
                        }
                        #[cfg(all(test, feature = "lab"))]
                        Request::Barrier | Request::Prepare(..) if stop_at_barrier => break,
                        Request::Overview(slots, result) => {
                            if result.send(data.local_status(&slots)).is_ok() {
                                ctx.request_repaint();
                            }
                            continue;
                        }
                        Request::Restore(bytes, cancel, reply) => {
                            let result = if cancel.load(Ordering::Acquire) {
                                Err(oblique_migration::Error::Cancelled)
                            } else {
                                data.write(Record::Preferences, &bytes)
                                    .map_err(|_| oblique_migration::Error::CheckAfterRestart)
                            };
                            let _ = reply.send(result);
                            continue;
                        }
                        Request::Drafts(slot, bytes, marks) => {
                            if data
                                .write_drafts(slot, &bytes, &marks, prune_drafts)
                                .is_ok()
                            {
                                Reply::DraftSaved
                            } else {
                                Reply::Error(Record::Drafts(slot))
                            }
                        }
                        Request::Save(record, bytes) => {
                            if data.write(record, &bytes).is_err() {
                                Reply::Error(record)
                            } else {
                                continue;
                            }
                        }
                        Request::Read(scope) => match read_drafts(&data, scope.account.0) {
                            Ok((drafts, view)) => Reply::Drafts(scope, drafts, view),
                            Err(_) => Reply::ReadError(scope),
                        },
                        Request::Prepare(settings, add) => {
                            Reply::Prepared(Selection::prepare(&data, *settings, add))
                        }
                        Request::Barrier => Reply::Saved,
                    };
                    // After the consumer closes, drain every already accepted write.
                    if out.send(reply).is_ok() {
                        ctx.request_repaint();
                    }
                }
            })
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            store,
            queue: tx,
            replies,
            worker: Some(worker),
        })
    }
    /// A terminated writer cannot satisfy its remaining barriers. Report it
    /// once and only start another writer on an explicit retry.
    pub fn next_reply(&mut self) -> Result<Option<Reply>, Error> {
        if self.worker.is_none() {
            return Ok(None);
        }
        match self.replies.try_recv() {
            Ok(reply) => Ok(Some(reply)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.worker = None;
                Err(Error::Unavailable)
            }
        }
    }
    pub fn recover(&mut self, ctx: &eframe::egui::Context) -> Result<(), Error> {
        if self.worker.is_none() {
            *self = Self::start_writer(self.store.clone(), ctx.clone())?;
        }
        Ok(())
    }
    #[cfg(all(test, feature = "lab"))]
    pub fn stop_at_next_barrier(&self) {
        self.push(Request::StopAtBarrier).unwrap();
    }
    pub fn prepare(&self, current: &Settings, slot: u64, add: bool) -> Result<(), Error> {
        let mut settings = current.clone();
        if add {
            if settings.available() != Some(slot) {
                return Err(Error::Invalid);
            }
        } else {
            settings.active = slot;
        }
        if !settings.valid() || current.active == slot {
            return Err(Error::Invalid);
        }
        self.push(Request::Prepare(Box::new(settings), add))
    }
    fn push(&self, req: Request) -> Result<(), Error> {
        self.queue.try_send(req).map_err(|_| Error::Unavailable)
    }
    fn save(&self, record: Record, data: &impl Serialize) -> Result<(), Error> {
        let bytes = Zeroizing::new(serde_json::to_vec(data).map_err(|_| Error::Invalid)?);
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(Error::Invalid);
        }
        self.push(Request::Save(record, bytes))
    }
    pub fn settings(&self, settings: &Settings) -> Result<(), Error> {
        if !settings.valid() {
            return Err(Error::Invalid);
        }
        self.save(Record::Preferences, settings)
    }
    /// Called on the migration worker while the journal read lock is held.
    /// A queued write alone is not confirmation. Do not publish the restored
    /// settings to the UI until the same writer as all earlier saves responds.
    pub fn restorer(
        &self,
    ) -> impl FnOnce(&Settings, Arc<AtomicBool>) -> Result<(), oblique_migration::Error> + Send + 'static
    {
        use oblique_migration::Error as MigrationError;
        let queue = self.queue.clone();
        move |settings, cancel| {
            if !settings.valid() {
                return Err(MigrationError::ProfileConflict);
            }
            let bytes = Zeroizing::new(
                serde_json::to_vec(settings).map_err(|_| MigrationError::Malformed)?,
            );
            if bytes.len() > 8 * 1024 * 1024 {
                return Err(MigrationError::TooLarge);
            }
            let (tx, rx) = mpsc::channel();
            queue
                .try_send(Request::Restore(bytes, cancel, tx))
                .map_err(|_| MigrationError::Io)?;
            rx.recv().map_err(|_| MigrationError::CheckAfterRestart)?
        }
    }
    #[cfg(test)]
    pub fn drafts(&self, slot: u64, drafts: &Drafts, view: &View) -> Result<(), Error> {
        let marks = drafts
            .iter()
            .filter(|(_, text)| !text.is_empty())
            .map(|(&id, _)| oblique_store::DraftVersion::new(slot, id).at(1))
            .collect();
        self.save_drafts(slot, drafts, view, marks)
    }
    pub fn save_drafts(
        &self,
        slot: u64,
        drafts: &Drafts,
        view: &View,
        marks: Vec<oblique_store::DraftMark>,
    ) -> Result<(), Error> {
        if marks.len() != drafts.values().filter(|text| !text.is_empty()).count() {
            return Err(Error::Invalid);
        }
        self.push(Request::Drafts(
            slot,
            encode_drafts(slot, drafts, view)?,
            marks,
        ))
    }
    pub fn overview(
        &self,
        slots: &[u64],
    ) -> Result<mpsc::Receiver<Result<crate::roster::Snapshot, Error>>, Error> {
        let (send, receive) = mpsc::channel();
        self.push(Request::Overview(slots.to_vec(), send))?;
        Ok(receive)
    }
    pub fn read(&self, scope: Scope) -> Result<(), Error> {
        self.push(Request::Read(scope))
    }
    pub fn flush(&self) -> Result<(), Error> {
        self.push(Request::Barrier)
    }
    pub fn finish(mut self) {
        drop(self.queue);
        drop(self.replies);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) mod cloud_draft;
#[cfg(test)]
mod paired_drafts;
pub(crate) mod self_edit_panel;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_rosters_rejected() {
        assert_eq!(
            Settings {
                slots: vec![1, 3],
                ..Default::default()
            }
            .available(),
            Some(2)
        );
        assert_eq!(
            Settings {
                slots: (1..=100).collect(),
                ..Default::default()
            }
            .available(),
            None
        );
        for slots in [vec![0, 1], vec![1, 1], vec![1, 101], vec![2, 3], vec![]] {
            assert!(
                !Settings {
                    slots,
                    ..Settings::default()
                }
                .valid()
            );
        }
        assert!(
            Settings {
                slots: (1..=100).collect(),
                ..Settings::default()
            }
            .valid()
        );
    }
    #[test]
    fn legacy_drafts_upgrade_and_invalid_view_records_fail_closed() {
        let (drafts, view) = decode_drafts(4, r#"{"-555":"Я🌕"}"#.as_bytes()).unwrap();
        assert_eq!(drafts[&-555], "Я🌕");
        assert!(view.cursor(tg::PeerId(-555)).is_none());
        let valid = r#"{"version":1,"slot":4,"drafts":{"-555":"Я🌕"},"view":{"primary":{"peer":-555,"anchor":[9,0.75]},"secondary":null,"cursors":{"-555":2}}}"#;
        assert!(decode_drafts(4, valid.as_bytes()).is_ok());
        assert!(decode_drafts(3, valid.as_bytes()).is_err());
        for corrupt in [
            valid.replace("version\":1", "version\":2"),
            valid.replace("-555\":2", "-555\":3"),
            valid.replace("[9,0.75]", "[9,-1]"),
            valid.replace("[9,0.75]", "[0,0]"),
            valid.replace("null", r#"{"peer":-555,"anchor":null}"#),
            valid.replace("null", r#"{"peer":9,"anchor":null,"text":"forbidden"}"#),
        ] {
            assert!(decode_drafts(4, corrupt.as_bytes()).is_err());
        }
    }

    #[test]
    fn drafts_and_view_survive_switches_across_seven_slots() {
        use crate::model::{Model, fixture};
        use tg::{AccountId, Auth, Event, MessageId, PeerId};
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap().join("profile");
        #[cfg(not(unix))]
        let root = dir.path().join("profile");
        let open = |create| {
            Local::unlock(
                &root,
                Zeroizing::new("synthetic-local-pass".into()),
                create,
                Settings {
                    slots: (1..=7).collect(),
                    active: 5,
                    ..Settings::default()
                },
                Default::default(),
            )
            .unwrap()
        };
        let (local, _) = open(true);
        let scope = |slot| Scope {
            account: AccountId(slot),
            generation: slot + 1,
        };
        local.read(scope(8)).unwrap();
        for i in 1..=7 {
            let mut values: Drafts = (1..=5000).map(|n| (n, String::new())).collect();
            values.insert(123, format!("🌕 fixture {i}"));
            let mut model = Model::new(scope(i));
            fixture::load_at(&mut model, 123, 50, PeerId(123));
            model.split_pick = true;
            model.open(PeerId(i as i64));
            model.timelines.get_mut(&PeerId(123)).unwrap().anchor =
                Some((MessageId(i as i32), 3.5));
            model.resume.view.set_cursor(PeerId(123), Some(i as usize));
            model.capture_view();
            local.drafts(i, &values, &model.resume.view).unwrap();
        }
        local.finish();
        let (local, settings) = open(false);
        assert_eq!(settings.active, 5);
        for i in (1..=7).rev() {
            local.read(scope(i)).unwrap();
            let Reply::Drafts(s, d, view) = local.replies.recv().unwrap() else {
                panic!()
            };
            assert_eq!(s, scope(i));
            assert_eq!(d.len(), 1);
            let mut restored = Model::new(s);
            restored.stage_view(s, d, view);
            assert!(restored.drafts.is_empty());
            assert!(restored.primary.is_none());
            restored.ingest(s, Event::Auth(Auth::Authorized));
            assert!(restored.primary.is_none());
            assert_eq!(restored.drafts[&123], format!("🌕 fixture {i}"));
            restored.commands.clear();
            let mut source = Model::new(s);
            fixture::load_at(&mut source, 123, 0, PeerId(123));
            restored.indices = source.indices;
            restored.dialogs = source.dialogs;
            restored.restore_view();
            assert_eq!(restored.primary, Some(PeerId(123)));
            assert_eq!(restored.secondary, Some(PeerId(i as i64)));
            assert_eq!(
                restored.timelines[&PeerId(123)].restore_cursor,
                Some(i as usize)
            );
            assert_eq!(
                restored.timelines[&PeerId(123)].anchor,
                Some((MessageId(i as i32), 3.5))
            );
            assert!(restored.timelines.values().all(|t| t.passive));
            assert_eq!(restored.commands.len(), 2);
            assert!(
                restored
                    .commands
                    .iter()
                    .all(|c| matches!(c, tg::Command::History { .. }))
            );
            restored.ingest(s, Event::Auth(Auth::Offline));
            assert!(restored.drafts.is_empty() && restored.timelines.is_empty());
            assert!(restored.primary.is_none() && restored.secondary.is_none());
            assert_eq!(
                restored.resume.drafts(&restored.drafts)[&123],
                format!("🌕 fixture {i}")
            );
        }
        local.finish();
    }
}
