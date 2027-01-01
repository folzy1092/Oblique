// SPDX-License-Identifier: GPL-3.0-or-later
//! A connection to one data centre which is not the one of the account. It has
//! a pool of its own: a pool does nothing else while it connects, and a panic
//! in one connection ends all of them.
use super::{
    Call, Courier, Failure, RPC_TIMEOUT, Reply, RpcFailure, Way, decode, failure, params,
};
use grammers_client::{
    InvocationError, SenderPool,
    sender::SenderPoolHandle,
    tl::{Identifiable, RemoteCall},
};
use grammers_mtproto::{mtp::DeserializeError, transport};
use grammers_session::{Session, SessionData, storages::MemorySession};
use std::{sync::Arc, time::Duration};
use tokio::{
    task::{JoinHandle, spawn_blocking},
    time::{Instant, timeout},
};
use zeroize::{Zeroize, Zeroizing};

/// It connects with its first request.
pub(crate) struct Line {
    dc: i32,
    /// Knows this data centre alone. The session of the account must not serve
    /// two pools.
    session: Arc<MemorySession>,
    end: End,
}

enum End {
    Live {
        handle: SenderPoolHandle,
        runner: JoinHandle<()>,
        proxy: bool,
    },
    #[cfg(test)]
    Town(Arc<dyn Centres>, Arc<std::sync::atomic::AtomicBool>),
}

impl Line {
    /// The key which it uses, once it has connected.
    pub(crate) fn key(&self) -> Option<Zeroizing<[u8; 256]>> {
        let mut option = self.session.dc_option(self.dc).ok()??;
        let key = option.auth_key.map(Zeroizing::new);
        option.auth_key.zeroize();
        key
    }

    /// Close the connection. The next request opens another one.
    pub(crate) fn rest(&self) {
        match &self.end {
            End::Live { handle, .. } => {
                handle.disconnect_from_dc(self.dc);
            }
            #[cfg(test)]
            End::Town(centres, open) => {
                if open.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    centres.closed(self.dc);
                }
            }
        }
    }

    fn send(&self, limit: Duration, method: u32, request: Vec<u8>) -> Reply {
        let dc = self.dc;
        match &self.end {
            End::Live { handle, proxy, .. } => {
                let (handle, proxy) = (handle.clone(), *proxy);
                Box::pin(async move {
                    timeout(limit, handle.raw_invoke_in_dc(dc, request))
                        .await
                        .map_err(|_| RpcFailure::Other(Failure::Timeout))?
                        .map_err(|error| match unknown_key(&error) {
                            true => RpcFailure::Other(Failure::ConflictingSession),
                            false => failure(error, proxy, method),
                        })
                })
            }
            #[cfg(test)]
            End::Town(centres, open) => {
                let (centres, open, session) =
                    (centres.clone(), open.clone(), self.session.clone());
                let work = async move {
                    if !open.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        let mut option = session.dc_option(dc).unwrap().unwrap();
                        let key = centres.clone().open(dc, option.auth_key).await;
                        if key.is_err() && open.swap(false, std::sync::atomic::Ordering::Relaxed) {
                            centres.closed(dc);
                        }
                        option.auth_key = Some(key?);
                        session.set_dc_option(&option).await.unwrap();
                    }
                    centres.ask(dc, request).await
                };
                Box::pin(async move {
                    let late = Err(RpcFailure::Other(Failure::Timeout));
                    timeout(limit, work).await.unwrap_or(late)
                })
            }
        }
    }
}

/// `Quit` alone does not end an attempt to connect.
impl Drop for Line {
    fn drop(&mut self) {
        match &self.end {
            End::Live { handle, runner, .. } => {
                handle.quit();
                runner.abort();
            }
            #[cfg(test)]
            End::Town(..) => self.rest(),
        }
    }
}

