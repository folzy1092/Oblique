// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit, weak-leased cloud-draft comparison for the active pane.
//! The caller owns editor revisions, durable local writes, and the authenticated
//! ordered worker. No automatic import, upload, retry, read receipt or send.
use oblique_telegram::cloud_drafts::{
    Body, Current, Difference, Error, Inspection, Key, Outcome, Remote, Upload,
};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

pub(crate) mod view;

// Replies can outlive a panel or window; never reuse an issue ID in this process.
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Echo the issued request unchanged on every worker reply.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    serial: u64,
    pub(crate) current: Current,
}

impl Request {
    pub(crate) fn serial(self) -> u64 {
        self.serial
    }

    /// Translate the worker's captured echo exactly. The host must pass the
    /// receipt's serial and Current (including its verified owner), never
    /// reconstruct a receipt from the mutable editor or current identity.
    /// `Panel::owns` checks both fields against the active request.
    pub(crate) fn from_worker(serial: u64, current: Current) -> Self {
        Self { serial, current }
    }
}

pub(crate) struct Read {
    pub(crate) request: Request,
    pub(crate) lease: Weak<()>,
}
pub(crate) struct Write {
    pub(crate) request: Request,
    pub(crate) lease: Weak<()>,
    pub(crate) upload: Upload,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Closed,
    Reading,
    Same,
    Compare(Difference),
    Rechecking,
    Saving,
    LocalSaved,
    AcceptedNeedsReadback,
    Unconfirmed,
    Changed,
    Unavailable,
}

enum Phase {
    Closed,
    Read(Body),
    Ready(Inspection),
    Recheck(Inspection),
    Write(Body),
    Done(Current, Status),
}

pub(crate) struct Panel {
    active: Option<(Request, Arc<()>)>,
    phase: Phase,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            active: None,
            phase: Phase::Closed,
        }
    }
}

fn admissible(current: Current) -> bool {
    current.key.valid() && current.revision > 0 && current.ordinary
}

/// A completed comparison claiming equality is only true of that exact
/// editor revision; historical save/receipt statuses are not equality proofs.
fn done_current(bound: Current, status: Status, current: Current) -> bool {
    admissible(current) && current.key == bound.key && (status != Status::Same || current == bound)
}

