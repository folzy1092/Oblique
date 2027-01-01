//! Private Grammers session. Only this worker sees the serialized state.
//! Login challenges are memory-only. There is no tdata or plain SQLite path.
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use grammers_session::types::{
    ChannelState, DcOption, PeerId as Id, PeerInfo, UpdateState, UpdatesState,
};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::{AccountId, Failure, Record, Vault, VaultError};

mod retention;

const VERSION: u8 = 1;
const MAX_PEERS: usize = 40_000;
pub(crate) const MAX_RECORD: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    account: AccountId,
    api_id: i32,
    home: i32,
    dcs: HashMap<i32, DcOption>,
    peers: HashMap<Id, PeerInfo>,
    #[serde(skip)]
    retention: retention::Retention,
    owner: Option<Id>,
    state: UpdatesState,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        for option in self.dcs.values_mut() {
            option.auth_key.zeroize();
        }
    }
}

// Grammers 0.12 performs arithmetic eagerly in its bare ID constructors.
// Guard signed input first and let the library enforce the actual TL ranges.
pub(crate) fn channel_id(id: i64) -> Option<Id> {
    if id <= 0 || id.checked_add(1_000_000_000_000).is_none() {
        return None;
    }
    Id::channel(id)
}

pub(crate) fn chat_id(id: i64) -> Option<Id> {
    if id <= 0 {
        return None;
    }
    Id::chat(id)
}

pub(crate) fn checked_id(peer: &PeerInfo) -> Option<Id> {
    match peer {
        PeerInfo::Chat { id } => chat_id(*id),
        PeerInfo::Channel { id, .. } => channel_id(*id),
        PeerInfo::User { id, .. } => Id::user(*id),
    }
}

impl Snapshot {
    fn new(account: AccountId, api_id: i32) -> Self {
        let session = SessionData::default();
        Self {
            version: VERSION,
            account,
            api_id,
            home: session.home_dc,
            dcs: session.dc_options,
            peers: HashMap::new(),
            retention: Default::default(),
            owner: None,
            state: session.updates_state,
        }
    }

    fn validate(&self, account: AccountId, api_id: i32) -> Result<(), VaultError> {
        let mut channels = HashSet::new();
        let mut owner = None;
        if self.account != account
            || self.api_id != api_id
            || self.version != VERSION
            || self.dcs.len() > 32
            || self.peers.len() > MAX_PEERS
            || self.state.channels.len() > MAX_PEERS
            || self.home <= 0
            || !self
                .dcs
                .get(&self.home)
                .is_some_and(|dc| dc.auth_key.is_some())
            || self.dcs.iter().any(|(&id, dc)| id <= 0 || id != dc.id)
            || [
                self.state.pts,
                self.state.qts,
                self.state.date,
                self.state.seq,
            ]
            .iter()
            .any(|v| *v < 0)
            || self
                .state
                .channels
                .iter()
                .any(|c| channel_id(c.id).is_none() || c.pts < 0 || !channels.insert(c.id))
        {
            return Err(VaultError::Corrupt);
        }
        for (&id, peer) in &self.peers {
            if checked_id(peer) != Some(id) {
                return Err(VaultError::Corrupt);
            }
            if matches!(
                peer,
                PeerInfo::User {
                    is_self: Some(true),
                    ..
                }
            ) && owner.replace(id).is_some()
            {
                return Err(VaultError::Corrupt);
            }
        }
        if self.owner.is_none() || owner != self.owner {
            return Err(VaultError::Corrupt);
        }
        Ok(())
    }

    fn cache(&mut self, peer: PeerInfo) -> Result<(), VaultError> {
        let id = checked_id(&peer).ok_or(VaultError::Corrupt)?;
        if matches!(
            peer,
            PeerInfo::User {
                is_self: Some(true),
                ..
            }
        ) {
            if self.owner.is_some_and(|owner| owner != id) {
                return Err(VaultError::Corrupt);
            }
            self.owner = Some(id);
        } else if self.owner == Some(id) {
            // An empty or min user in a later update must not undo a verified identity.
            return Ok(());
        }
        self.retention.cache(&mut self.peers, self.owner, id, peer)
    }
}