/// Telegram does not know the key of this connection. Grammers wants to make a
/// new one then, but it looks for this error in another place.
fn unknown_key(error: &InvocationError) -> bool {
    use InvocationError::{Deserialize, Transport};
    let (Transport(error) | Deserialize(DeserializeError::Transport(error))) = error else {
        return false;
    };
    *error == transport::Error::BadStatus { status: 404 }
}

/// The waits of a data centre are kept by its number. No method has so small a
/// one.
pub(crate) fn waits_of(dc: i32) -> u32 {
    dc.unsigned_abs()
}

impl Courier {
    /// A new connection to a known data centre, with the key of the session.
    pub(crate) async fn line(&self, dc: i32) -> Option<Line> {
        let home_dc = self.session.home_dc_id().ok()?;
        let option = self.session.dc_option(dc).ok()??;
        let session = Arc::new(MemorySession::from(SessionData {
            home_dc,
            dc_options: [(dc, option)].into(),
            ..Default::default()
        }));
        let end = match &self.way {
            Way::Live(_, network, api_id) => {
                let network = *network;
                let params = spawn_blocking(move || params(network)).await.ok()?;
                // Updates come through the connection of the account alone.
                let SenderPool { runner, handle, .. } =
                    SenderPool::with_configuration(session.clone(), *api_id, params);
                End::Live {
                    handle: handle.thin,
                    runner: tokio::spawn(runner.run()),
                    proxy: network.socks5.is_some(),
                }
            }
            #[cfg(test)]
            Way::Fixture(_) => panic!("another data centre"),
            #[cfg(test)]
            Way::Slow(_, centres) => End::Town(centres.clone(), Default::default()),
        };
        Some(Line { dc, session, end })
    }

    /// Home learns two things only: the internet works, and how long this data
    /// centre wants to be left alone.
    pub(crate) async fn ask_there<R: RemoteCall + Identifiable>(
        &self,
        line: &Line,
        limit: Duration,
        request: &R,
    ) -> Result<R::Return, RpcFailure> {
        let method = waits_of(line.dc);
        self.shared.check(method)?;
        let call = Call {
            method,
            reply: Some(line.send(limit, R::CONSTRUCTOR_ID, request.to_bytes())),
            late: self.late.clone(),
        };
        let body = call.await;
        match &body {
            Ok(_) => {
                // While home is only slow. A dead home must be found out.
                let home = self.home().map(|(at, _)| at.elapsed());
                if home.is_some_and(|silent| silent <= RPC_TIMEOUT) {
                    self.shared.answered.set(Some(Instant::now()));
                }
            }
            Err(RpcFailure::Other(Failure::FloodWait(seconds))) => {
                let (now, wait) = (Instant::now(), Duration::from_secs((*seconds).into()));
                self.shared.wait(method, now.checked_add(wait));
                let _ = self.late.send((method, *seconds, now));
            }
            Err(_) => (),
        }
        decode(&Zeroizing::new(body?)).map_err(RpcFailure::Other)
    }
}

/// The other data centres of a test.
#[cfg(test)]
pub(crate) trait Centres: Send + Sync {
    /// The key of the new connection. A known one is named.
    fn open(self: Arc<Self>, dc: i32, key: Option<[u8; 256]>) -> Opening;
    fn ask(&self, dc: i32, call: Vec<u8>) -> Reply;
    fn closed(&self, dc: i32);
}

#[cfg(test)]
pub(crate) type Opening =
    std::pin::Pin<Box<dyn Future<Output = Result<[u8; 256], RpcFailure>> + Send>>;

/// Nothing may go to another data centre.
#[cfg(test)]
pub(crate) struct Nowhere;

#[cfg(test)]
impl Centres for Nowhere {
    fn open(self: Arc<Self>, dc: i32, _: Option<[u8; 256]>) -> Opening {
        panic!("a connection to {dc}")
    }
    fn ask(&self, dc: i32, _: Vec<u8>) -> Reply {
        panic!("a request to {dc}")
    }
    fn closed(&self, dc: i32) {
        panic!("no connection to {dc}")
    }
}

#[cfg(test)]
mod tests;
