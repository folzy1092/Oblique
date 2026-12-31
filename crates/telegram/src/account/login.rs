// SPDX-License-Identifier: GPL-3.0-or-later
//! Cancellation is scoped to a single worker. The watch value lets the UI
//! interrupt a pending RPC and arbitrates cancellation against publication.
use tokio::sync::{mpsc, watch};

use super::{Account, Auth, Connected, Dispatch, Event, Failure};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Pending,
    Cancelled,
}

#[derive(Clone)]
pub(crate) struct LoginControl(watch::Sender<Phase>);

impl LoginControl {
    pub(super) fn new() -> Self {
        Self(watch::Sender::new(Phase::Idle))
    }

    pub(super) fn begin(&self) {
        self.0.send_replace(Phase::Pending);
    }

    pub(crate) fn enqueue(
        &self,
        commands: &mpsc::Sender<Dispatch>,
        command: Dispatch,
    ) -> Result<(), Failure> {
        // Hold the read lock through try_send. Once cancellation wins, the
        // worker can discard the entire old queue without losing a retry.
        let phase = self.0.borrow();
        if *phase == Phase::Cancelled {
            return Err(Failure::Stale);
        }
        commands.try_send(command).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => Failure::Busy,
            mpsc::error::TrySendError::Closed(_) => Failure::Stopped,
        })
    }

    pub(crate) fn cancel(&self) -> Result<(), Failure> {
        self.cancel_with(|| {})
    }

    pub(crate) fn cancel_with(&self, before_notify: impl FnOnce()) -> Result<(), Failure> {
        if self.0.send_if_modified(|phase| {
            if *phase != Phase::Pending {
                return false;
            }
            before_notify();
            *phase = Phase::Cancelled;
            true
        }) {
            Ok(())
        } else {
            Err(Failure::State)
        }
    }

    /// After this decision the synchronous vault commit cannot be cancelled.
    /// A late CancelLogin must never revoke or close an authorized session.
    pub(super) fn finish(&self) -> Result<(), Failure> {
        if self.0.send_if_modified(|phase| {
            if *phase == Phase::Cancelled {
                return false;
            }
            *phase = Phase::Idle;
            true
        }) {
            Ok(())
        } else {
            Err(Failure::Stale)
        }
    }

    pub(super) fn cancelled(&self) -> bool {
        *self.0.borrow() == Phase::Cancelled
    }

    pub(crate) fn check(&self) -> Result<(), Failure> {
        if self.cancelled() {
            Err(Failure::Stale)
        } else {
            Ok(())
        }
    }

    pub(super) async fn interruptible<T>(
        &self,
        work: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        let mut status = self.0.subscribe();
        tokio::select! {
            biased;
            _ = status.wait_for(|phase| *phase == Phase::Cancelled) => Err(Failure::Stale),
            result = work => result,
        }
    }
}

impl Account {
    /// Returns the seconds of a wait which Telegram has demanded meanwhile.
    pub(super) async fn cancel_login(
        &self,
        mut connection: Connected<'_>,
        commands: &mut mpsc::Receiver<Dispatch>,
        in_flight: bool,
        response: Option<Failure>,
    ) -> Result<Option<u32>, Failure> {
        // No queued request from the old login may start another connection,
        // send another code, or reuse the phone number, password or QR state.
        while let Ok(command) = commands.try_recv() {
            drop(command);
        }
        // A server wait can arrive on the same poll as cancellation. Honor
        // that wait even when discarding all the other results of this login.
        let mut notice = response.filter(|e| matches!(e, Failure::FloodWait(_)));
        let uncertain = connection.verifying_login
            || connection.auth == Auth::Qr
            || (in_flight && notice.is_none());
        if notice.is_none()
            && !uncertain
            && let Some(challenge) = &connection.challenge
            && connection.outbox.check_wait().is_ok()
        {
            // Only the outstanding phone challenge on this temporary wire.
            // Do not wait through an entire RPC timeout to return offline.
            notice = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                challenge.cancel(&connection.wire),
            )
            .await
            .unwrap_or(Err(Failure::Timeout))
            .err();
        }
        let mut wait = None;
        if let Some(Failure::FloodWait(seconds)) = notice {
            // The disk may not keep it, the caller does.
            let _ = connection.outbox.defer(seconds);
            wait = Some(seconds);
        }
        // A dropped RPC future cannot recall a request already on the wire.
        // Discard the temporary sender pool and its in-memory session too.
        drop(connection);
        self.login.0.send_replace(Phase::Idle);
        self.emit(Event::Auth(Auth::Offline)).await?;
        match (notice, uncertain) {
            // Keep the wait and the Devices warning in the same notice.
            (Some(error), true) => self.emit(Event::LoginFailed(error)).await?,
            (Some(error), false) => self.emit(Event::Failed(error)).await?,
            (None, true) => self.emit(Event::Failed(Failure::LoginUnconfirmed)).await?,
            (None, false) => (),
        }
        Ok(wait)
    }
}