pub(crate) struct AccountSession(Mutex<Snapshot>);

#[cfg(test)]
type OwnerLockProbe = Option<Box<dyn FnOnce()>>;
#[cfg(test)]
thread_local! {
    static OWNER_LOCK_PROBE: std::cell::RefCell<OwnerLockProbe> = const { std::cell::RefCell::new(None) };
}

struct Checkpoint {
    peer_revision: u64,
    account: AccountId,
    owner: i64,
    bytes: Zeroizing<Vec<u8>>,
}

impl AccountSession {
    /// Only an in-memory login attempt until the verified owner commits.
    pub(crate) fn fresh(account: AccountId, api_id: i32) -> Self {
        Self(Mutex::new(Snapshot::new(account, api_id)))
    }

    pub(crate) fn open(
        vault: &dyn Vault,
        account: AccountId,
        api_id: i32,
    ) -> Result<Self, VaultError> {
        let data = if let Some(bytes) = vault.load(account, Record::Session)? {
            if bytes.len() > MAX_RECORD {
                return Err(VaultError::Corrupt);
            }
            let mut data: Snapshot =
                serde_json::from_slice(&bytes).map_err(|_| VaultError::Corrupt)?;
            data.validate(account, api_id)?;
            data.retention.restore(data.peers.keys().copied());
            data
        } else {
            Snapshot::new(account, api_id)
        };
        Ok(Self(Mutex::new(data)))
    }

    fn lock(&self) -> Result<MutexGuard<'_, Snapshot>, VaultError> {
        self.0.lock().map_err(|_| VaultError::Unavailable)
    }

    pub(crate) fn owner(&self) -> Result<Option<i64>, VaultError> {
        let data = self.lock()?;
        #[cfg(test)]
        OWNER_LOCK_PROBE.with(|probe| {
            // A one-shot fixture can inject a pending packet while the actual
            // ownership mutex is held. Never runs in production.
            if let Some(observe) = probe.borrow_mut().take() {
                observe();
            }
        });
        Ok(data.owner.and_then(Id::bare_id))
    }

    #[cfg(test)]
    pub(crate) fn after_owner_lock_once(observe: impl FnOnce() + 'static) {
        OWNER_LOCK_PROBE.with(|probe| {
            assert!(probe.borrow_mut().replace(Box::new(observe)).is_none());
        });
    }

    /// Nothing else can replace a known owner.
    #[cfg(test)]
    pub(crate) fn replace_owner(&self, id: i64) {
        self.lock().unwrap().owner = Id::user(id);
    }

    fn encode(&self) -> Result<Checkpoint, VaultError> {
        let data = self.lock()?;
        data.validate(data.account, data.api_id)?;
        let peer_revision = data.retention.revision;
        let account = data.account;
        let owner = data
            .owner
            .and_then(Id::bare_id)
            .ok_or(VaultError::Corrupt)?;
        let bytes = Zeroizing::new(serde_json::to_vec(&*data).map_err(|_| VaultError::Corrupt)?);
        drop(data);
        if bytes.len() > MAX_RECORD {
            return Err(VaultError::Unavailable);
        }
        Ok(Checkpoint {
            peer_revision,
            account,
            owner,
            bytes,
        })
    }

    /// A failed first checkpoint must not leave a permanent owner reservation.
    /// Check the exact snapshot being published against the verified identity.
    pub(crate) fn publish(&self, vault: &dyn Vault, verified: i64) -> Result<(), Failure> {
        let data = self.encode()?;
        if data.owner != verified || !vault.publish_session(data.account, verified, &data.bytes)? {
            return Err(Failure::Identity);
        }
        self.lock()?.retention.committed(data.peer_revision);
        Ok(())
    }

    pub(crate) fn checkpoint(&self, vault: &dyn Vault) -> Result<(), VaultError> {
        let data = self.encode()?;
        vault.commit(data.account, Record::Session, &data.bytes)?;
        self.lock()?.retention.committed(data.peer_revision);
        Ok(())
    }
}

