use crate::theme::Theme;
use oblique_store::{Error, Record, Store, api_identity};
use oblique_telegram::{
    self as tg, AccountId, Credentials, Network, Scope, Telegram, Vault, VaultError,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use zeroize::Zeroizing;

struct Lease {
    _guard: oblique_store::AccountGuard,
    store: Arc<Store>,
    slot: AccountId,
}

impl Lease {
    fn record(&self, account: AccountId, record: tg::Record) -> Result<Record, VaultError> {
        if account != self.slot {
            return Err(VaultError::Locked);
        }
        Ok(match record {
            tg::Record::Session => Record::Session(account.0),
            tg::Record::Outbox => Record::Outbox(account.0),
            tg::Record::Owner => Record::Owner(account.0),
        })
    }
}

fn vault_error(e: Error) -> VaultError {
    match e {
        Error::Locked => VaultError::Locked,
        Error::Corrupt | Error::Invalid => VaultError::Corrupt,
        _ => VaultError::Unavailable,
    }
}
impl Vault for Lease {
    fn load(
        &self,
        account: AccountId,
        record: tg::Record,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let key = self.record(account, record)?;
        let value = self.store.read(key).map_err(vault_error)?;
        if record == tg::Record::Owner && value.is_none() {
            for data in [Record::Session(account.0), Record::Drafts(account.0)] {
                if self.store.read(data).map_err(vault_error)?.is_some() {
                    // A missing binding on a populated slot must never let a
                    // fresh login claim an earlier identity's conversations.
                    return Err(VaultError::Corrupt);
                }
            }
        }
        Ok(value)
    }
    fn commit(
        &self,
        account: AccountId,
        record: tg::Record,
        data: &[u8],
    ) -> Result<(), VaultError> {
        self.store
            .write(self.record(account, record)?, data)
            .map_err(vault_error)
    }
    fn erase(&self, account: AccountId, record: tg::Record) -> Result<(), VaultError> {
        self.store
            .remove(self.record(account, record)?)
            .map_err(vault_error)
    }
}

pub fn connect(
    scope: Scope,
    store: Arc<Store>,
    network: Network,
    ctx: eframe::egui::Context,
) -> Result<Telegram, tg::Failure> {
    let (api_id, mut hash) = api_identity().map_err(|_| tg::Failure::Credentials)?;
    let credentials = Credentials::new(api_id, std::mem::take(&mut *hash))?;
    let lease = Arc::new(Lease {
        _guard: store.lease(scope.account.0).map_err(vault_error)?,
        store,
        slot: scope.account,
    });
    let client = Telegram::with_wakeup(
        scope,
        lease,
        credentials,
        network,
        Arc::new(move || ctx.request_repaint()),
    )?;
    client.submit(scope, tg::Command::Connect)?;
    Ok(client)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub theme: Theme,
    #[serde(default)]
    pub wallpaper: oblique_wallpaper::Settings,
    pub slots: Vec<u64>,
    pub active: u64,
    pub compact: bool,
    pub quick: bool,
    pub profile: bool,
    pub use_ipv6: bool,
    pub proxy: Option<std::net::SocketAddr>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            wallpaper: Default::default(),
            slots: vec![1],
            active: 1,
            compact: false,
            quick: true,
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
        self.slots.len() <= 100
            && self.slots.contains(&self.active)
            && self.slots.iter().all(|s| (1..=100).contains(s))
            && self.slots.iter().collect::<HashSet<_>>().len() == self.slots.len()
    }
}

pub type Drafts = HashMap<i64, String>;

/// A bounded, ordered writer separates keystrokes and UI actions from fsync.
/// Every command already has its slot, independent of later account switches.
enum Request {
    Save(Record, Zeroizing<Vec<u8>>),
    Read(u64),
    Barrier,
}
pub enum Reply {
    Drafts(u64, Drafts),
    Saved,
    ReadError(u64),
    Error,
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
        let (tx, requests) = mpsc::sync_channel(16);
        let (out, replies) = mpsc::sync_channel(32);
        let data = store.clone();
        let worker = thread::spawn(move || {
            while let Ok(req) = requests.recv() {
                let reply = match req {
                    Request::Save(record, bytes) => {
                        if data.write(record, &bytes).is_ok() {
                            continue;
                        }
                        Reply::Error
                    }
                    Request::Read(slot) => match data.read(Record::Drafts(slot)) {
                        Ok(None) => Reply::Drafts(slot, Drafts::new()),
                        Ok(Some(bytes)) => match serde_json::from_slice::<Drafts>(&bytes) {
                            Ok(drafts)
                                if drafts.len() <= 4096
                                    && drafts.values().all(|s| s.len() <= 16384) =>
                            {
                                Reply::Drafts(slot, drafts)
                            }
                            _ => Reply::ReadError(slot),
                        },
                        Err(_) => Reply::ReadError(slot),
                    },
                    Request::Barrier => Reply::Saved,
                };
                // After the consumer closes, drain every already accepted write.
                if out.send(reply).is_ok() {
                    ctx.request_repaint();
                }
            }
        });
        Ok((
            Self {
                store,
                queue: tx,
                replies,
                worker: Some(worker),
            },
            settings,
        ))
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
    pub fn drafts(&self, slot: u64, drafts: &Drafts) -> Result<(), Error> {
        let nonempty: HashMap<_, _> = drafts.iter().filter(|(_, v)| !v.is_empty()).collect();
        if !(1..=100).contains(&slot)
            || nonempty.len() > 4096
            || nonempty.values().any(|v| v.len() > 16384)
        {
            return Err(Error::Invalid);
        }
        self.save(Record::Drafts(slot), &nonempty)
    }
    pub fn read(&self, slot: u64) -> Result<(), Error> {
        self.push(Request::Read(slot))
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
    fn lease_rejects_another_slot_and_drafts_survive_a_switch() {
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
        let lease = Lease {
            _guard: local.store.lease(2).unwrap(),
            store: local.store.clone(),
            slot: AccountId(2),
        };
        assert_eq!(
            lease.erase(AccountId(1), tg::Record::Session),
            Err(VaultError::Locked)
        );
        assert!(
            lease
                .load(AccountId(2), tg::Record::Owner)
                .unwrap()
                .is_none()
        );
        for data in [Record::Drafts(2), Record::Session(2)] {
            local.store.write(data, b"synthetic").unwrap();
            assert!(matches!(
                lease.load(AccountId(2), tg::Record::Owner),
                Err(VaultError::Corrupt)
            ));
            local.store.remove(data).unwrap();
        }
        assert!(local.store.lease(2).is_err());
        drop(lease);
        assert!(local.store.lease(2).is_ok());
        local.read(8).unwrap();
        for i in 1..=7 {
            let mut values: Drafts = (1..=5000).map(|n| (n, String::new())).collect();
            values.insert(123, format!("fixture {i}"));
            local.drafts(i, &values).unwrap();
        }
        local.finish();
        let (local, settings) = open(false);
        assert_eq!(settings.active, 5);
        for i in (1..=7).rev() {
            local.read(i).unwrap();
            let Reply::Drafts(s, d) = local.replies.recv().unwrap() else {
                panic!()
            };
            assert_eq!(s, i);
            assert_eq!(d.len(), 1);
            assert_eq!(d[&123], format!("fixture {i}"));
        }
        local.finish();
    }
}
