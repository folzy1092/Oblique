//! Bounded, account-worker-local planning for one explicitly selected document.
//!
//! This is not a new network admission path. The adapter must obtain every
//! observation from the existing authenticated message/peer revalidation and
//! bind the revision to its account, message, document and observed revision.
//! No file reference, access hash, path or URL is accepted from a UI caller.
//! Keep the private in-memory sink in the same worker, never publish before
//! `finish`, and discard/zeroize it on any terminal error or cancellation.
//! This module neither authorizes a transfer nor performs I/O. It deliberately
//! has no disk checkpoint, CDN, retry loop or arbitrary file-size expansion.
use std::sync::Arc;

/// The existing ordinary direct-document policy's total size limit.
pub(crate) const MAX_BYTES: u64 = 256 * 1024;
/// Multiple of 4 KiB, divides the one-MiB Telegram upload.getFile boundary.
const RANGE_BYTES: u32 = 64 * 1024;
/// Manual recoveries, not automatic transport retries.
#[cfg(test)]
#[allow(dead_code)] // Standalone future explicit-recovery contract tests only.
const MAX_RESUMES: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Permission {
    OwnFile,
    OrdinaryAttachment,
    #[cfg(test)]
    #[allow(dead_code)]
    Denied,
    #[cfg(test)]
    #[allow(dead_code)]
    Protected,
    #[cfg(test)]
    #[allow(dead_code)]
    Expired,
    #[cfg(test)]
    #[allow(dead_code)]
    Unknown,
}

impl Permission {
    fn allowed(self) -> bool {
        matches!(self, Self::OwnFile | Self::OrdinaryAttachment)
    }
}

/// A new worker-side observation, never built from a saved UI card alone.
/// The identity type must include owner, peer/message, document and revision.
pub(crate) struct Observation<'a, I> {
    pub(crate) revision: &'a I,
    pub(crate) size: Option<u64>,
    pub(crate) permission: Permission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Denied,
    Size,
    Changed,
    Sink,
    Busy,
    Stale,
    Incomplete,
    Exhausted,
    Terminal,
}

/// A request capability local to this exact plan and attempt. Only the
/// transport adapter sees it; no serialization or identity details in Debug.
#[derive(Clone)]
pub(crate) struct Range {
    plan: Arc<()>,
    serial: u8,
    offset: u64,
    limit: u32,
    expected: usize,
}

impl Range {
    pub(crate) fn offset(&self) -> u64 {
        self.offset
    }
    pub(crate) fn limit(&self) -> u32 {
        self.limit
    }
    pub(crate) fn expected(&self) -> usize {
        self.expected
    }
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.plan, &other.plan) && self.serial == other.serial
    }
}

enum State {
    Idle,
    Pending(Range),
    #[cfg(test)]
    #[allow(dead_code)]
    Paused,
    Released,
    Aborted,
}

/// Tracks one in-memory verified prefix. No arbitrary resume offset: only
/// bytes accepted through this plan may advance it. The sink is owned by
/// the adapter and must not be modified elsewhere while this plan is live.
/// A stale reply is ignored; any malformed current reply is terminal.
pub(crate) struct TransferPlan<I> {
    revision: I,
    permission: Permission,
    total: u64,
    committed: u64,
    serial: u8,
    #[cfg(test)]
    #[allow(dead_code)]
    resumes: u8,
    plan: Arc<()>,
    state: State,
}

impl<I: Clone + Eq> TransferPlan<I> {
    pub(crate) fn new(observation: Observation<'_, I>) -> Result<Self, Error> {
        if !observation.permission.allowed() {
            return Err(Error::Denied);
        }
        let total = observation.size.filter(|n| (1..=MAX_BYTES).contains(n));
        let total = total.ok_or(Error::Size)?;
        Ok(Self {
            revision: observation.revision.clone(),
            permission: observation.permission,
            total,
            committed: 0,
            serial: 0,
            #[cfg(test)]
            resumes: 0,
            plan: Arc::new(()),
            state: State::Idle,
        })
    }