impl Panel {
    fn issue(&mut self, current: Current) -> Result<Read, Error> {
        if !admissible(current) {
            return Err(Error::Invalid);
        }
        let serial = NEXT_REQUEST
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::Invalid)?;
        let request = Request { serial, current };
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        self.active = Some((request, lease));
        Ok(Read {
            request,
            lease: weak,
        })
    }

    /// Called only on an explicit inspection gesture; never by paint/edit.
    pub(crate) fn open(&mut self, current: Current, local: &Body) -> Result<Read, Error> {
        self.close();
        let body = Body::new(local.text().to_owned())?;
        let read = self.issue(current)?;
        self.phase = Phase::Read(body);
        Ok(read)
    }

    pub(crate) fn close(&mut self) {
        self.active = None;
        self.phase = Phase::Closed;
    }

    fn finish(&mut self, status: Status) {
        let current = self.active.take().map(|(request, _)| request.current);
        self.phase = current.map_or(Phase::Closed, |current| Phase::Done(current, status));
    }

    fn owns(&self, request: Request, current: Current) -> bool {
        admissible(current)
            && request.current == current
            && self
                .active
                .as_ref()
                .is_some_and(|(active, _)| *active == request)
    }

    /// Invoke on any editor revision, active-pane, rights or scope change.
    /// No text from an invalidated comparison remains visible.
    pub(crate) fn reconcile(&mut self, current: Option<Current>) {
        if let Phase::Done(bound, status) = &self.phase
            && !current.is_some_and(|current| done_current(*bound, *status, current))
        {
            self.close();
            return;
        }
        if let Some((request, _)) = self.active.as_ref()
            && !current.is_some_and(|current| self.owns(*request, current))
        {
            if matches!(self.phase, Phase::Write(_))
                && current.is_some_and(|new| admissible(new) && new.key == request.current.key)
            {
                self.finish(Status::Unconfirmed);
            } else {
                // A different owner/account/peer (or no admitted editor)
                // retires even the old status, not merely its borrowed text.
                self.close();
            }
        }
    }

    /// An admitted same-peer ordered update is a reason to compare again,
    /// never a reason to overwrite the local editor or auto-resend.
    pub(crate) fn remote_changed(&mut self, key: Key) {
        if self
            .active
            .as_ref()
            .is_some_and(|(r, _)| r.current.key == key)
        {
            let status = if matches!(self.phase, Phase::Write(_)) {
                Status::Unconfirmed
            } else {
                Status::Changed
            };
            self.finish(status);
        } else if let Phase::Done(bound, status) = &mut self.phase
            && bound.key == key
            && *status == Status::Same
        {
            // A live hint invalidates equality, not a historical durable save
            // or an acknowledgement. It never authorizes an automatic read.
            *status = Status::Changed;
        }
    }

    pub(crate) fn failure(&mut self, request: Request, current: Current) {
        if self.owns(request, current) {
            let status = if matches!(self.phase, Phase::Write(_)) {
                Status::Unconfirmed
            } else {
                Status::Unavailable
            };
            self.finish(status);
        }
    }

    /// The callback is synchronous and must use the existing encrypted durable
    /// local editor save path. It must atomically recheck Current and exact local
    /// body, leave newer input intact, and report success only after durable save.
    /// Never queue that callback or use a delayed "save later" action.
    pub(crate) fn observed(
        &mut self,
        request: Request,
        current: Current,
        local: &Body,
        remote: Remote,
        durable_apply: impl FnOnce(Current, &Body, &str) -> Result<(), Error>,
    ) {
        if !self.owns(request, current) {
            return;
        }
        let phase = std::mem::replace(&mut self.phase, Phase::Closed);
        match phase {
            Phase::Read(saved) => {
                if &saved != local {
                    self.finish(Status::Changed);
                    return;
                }
                match Inspection::new(current, saved, remote) {
                    Ok(inspection) if inspection.difference() == Difference::Same => {
                        self.finish(Status::Same)
                    }
                    Ok(inspection) => self.phase = Phase::Ready(inspection),
                    Err(_) => self.finish(Status::Unavailable),
                }
            }
            Phase::Recheck(inspection) => match inspection.use_cloud(current, local, &remote) {
                Ok(chosen) => match durable_apply(current, local, chosen.text()) {
                    Ok(()) => self.finish(Status::LocalSaved),
                    Err(Error::Stale | Error::Changed) => self.finish(Status::Changed),
                    Err(_) => self.finish(Status::Unavailable),
                },
                Err(Error::Changed | Error::Stale) => self.finish(Status::Changed),
                Err(_) => self.finish(Status::Unavailable),
            },
            // Duplicate or out-of-phase observations never change state.
            phase => self.phase = phase,
        }
    }

    /// The user explicitly chose the exact local draft (including intentional
    /// empty text). The unique Upload/lease must be delivered to one worker
    /// operation, which revalidates rights and cloud state immediately before RPC.
    pub(crate) fn keep_local(&mut self, current: Current, local: &Body) -> Result<Write, Error> {
        let request = self.active.as_ref().ok_or(Error::Stale)?.0;
        if !self.owns(request, current) {
            return Err(Error::Stale);
        }
        if !matches!(self.phase, Phase::Ready(_)) {
            return Err(Error::Stale);
        }
        let Phase::Ready(inspection) = std::mem::replace(&mut self.phase, Phase::Closed) else {
            unreachable!()
        };
        let result = (|| {
            let body = Body::new(local.text().to_owned())?;
            let upload = inspection.keep_local(current, local)?;
            let read = self.issue(current)?;
            self.phase = Phase::Write(body);
            Ok(Write {
                request: read.request,
                lease: read.lease,
                upload,
            })
        })();
        if result.is_err() {
            self.finish(Status::Changed);
        }
        result
    }

    /// The user explicitly chose the cloud draft. A second authoritative read
    /// is required before replacing local text, even when either side is empty.
    pub(crate) fn use_cloud(&mut self, current: Current, local: &Body) -> Result<Read, Error> {
        let request = self.active.as_ref().ok_or(Error::Stale)?.0;
        if !self.owns(request, current) {
            return Err(Error::Stale);
        }
        if !matches!(self.phase, Phase::Ready(_)) {
            return Err(Error::Stale);
        }
        let Phase::Ready(inspection) = std::mem::replace(&mut self.phase, Phase::Closed) else {
            unreachable!()
        };
        let result = (|| {
            inspection.texts(current, local)?;
            let read = self.issue(current)?;
            self.phase = Phase::Recheck(inspection);
            Ok(read)
        })();
        if result.is_err() {
            self.finish(Status::Changed);
        }
        result
    }

    pub(crate) fn uploaded(
        &mut self,
        request: Request,
        current: Current,
        local: &Body,
        outcome: Outcome,
    ) {
        if !self.owns(request, current) {
            return;
        }
        let Phase::Write(saved) = &self.phase else {
            return;
        };
        let status = if saved != local {
            Status::Unconfirmed
        } else {
            match outcome {
                Outcome::AcceptedNeedsReadback => Status::AcceptedNeedsReadback,
                Outcome::Unconfirmed => Status::Unconfirmed,
            }
        };
        // The local editor is never cleared after a saveDraft ack.
        self.finish(status);
    }

    pub(crate) fn status(&self, current: Current, local: &Body) -> Status {
        if let Some((request, _)) = self.active.as_ref()
            && !self.owns(*request, current)
        {
            return Status::Closed;
        }
        match &self.phase {
            Phase::Closed => Status::Closed,
            Phase::Read(_) => Status::Reading,
            Phase::Ready(inspection) if inspection.texts(current, local).is_ok() => {
                Status::Compare(inspection.difference())
            }
            Phase::Ready(_) => Status::Changed,
            Phase::Recheck(_) => Status::Rechecking,
            Phase::Write(_) => Status::Saving,
            Phase::Done(bound, status) if done_current(*bound, *status, current) => *status,
            Phase::Done(_, _) => Status::Closed,
        }
    }

    pub(crate) fn texts(&self, current: Current, local: &Body) -> Option<(&str, &str)> {
        let request = self.active.as_ref()?.0;
        if !self.owns(request, current) {
            return None;
        }
        match &self.phase {
            Phase::Ready(inspection) => inspection.texts(current, local).ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
