// SPDX-License-Identifier: GPL-3.0-or-later
//! Restricted authority for encrypted global data. This address deliberately
//! has no public Record variant, so all mutations use the serialization guard.
use crate::{Error, Store};
use zeroize::Zeroizing;

const ADDRESS: &[u8; 9] = &[7, 0, 0, 0, 0, 0, 0, 0, 0];

#[derive(Clone, Copy)]
pub struct PluginQuarantine<'a>(&'a Store);

impl Store {
    pub fn plugin_quarantine(&self) -> PluginQuarantine<'_> {
        PluginQuarantine(self)
    }
}

impl PluginQuarantine<'_> {
    pub fn read(self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        self.0
            .raw(ADDRESS)?
            .map(|bytes| self.0.decrypt(ADDRESS, &bytes))
            .transpose()
    }

    /// Serialized read/modify/write against one store. The operation must
    /// return an error to abort or None to delete the last encrypted record.
    /// A recursive or concurrent update fails immediately.
    pub fn update<E: From<Error>>(
        self,
        change: impl FnOnce(Option<&[u8]>) -> Result<Option<Zeroizing<Vec<u8>>>, E>,
    ) -> Result<(), E> {
        let _guard = self
            .0
            .quarantine_lock
            .try_lock()
            .map_err(|_| Error::Unavailable)?;
        let previous = self.read()?;
        let next = change(previous.as_ref().map(|bytes| bytes.as_slice()))?;
        let sealed = next
            .map(|bytes| self.0.encrypt(ADDRESS, &bytes))
            .transpose()?;
        Ok(self.0.put(ADDRESS, sealed.as_deref())?)
    }
}