    /// Verified prefix length, zero after terminal failure/cancel. The caller
    /// is responsible for actually discarding its private bytes on failure.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn retained(&self) -> u64 {
        self.committed
    }

    pub(crate) fn cancel(&mut self) {
        self.committed = 0;
        self.state = State::Aborted;
    }

    fn abort<T>(&mut self, error: Error) -> Result<T, Error> {
        self.cancel();
        Err(error)
    }

    fn verify(&mut self, observation: Observation<'_, I>, sink_len: u64) -> Result<(), Error> {
        if !observation.permission.allowed() {
            return self.abort(Error::Denied);
        }
        if observation.permission != self.permission
            || observation.revision != &self.revision
            || observation.size != Some(self.total)
        {
            return self.abort(Error::Changed);
        }
        if sink_len != self.committed {
            return self.abort(Error::Sink);
        }
        Ok(())
    }

    /// Request the next range after current permission/revision checks. The
    /// wire limit stays aligned even at EOF; `expected` is the exact number
    /// of bytes accepted from the reply. A short non-final range is invalid.
    pub(crate) fn next(
        &mut self,
        observation: Observation<'_, I>,
        sink_len: u64,
    ) -> Result<Option<Range>, Error> {
        match self.state {
            State::Idle => {}
            State::Pending(_) => return Err(Error::Busy),
            #[cfg(test)]
            State::Paused => return Err(Error::Busy),
            State::Released | State::Aborted => return Err(Error::Terminal),
        }
        self.verify(observation, sink_len)?;
        if self.committed == self.total {
            return Ok(None);
        }
        let Some(serial) = self.serial.checked_add(1) else {
            return self.abort(Error::Exhausted);
        };
        self.serial = serial;
        let range = Range {
            plan: Arc::clone(&self.plan),
            serial,
            offset: self.committed,
            limit: if self.total <= u64::from(RANGE_BYTES) {
                MAX_BYTES as u32
            } else {
                RANGE_BYTES
            },
            expected: (self.total - self.committed).min(u64::from(RANGE_BYTES)) as usize,
        };
        self.state = State::Pending(range.clone());
        Ok(Some(range))
    }

    fn pending(&self, request: &Range) -> Result<(), Error> {
        match &self.state {
            State::Pending(current) if current.same(request) => Ok(()),
            State::Aborted | State::Released => Err(Error::Terminal),
            _ => Err(Error::Stale),
        }
    }

    /// Admit a matching response only after a fresh observation. The private
    /// write callback must append exactly these bytes at this offset and
    /// return the resulting length. On any failure, discard the entire sink.
    /// A stale request never invokes the callback or alters the current plan.
    pub(crate) fn accept(
        &mut self,
        request: &Range,
        observation: Observation<'_, I>,
        sink_len: u64,
        bytes: &[u8],
        append: impl FnOnce(u64, &[u8]) -> Option<u64>,
    ) -> Result<(), Error> {
        self.pending(request)?;
        self.verify(observation, sink_len)?;
        if bytes.len() != request.expected() || request.offset() != self.committed {
            return self.abort(Error::Size);
        }
        let Some(end) = self.committed.checked_add(bytes.len() as u64) else {
            return self.abort(Error::Size);
        };
        if end > self.total {
            return self.abort(Error::Size);
        }
        if append(self.committed, bytes) != Some(end) {
            return self.abort(Error::Sink);
        }
        self.committed = end;
        self.state = State::Idle;
        Ok(())
    }

    /// On a classified transient failure with a still-current live ticket,
    /// abandon only this request. A permission/file-reference error must
    /// instead cancel. No automatic retry or authorization migration.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn pause(&mut self, request: &Range) -> Result<(), Error> {
        self.pending(request)?;
        self.state = State::Paused;
        Ok(())
    }

    /// Explicit resume, only for this plan's own unchanged verified prefix.
    /// Fresh account/peer/message revalidation is mandatory after interruption.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn resume(
        &mut self,
        observation: Observation<'_, I>,
        sink_len: u64,
    ) -> Result<(), Error> {
        match self.state {
            State::Paused => {}
            State::Aborted | State::Released => return Err(Error::Terminal),
            _ => return Err(Error::Busy),
        }
        self.verify(observation, sink_len)?;
        if self.resumes == MAX_RESUMES {
            return self.abort(Error::Exhausted);
        }
        self.resumes += 1;
        self.state = State::Idle;
        Ok(())
    }

    /// Final revalidation before release, after all bytes are accepted. This
    /// does not replace the existing type/signature/image decoder checks, nor
    /// the caller's final live-ticket check. Success can be consumed once.
    pub(crate) fn finish(
        &mut self,
        observation: Observation<'_, I>,
        sink_len: u64,
    ) -> Result<u64, Error> {
        match self.state {
            State::Idle => {}
            State::Pending(_) => return Err(Error::Incomplete),
            #[cfg(test)]
            State::Paused => return Err(Error::Incomplete),
            State::Aborted | State::Released => return Err(Error::Terminal),
        }
        self.verify(observation, sink_len)?;
        if self.committed != self.total {
            return Err(Error::Incomplete);
        }
        self.state = State::Released;
        Ok(self.total)
    }
}
