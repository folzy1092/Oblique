//! Versioned local records. This crate has no legacy profile reader or network client.
#![forbid(unsafe_code)]
mod drafts;
mod owners;
mod quarantine;
mod roster;
pub use drafts::{DraftMark, DraftVersion, PruneDrafts};
pub use roster::LocalStatus;
mod recovery;
mod staging;
pub use quarantine::PluginQuarantine;

use argon2::{Algorithm, Argon2, Params, Version};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use redb::{Database, ReadableDatabase, TableDefinition};
#[cfg(test)]
use std::fs;
use std::path::{Component, Path};
use thiserror::Error;
use zeroize::Zeroizing;

const RECORDS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("oblique.records.v1");
const PROFILE_NAME: &str = "profile.redb";
const HEADER: &[u8] = b"oblique/v1/argon2id/65536/3/1";
const MAX_RECORD: usize = 8 * 1024 * 1024;
const NONCE_BYTES: usize = 24;
const SALT_BYTES: usize = 16;

#[derive(Debug, Error, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    #[error("Local storage is unavailable, busy, or has unsafe permissions")]
    Unavailable,
    #[error("The profile is damaged or uses an unsupported version")]
    Corrupt,
    #[error("The local passphrase is incorrect or the profile was modified")]
    Locked,
    #[error("Invalid local record size or slot")]
    Invalid,
    #[error("Oblique API credentials are unavailable in the OS credential store")]
    Credentials,
}

/// The slot is an Oblique-local number, never a Telegram user identifier.
#[derive(Clone, Copy)]
pub enum Record {
    Session(u64),
    Outbox(u64),
    Drafts(u64),
    Owner(u64),
    Preferences,
}
impl Record {
    fn address(self) -> Result<[u8; 9], Error> {
        let (class, slot) = match self {
            Record::Session(s) => (1, s),
            Record::Outbox(s) => (2, s),
            Record::Drafts(s) => (3, s),
            Record::Owner(s) => (5, s),
            Record::Preferences => (4, 0),
        };
        if class != 4 && !(1..=100).contains(&slot) {
            return Err(Error::Invalid);
        }
        let mut result = [class; 9];
        result[1..].copy_from_slice(&slot.to_le_bytes());
        Ok(result)
    }
}

pub struct Store {
    db: Database,
    key: Zeroizing<[u8; 32]>,
    leases: [std::sync::atomic::AtomicBool; 100],
    draft_locks: [std::sync::Mutex<()>; 100],
    quarantine_lock: std::sync::Mutex<()>,
}

pub fn private_directory(root: &Path) -> Result<(), Error> {
    directory(root, true).map(drop)
}

fn directory(root: &Path, create: bool) -> Result<Dir, Error> {
    checked_directory(root, create).map_err(|_| Error::Unavailable)
}

#[cfg(unix)]
fn private_permissions(meta: &cap_std::fs::Metadata) -> bool {
    use cap_std::fs::MetadataExt;
    meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0
}

// Permissions can change after traversal. Recheck the held directory, never
// reopen it by path. This cannot make a subsequent Unix rename/unlink atomic
// with the check against a hostile process running under the same UID.
fn revalidate_directory(dir: &Dir) -> std::io::Result<()> {
    let meta = dir.dir_metadata()?;
    if !meta.is_dir() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    if !private_permissions(&meta) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        oblique_windows_shell::require_private(dir)?;
    }
    Ok(())
}

/// Synthetic capture preflight. Expose a fixed stage and optional OS code
/// only, never the input path, a formatted I/O error, or a descriptor.
#[cfg(feature = "lab")]
pub fn lab_private_directory(root: &Path) -> Result<(), (&'static str, Option<i32>)> {
    checked_directory(root, true).map(drop)
}