/// The other data centres. They get neither this session nor a word about the
/// key of the account.
impl AccountSession {
    pub(crate) fn abroad(&self) -> Vec<i32> {
        let abroad = self.lock().map(|data| {
            let known = data.dcs.keys().copied();
            known.filter(|dc| *dc != data.home).collect()
        });
        abroad.unwrap_or_default()
    }

    pub(crate) fn knows(&self, dc: i32) -> bool {
        self.lock().is_ok_and(|data| data.dcs.contains_key(&dc))
    }

    pub(crate) fn has_key(&self, dc: i32) -> bool {
        let known = |data: &Snapshot| data.dcs.get(&dc)?.auth_key.as_ref().map(drop);
        self.lock().is_ok_and(|data| known(&data).is_some())
    }

    /// Whether it is another key than the known one.
    pub(crate) fn learn_key(&self, dc: i32, key: &[u8; 256]) -> bool {
        self.change_key(dc, Some(key))
    }

    pub(crate) fn forget_key(&self, dc: i32) {
        self.change_key(dc, None);
    }

    fn change_key(&self, dc: i32, key: Option<&[u8; 256]>) -> bool {
        let Ok(mut data) = self.lock() else {
            return false;
        };
        if dc == data.home {
            return false;
        }
        let Some(option) = data.dcs.get_mut(&dc) else {
            return false;
        };
        let new = option.auth_key.as_ref() != key;
        if new {
            option.auth_key.zeroize();
            option.auth_key = key.copied();
        }
        new
    }
}

impl Session for AccountSession {
    type Error = VaultError;

    fn home_dc_id(&self) -> Result<i32, Self::Error> {
        Ok(self.lock()?.home)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            let mut data = self.lock()?;
            if !data.dcs.contains_key(&dc_id) {
                return Err(VaultError::Corrupt);
            }
            data.home = dc_id;
            Ok(())
        })
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, Self::Error> {
        Ok(self.lock()?.dcs.get(&dc_id).cloned())
    }

    fn set_dc_option(&self, option: &DcOption) -> BoxFuture<'_, Result<(), Self::Error>> {
        let option = option.clone();
        Box::pin(async move {
            let mut data = self.lock()?;
            if option.id <= 0 || (data.dcs.len() >= 32 && !data.dcs.contains_key(&option.id)) {
                return Err(VaultError::Corrupt);
            }
            if let Some(mut previous) = data.dcs.insert(option.id, option) {
                previous.auth_key.zeroize();
            }
            Ok(())
        })
    }

    fn peer(&self, peer: Id) -> BoxFuture<'_, Result<Option<PeerInfo>, Self::Error>> {
        Box::pin(async move {
            let data = self.lock()?;
            let id = if peer == Id::self_user() {
                data.owner.unwrap_or(peer)
            } else {
                peer
            };
            Ok(data
                .peers
                .get(&id)
                .or_else(|| data.retention.dialog(id))
                .cloned())
        })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move { self.lock()?.cache(peer) })
    }

    fn cache_peers(&self, peers: Vec<PeerInfo>) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            let mut data = self.lock()?;
            for peer in peers {
                data.cache(peer)?;
            }
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Self::Error>> {
        Box::pin(async move { Ok(self.lock()?.state.clone()) })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            let state = &mut self.lock()?.state;
            match update {
                UpdateState::All(all) => *state = all,
                UpdateState::Primary { pts, date, seq } => {
                    state.pts = pts;
                    state.date = date;
                    state.seq = seq;
                }
                UpdateState::Secondary { qts } => state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    if let Some(existing) = state.channels.iter_mut().find(|c| c.id == id) {
                        existing.pts = pts;
                    } else if state.channels.len() < MAX_PEERS {
                        state.channels.push(ChannelState { id, pts });
                    } else {
                        return Err(VaultError::Unavailable);
                    }
                }
            }
            Ok(())
        })
    }
}
