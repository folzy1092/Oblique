// SPDX-License-Identifier: GPL-3.0-or-later
//! Rust-side callback/feeder lifetime guard for an eventual native call adapter.
//!
//! Lifecycle ideas adapted from Quill's MIT-licensed CallbackGuard and
//! retirement/reaper design, exact source 2483d28fc99b4eada51b854e9f6539ae4dbdabd4:
//! https://github.com/shinycake/quill/blob/2483d28fc99b4eada51b854e9f6539ae4dbdabd4/native/quill-calls/src/guard.h
//! https://github.com/shinycake/quill/blob/2483d28fc99b4eada51b854e9f6539ae4dbdabd4/src/calls/engine/tgcalls/callbacks.rs
//! https://github.com/shinycake/quill/blob/2483d28fc99b4eada51b854e9f6539ae4dbdabd4/src/calls/engine/tgcalls/reaper.rs
//!
//! This is an independently written, bounded Rust lifetime adaptation. It
//! does not load native code, open devices, verify a key, or destroy a native
//! handle. The worker must supply a verified current participant binding and
//! retire this guard together with the signaling queue on every revocation.
//! Maintain the callback context until the native guard has closed and
//! native destruction/thread drain is separately confirmed. Drained here
//! means only no admitted Rust-side callback/feeder permit remains.
//! No process termination, fallback, detached work or asynchronous dispatch.

// MIT notice carried with the Quill lifecycle reference:
// Copyright (c) 2026 shinycake
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

use crate::call_control::{Binding, Scope};
use std::{
    sync::{Arc, Condvar, Mutex, Weak},
    time::Instant,
};

/// Conservative lab bound on simultaneously admitted callbacks, not a limit
/// negotiated with Telegram or a claim about a native engine's thread count.
pub(crate) const MAX_IN_FLIGHT: usize = 32;

/// Immutable context chosen by the trusted worker after its independent lease
/// and permission checks. Do not construct it from an unverified UI event.
#[derive(Clone, Copy)]
pub(crate) struct Context {
    pub(crate) scope: Scope,
    pub(crate) binding: Binding,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Error {
    Closed,
    WrongContext,
    Saturated,
    NotClosed,
    Poisoned,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Drain {
    Pending(usize),
    Drained,
}

struct State {
    open: bool,
    in_flight: usize,
}

struct Shared {
    context: Context,
    state: Mutex<State>,
    empty: Condvar,
}

/// Worker-owned, single lifetime. It is never reopened; a later generation
/// gets a distinct guard, only after the outer adapter has retired the old
/// one and arranged actual native cleanup. Drops close admission as well.
pub(crate) struct Lifetime {
    shared: Arc<Shared>,
}

/// Callback context capability; clones are weak references to the original
/// lifetime, never to the current global call. Neither a port nor a call ID
/// authorizes native access.
#[derive(Clone)]
pub(crate) struct Port {
    shared: Weak<Shared>,
}

/// Hold for the complete admitted use, including every borrowed native
/// buffer or handle access. No lock is held during work. The native context
/// still has its own lifecycle obligations outside this Rust guard.
#[must_use = "retain the permit for the complete callback or feeder use"]
pub(crate) struct Permit {
    shared: Arc<Shared>,
}

fn status(state: &State) -> Drain {
    if state.in_flight == 0 {
        Drain::Drained
    } else {
        Drain::Pending(state.in_flight)
    }
}

impl Lifetime {
    pub(crate) fn new(context: Context) -> (Self, Port) {
        let shared = Arc::new(Shared {
            context,
            state: Mutex::new(State {
                open: true,
                in_flight: 0,
            }),
            empty: Condvar::new(),
        });
        let port = Port {
            shared: Arc::downgrade(&shared),
        };
        (Self { shared }, port)
    }

    /// Retire immediately; does not wait on a callback, native handle, UI or
    /// scheduler. Even a poisoned state is closed, but never certifies drain.
    pub(crate) fn close(&self) -> Result<Drain, Error> {
        match self.shared.state.lock() {
            Ok(mut state) => {
                state.open = false;
                Ok(status(&state))
            }
            Err(poisoned) => {
                poisoned.into_inner().open = false;
                Err(Error::Poisoned)
            }
        }
    }

    /// Wait only until the given monotonic deadline. A pending result must
    /// remain pending: the caller must keep the actual native context alive
    /// and arrange another real completion check, not free it or claim clean
    /// shutdown. Use from an owned worker, not a real-time callback/UI thread.
    pub(crate) fn drain_until(&self, deadline: Instant) -> Result<Drain, Error> {
        let mut state = self.shared.state.lock().map_err(|_| Error::Poisoned)?;
        if state.open {
            return Err(Error::NotClosed);
        }
        while state.in_flight != 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self
                .shared
                .empty
                .wait_timeout(state, left)
                .map_err(|_| Error::Poisoned)?
                .0;
        }
        Ok(status(&state))
    }
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        // Dropping worker ownership is not a proof of native destruction.
        // Old ports and active Rust permits cannot reopen admission.
        let _ = self.close();
    }
}

impl Port {
    /// An exact context and original lifetime must both still be live. A
    /// required callback rejected by the capacity fence invalidates the
    /// local guard, rather than silently pretending the event was delivered.
    pub(crate) fn enter(&self, seen: Context) -> Result<Permit, Error> {
        let shared = self.shared.upgrade().ok_or(Error::Closed)?;
        if shared.context.scope != seen.scope || shared.context.binding != seen.binding {
            return Err(Error::WrongContext);
        }
        {
            let mut state = shared.state.lock().map_err(|_| Error::Poisoned)?;
            if !state.open {
                return Err(Error::Closed);
            }
            if state.in_flight >= MAX_IN_FLIGHT {
                state.open = false;
                return Err(Error::Saturated);
            }
            state.in_flight += 1;
        }
        Ok(Permit { shared })
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        // The guard owns this count for exactly one admission. Recover only
        // to retire on poison; drain_until itself will not certify success
        // from a poisoned state. No callback/user code runs under this lock.
        let mut state = match self.shared.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                let mut state = poisoned.into_inner();
                state.open = false;
                state
            }
        };
        // An unwinding callback did not deliver a reliable result. Retire
        // locally; the actual FFI boundary must still catch the unwind and
        // report failure rather than let it cross native frames.
        if std::thread::panicking() {
            state.open = false;
        }
        if let Some(remaining) = state.in_flight.checked_sub(1) {
            state.in_flight = remaining;
        } else {
            // Defensive conservation: impossible without violating the
            // private permit ownership. Do not reopen on an inconsistency.
            state.open = false;
        }
        if state.in_flight == 0 {
            self.shared.empty.notify_all();
        }
    }
}