fn checked_directory(root: &Path, create: bool) -> Result<Dir, (&'static str, Option<i32>)> {
    let failed = |stage| move |e: std::io::Error| (stage, e.raw_os_error());
    // Validate the entire path before opening its root (including any Windows
    // network prefix) or creating directories along an invalid path.
    if root.file_name().is_none()
        || !root.is_absolute()
        || root.components().any(|part| match part {
            Component::ParentDir => true,
            Component::Normal(name) => {
                name.eq_ignore_ascii_case("tdata")
                    || (cfg!(windows) && {
                        let value = name.to_string_lossy();
                        value.ends_with([' ', '.']) || value.contains(':')
                    })
            }
            #[cfg(windows)]
            Component::Prefix(pre) => !matches!(pre.kind(), std::path::Prefix::Disk(_)),
            _ => false,
        })
    {
        return Err(("path policy", None));
    }
    let anchor = root.ancestors().last().ok_or(("missing root", None))?;
    #[cfg(windows)]
    oblique_windows_shell::require_local_drive(anchor).map_err(failed("local drive"))?;
    let mut dir =
        Dir::open_ambient_dir(anchor, cap_std::ambient_authority()).map_err(failed("open root"))?;
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    #[cfg(not(unix))]
    builder.recursive(false);
    for component in root.components() {
        if let Component::Normal(name) = component {
            if create
                && matches!(dir.symlink_metadata(name), Err(ref e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                dir.create_dir_with(name, &builder)
                    .map_err(failed("create component"))?;
                // The later profile rename syncs only the leaf. Persist each
                // new directory entry in its parent before descending.
                #[cfg(unix)]
                dir.open(".")
                    .and_then(|parent| parent.sync_all())
                    .map_err(failed("sync component parent"))?;
            }
            let meta = dir
                .symlink_metadata(name)
                .map_err(failed("inspect component"))?;
            if !meta.is_dir() || meta.is_symlink() {
                return Err(("directory type", None));
            }
            #[cfg(windows)]
            {
                use cap_std::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(("component reparse point", None));
                }
            }
            dir = dir
                .open_dir_nofollow(name)
                .map_err(failed("open component without following links"))?;
            let opened = dir
                .dir_metadata()
                .map_err(failed("inspect opened component"))?;
            #[cfg(windows)]
            {
                use cap_std::fs::MetadataExt;
                if opened.file_attributes() & 0x400 != 0 {
                    return Err(("opened reparse point", None));
                }
            }
            #[cfg(unix)]
            {
                use cap_std::fs::MetadataExt;
                if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) {
                    return Err(("opened object changed", None));
                }
            }
        }
    }
    #[cfg(unix)]
    {
        let meta = dir.dir_metadata().map_err(failed("inspect directory"))?;
        if !private_permissions(&meta) {
            return Err(("owner or mode", None));
        }
    }
    #[cfg(all(windows, feature = "lab"))]
    oblique_windows_shell::lab_require_private(&dir)?;
    #[cfg(all(windows, not(feature = "lab")))]
    oblique_windows_shell::require_private(&dir).map_err(failed("private ACL"))?;
    Ok(dir)
}
fn derive(passphrase: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, Error> {
    let mut key = Zeroizing::new([0; 32]);
    let params = Params::new(65536, 3, 1, Some(32)).map_err(|_| Error::Unavailable)?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase, salt, key.as_mut())
        .map_err(|_| Error::Unavailable)?;
    Ok(key)
}
fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::Unavailable)?;
    Ok(bytes)
}

pub struct AccountGuard {
    store: std::sync::Arc<Store>,
    index: usize,
}
impl Drop for AccountGuard {
    fn drop(&mut self) {
        self.store.leases[self.index].store(false, std::sync::atomic::Ordering::Release);
    }
}

impl Store {
    pub fn lease(self: &std::sync::Arc<Self>, slot: u64) -> Result<AccountGuard, Error> {
        if !(1..=100).contains(&slot) {
            return Err(Error::Invalid);
        }
        let index = (slot - 1) as usize;
        if self.leases[index].swap(true, std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Unavailable);
        }
        Ok(AccountGuard {
            store: self.clone(),
            index,
        })
    }
    /// Publish a new profile only after its mandatory preference record is durable.
    pub fn create(root: &Path, passphrase: &[u8], initial: &[u8]) -> Result<Self, Error> {
        Self::open_profile(root, passphrase, true, Some(initial))
    }
    /// Call from a worker. Creation and unlock are separate operations so a
    /// missing or corrupted profile is never silently replaced at sign-in.
    pub fn open(root: &Path, passphrase: &[u8], create: bool) -> Result<Self, Error> {
        Self::open_profile(root, passphrase, create, None)
    }
    fn open_profile(
        root: &Path,
        passphrase: &[u8],
        create: bool,
        initial: Option<&[u8]>,
    ) -> Result<Self, Error> {
        if !(12..=1024).contains(&passphrase.len()) {
            return Err(Error::Invalid);
        }
        let dir = directory(root, create)?;
        staging::recover(&dir);
        if create {
            return staging::create(&dir, |file| {
                Self::initialize(&dir, file, passphrase, true, initial)
            });
        }
        // Cleanup is optional, but the directory must still be private.
        revalidate_directory(&dir).map_err(|_| Error::Unavailable)?;
        let file = dir
            .open_with(PROFILE_NAME, &staging::options(false, false))
            .map_err(|_| Error::Unavailable)?;
        Self::initialize(&dir, file, passphrase, false, initial)
    }
    fn initialize(
        dir: &Dir,
        file: cap_std::fs::File,
        passphrase: &[u8],
        create: bool,
        initial: Option<&[u8]>,
    ) -> Result<Self, Error> {
        #[cfg(windows)]
        oblique_windows_shell::require_private(&file).map_err(|_| Error::Unavailable)?;
        let meta = file.metadata().map_err(|_| Error::Unavailable)?;
        if !meta.is_file() || (!create && meta.len() == 0) {
            return Err(Error::Corrupt);
        }
        if cap_fs_ext::MetadataExt::nlink(&meta) != 1 {
            return Err(Error::Unavailable);
        }
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
                return Err(Error::Unavailable);
            }
        }
        #[cfg(windows)]
        {
            use cap_std::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(Error::Unavailable);
            }
        }
        let file = file.into_std();
        let mut builder = Database::builder();
        builder
            .set_cache_size(4 * 1024 * 1024)
            .set_check_integrity_on_open(true);
        let (header, key) = if create {
            let salt = random::<SALT_BYTES>()?;
            (salt.to_vec(), derive(passphrase, &salt)?)
        } else {
            let header = recovery::header(dir, &file, &builder)?
                .filter(|h| h.len() == SALT_BYTES + NONCE_BYTES + 16)
                .ok_or(Error::Corrupt)?;
            let key = derive(passphrase, &header[..SALT_BYTES])?;
            let cipher = XChaCha20Poly1305::new((&*key).into());
            let (nonce, tag) = header[SALT_BYTES..].split_at(NONCE_BYTES);
            cipher
                .decrypt(
                    XNonce::from_slice(nonce),
                    Payload {
                        msg: tag,
                        aad: HEADER,
                    },
                )
                .map_err(|_| Error::Locked)?;
            (header, key)
        };
        let db = builder
            .create_with_backend(redb::backends::FileBackend::new(file))
            .map_err(recovery::open_error)?;
        let store = Self {
            db,
            key,
            leases: std::array::from_fn(|_| std::sync::atomic::AtomicBool::new(false)),
            draft_locks: std::array::from_fn(|_| std::sync::Mutex::new(())),
            quarantine_lock: std::sync::Mutex::new(()),
        };
        if create {
            let mut header = header;
            header.extend(store.encrypt(HEADER, &[])?);
            store.put(HEADER, Some(&header))?;
            if let Some(initial) = initial {
                store.write(Record::Preferences, initial)?;
            }
        } else if store.raw(HEADER)?.as_ref() != Some(&header) {
            return Err(Error::Corrupt);
        }
        Ok(store)
    }

    fn encrypt(&self, address: &[u8], data: &[u8]) -> Result<Vec<u8>, Error> {
        if data.len() > MAX_RECORD {
            return Err(Error::Invalid);
        }
        let nonce = random::<NONCE_BYTES>()?;
        let mut encoded = nonce.to_vec();
        let aead = XChaCha20Poly1305::new((&*self.key).into());
        encoded.extend(
            aead.encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: data,
                    aad: address,
                },
            )
            .map_err(|_| Error::Unavailable)?,
        );
        Ok(encoded)
    }
    fn decrypt(&self, address: &[u8], encoded: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        if !(NONCE_BYTES + 16..=MAX_RECORD + NONCE_BYTES + 16).contains(&encoded.len()) {
            return Err(Error::Corrupt);
        }
        let (nonce, msg) = encoded.split_at(NONCE_BYTES);
        let aead = XChaCha20Poly1305::new((&*self.key).into());
        aead.decrypt(XNonce::from_slice(nonce), Payload { msg, aad: address })
            .map(Zeroizing::new)
            .map_err(|_| Error::Corrupt)
    }

    fn raw(&self, address: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        Self::fetch(&self.db, address)
    }
    fn fetch(db: &impl ReadableDatabase, address: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let txn = db.begin_read().map_err(|_| Error::Unavailable)?;
        let table = txn.open_table(RECORDS).map_err(|_| Error::Corrupt)?;
        let record = table.get_owned(address).map_err(|_| Error::Corrupt)?;
        record
            .map(|guard| {
                let bytes = guard.value();
                if bytes.len() > MAX_RECORD + NONCE_BYTES + 16 {
                    return Err(Error::Corrupt);
                }
                Ok(bytes.to_vec())
            })
            .transpose()
    }

    fn put(&self, address: &[u8], data: Option<&[u8]>) -> Result<(), Error> {
        let txn = self.db.begin_write().map_err(|_| Error::Unavailable)?;
        {
            let mut table = txn.open_table(RECORDS).map_err(|_| Error::Unavailable)?;
            if let Some(data) = data {
                table
                    .insert(address, data)
                    .map_err(|_| Error::Unavailable)?;
            } else {
                table.remove(address).map_err(|_| Error::Unavailable)?;
            }
        }
        txn.commit().map_err(|_| Error::Unavailable)
    }

    pub fn read(&self, record: Record) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let address = record.address()?;
        self.raw(&address)?
            .map(|data| self.decrypt(&address, &data))
            .transpose()
    }

    pub fn write(&self, record: Record, data: &[u8]) -> Result<(), Error> {
        let address = record.address()?;
        if let Record::Owner(slot) = record {
            return self.write_owner(slot, data);
        }
        self.put(&address, Some(&self.encrypt(&address, data)?))
    }

    pub fn remove(&self, record: Record) -> Result<(), Error> {
        // Logout keeps the binding even when there is no live session left.
        if matches!(record, Record::Owner(_)) {
            return Err(Error::Invalid);
        }
        self.put(&record.address()?, None)
    }
}

/// Read an owner-provisioned app identity on a background thread. No file,
/// command-line, embedded credential, or fallback to another client.
pub fn api_identity() -> Result<(i32, Zeroizing<String>), Error> {
    #[cfg(target_os = "linux")]
    let service =
        secret_service::blocking::SecretService::connect(secret_service::EncryptionType::Dh)
            .map_err(|_| Error::Credentials)?;
    #[cfg(target_os = "linux")]
    let collection = service
        .get_default_collection()
        .map_err(|_| Error::Credentials)?;
    #[cfg(target_os = "linux")]
    let read = |name| {
        let items = collection
            .search_items(std::collections::HashMap::from([
                ("service", "io.github.folzy1092.Oblique"),
                ("username", name),
            ]))
            .map_err(|_| Error::Credentials)?;
        let [entry] = items.as_slice() else {
            return Err(Error::Credentials);
        };
        if entry.is_locked().map_err(|_| Error::Credentials)? {
            return Err(Error::Credentials);
        }
        let bytes = Zeroizing::new(entry.get_secret().map_err(|_| Error::Credentials)?);
        std::str::from_utf8(&bytes)
            .map(|s| Zeroizing::new(s.to_owned()))
            .map_err(|_| Error::Credentials)
    };
    #[cfg(not(target_os = "linux"))]
    let read = |name| {
        keyring::Entry::new("io.github.folzy1092.Oblique", name)
            .and_then(|entry| entry.get_password())
            .map(Zeroizing::new)
            .map_err(|_| Error::Credentials)
    };
    let id = read("api_id")?
        .parse::<i32>()
        .map_err(|_| Error::Credentials)?;
    let hash = read("api_hash")?;
    if id <= 0 || hash.len() != 32 || !hash.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return Err(Error::Credentials);
    }
    Ok((id, hash))
}

#[cfg(test)]
mod tests {
    mod drafts;
    mod owners;
    use super::*;
    pub(super) const PASS: &[u8] = b"isolated-fixture-phrase";

    // A spawned child can briefly retain the parent's open file descriptions
    // until exec, even with CLOEXEC. Keep this one subprocess test separate
    // from all unit fixtures, without serializing ordinary fixture tests.
    use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

    static SPAWN_FENCE: RwLock<()> = RwLock::new(());

    pub(super) struct Fixture<G> {
        directory: tempfile::TempDir,
        // Drop the directory before releasing the fence.
        _fence: G,
    }

    impl<G> Fixture<G> {
        pub(super) fn path(&self) -> &Path {
            self.directory.path()
        }
    }

    fn fixture_root() -> tempfile::TempDir {
        // macOS presents the temporary directory via /var, a symlink. Only
        // resolve the system test root. Product paths keep the no-link check.
        #[cfg(unix)]
        let temp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap());
        #[cfg(not(unix))]
        let temp = tempfile::tempdir();
        temp.unwrap()
    }

    fn fixture_with_read_fence(fence: &RwLock<()>) -> Fixture<RwLockReadGuard<'_, ()>> {
        let guard = fence.read().unwrap_or_else(PoisonError::into_inner);
        Fixture {
            directory: fixture_root(),
            _fence: guard,
        }
    }

    pub(super) fn fixture() -> Fixture<RwLockReadGuard<'static, ()>> {
        fixture_with_read_fence(&SPAWN_FENCE)
    }

    pub(super) fn spawn_fixture() -> Fixture<RwLockWriteGuard<'static, ()>> {
        let guard = SPAWN_FENCE.write().unwrap_or_else(PoisonError::into_inner);
        Fixture {
            directory: fixture_root(),
            _fence: guard,
        }
    }

    #[test]
    fn fixture_fence_keeps_spawn_exclusive_and_other_fixtures_parallel() {
        use std::sync::TryLockError;

        // Local fence: this test must not wait on unrelated fixture holders.
        let fence = RwLock::new(());
        let first = fixture_with_read_fence(&fence);
        let second = fixture_with_read_fence(&fence);
        assert!(matches!(fence.try_write(), Err(TryLockError::WouldBlock)));
        drop(first);
        assert!(matches!(fence.try_write(), Err(TryLockError::WouldBlock)));
        drop(second);
        let spawn = fence.try_write().unwrap();
        assert!(matches!(fence.try_read(), Err(TryLockError::WouldBlock)));
        drop(spawn);
        let _third = fixture_with_read_fence(&fence);
    }

    #[cfg(feature = "lab")]
    #[test]
    fn lab_preflight_reports_only_the_failed_check() {
        let temp = fixture();
        let invalid = temp.path().join("synthetic-canary").join("tdata");
        assert_eq!(lab_private_directory(&invalid), Err(("path policy", None)));
        assert_eq!(private_directory(&invalid), Err(Error::Unavailable));
        assert!(!temp.path().join("synthetic-canary").exists());
        let regular = temp.path().join("synthetic-canary");
        fs::write(&regular, []).unwrap();
        assert_eq!(
            lab_private_directory(&regular),
            Err(("directory type", None))
        );
        assert_eq!(private_directory(&regular), Err(Error::Unavailable));
    }

    #[test]
    fn reopen_keeps_seven_slots_separate_and_never_replaces_a_locked_profile() {
        let temp = fixture();
        let root = temp.path().join("test");
        assert!(Store::open(&root, PASS, false).is_err());
        assert!(!root.exists());
        {
            let store = Store::open(&root, PASS, true).unwrap();
            assert!(Store::open(&root, PASS, true).is_err());
            assert!(Store::open(&root, PASS, false).is_err());
            for i in 1..=7 {
                let draft = format!("synthetic private draft {i}");
                store.write(Record::Drafts(i), draft.as_bytes()).unwrap();
                store.write(Record::Outbox(i), &[i as u8]).unwrap();
            }
            store.write(Record::Preferences, b"active=4").unwrap();
        }
        let bytes = fs::read(root.join("profile.redb")).unwrap();
        for marker in [b"synthetic private draft".as_slice(), PASS, b"active=4"] {
            assert!(!bytes.windows(marker.len()).any(|part| part == marker));
        }
        assert!(matches!(
            Store::open(&root, b"incorrect-fixture", false),
            Err(Error::Locked)
        ));
        assert_eq!(fs::read(root.join("profile.redb")).unwrap(), bytes);
        let store = Store::open(&root, PASS, false).unwrap();
        assert_eq!(
            &**store.read(Record::Preferences).unwrap().unwrap(),
            b"active=4"
        );
        store.remove(Record::Outbox(1)).unwrap();
        for i in 1..=7 {
            assert_eq!(
                &**store.read(Record::Drafts(i)).unwrap().unwrap(),
                format!("synthetic private draft {i}").as_bytes()
            );
            assert_eq!(store.read(Record::Outbox(i)).unwrap().is_some(), i != 1);
            assert!(store.read(Record::Session(i)).unwrap().is_none());
        }
    }

    #[test]
    fn modified_truncated_and_substituted_data_are_rejected() {
        let temp = fixture();
        let store = Store::open(&temp.path().join("test"), PASS, true).unwrap();
        let a = Record::Session(1).address().unwrap();
        let mut sealed = store.encrypt(&a, b"offline synthetic marker").unwrap();
        assert_ne!(
            sealed,
            store.encrypt(&a, b"offline synthetic marker").unwrap()
        );
        for n in 0..sealed.len() {
            assert_eq!(store.decrypt(&a, &sealed[..n]), Err(Error::Corrupt));
        }
        for wrong in [Record::Outbox(1), Record::Session(2), Record::Preferences] {
            assert_eq!(
                store.decrypt(&wrong.address().unwrap(), &sealed),
                Err(Error::Corrupt)
            );
        }
        sealed[24] ^= 1;
        store.put(&a, Some(&sealed)).unwrap();
        assert_eq!(store.read(Record::Session(1)), Err(Error::Corrupt));
        assert_eq!(store.write(Record::Session(0), b""), Err(Error::Invalid));
        assert_eq!(store.write(Record::Session(101), b""), Err(Error::Invalid));
        assert_eq!(
            store.write(Record::Session(100), &vec![0; MAX_RECORD + 1]),
            Err(Error::Invalid)
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_shared_paths_and_linked_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = fixture();
        let root = tmp.path().join("test");
        private_directory(&root).unwrap();
        let link = tmp.path().join("ancestor");
        symlink(&root, &link).unwrap();
        assert_eq!(
            private_directory(&link.join("child")),
            Err(Error::Unavailable)
        );
        assert!(!root.join("child").exists());
        let decoy = tmp.path().join("unrelated");
        fs::write(&decoy, b"untouched").unwrap();
        symlink(&decoy, root.join("profile.redb")).unwrap();
        assert!(Store::open(&root, PASS, false).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(private_directory(&root), Err(Error::Unavailable));
        assert_eq!(fs::read(&decoy).unwrap(), b"untouched");
    }
}
