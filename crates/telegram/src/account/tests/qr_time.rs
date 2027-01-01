// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic replies only. A skewed local clock is not authority to extend a QR.
use super::*;

fn export(expires: i32) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (
        f::auth::ExportLoginToken::CONSTRUCTOR_ID,
        Ok(e::auth::LoginToken::Token(t::auth::LoginToken {
            expires,
            token: vec![0; 32],
        })
        .to_bytes()),
    )
}

pub(super) fn config(date: i32) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let mut raw = 0i32.to_bytes();
    raw.extend(date.to_bytes());
    raw.extend((date + 1200).to_bytes());
    raw.extend(false.to_bytes());
    raw.extend(1i32.to_bytes());
    raw.extend(Vec::<e::DcOption>::new().to_bytes());
    raw.extend(String::new().to_bytes());
    raw.extend([0; 21 * 4]);
    raw.extend(String::new().to_bytes());
    raw.extend([0; 3 * 4]);
    let config = e::Config::Config(t::Config::from_bytes(&raw).unwrap());
    (f::help::GetConfig::CONSTRUCTOR_ID, Ok(config.to_bytes()))
}

fn now() -> i32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn skewed_clock_uses_server_date_only_for_an_implausible_expiry() {
    for offset in [-600, -31, 0, 600] {
        let server = now() + offset;
        let mut script = vec![export(server + 30)];
        if offset != 0 {
            script.push(config(server));
        }
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = fixture(&a, scripted(script));
        c.auth = Auth::Login;
        c.command(Command::LoginQr).await.unwrap();
        assert_eq!(c.auth, Auth::Qr);
        let ttl = c.refresh.unwrap().duration_since(Instant::now());
        assert!(ttl > Duration::from_secs(24) && ttl <= Duration::from_secs(30));
        assert!(matches!(rx.try_recv(), Ok(Event::Auth(Auth::Qr))));
        assert!(matches!(rx.try_recv(),Ok(Event::Qr(q)) if !q.expired()));
    }
}

#[tokio::test]
async fn server_expiry_and_wait_are_never_overridden() {
    let server = now() - 600;
    for (response, expected) in [
        (config(server + 31), Failure::Expired),
        (config(server - 240), Failure::Protocol),
        (
            (
                f::help::GetConfig::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::FloodWait(77))),
            ),
            Failure::FloodWait(77),
        ),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = fixture(&a, scripted(vec![export(server + 30), response]));
        c.auth = Auth::Login;
        assert_eq!(c.command(Command::LoginQr).await, Err(expected));
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn correcting_wall_time_cannot_extend_a_qr_past_refresh() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let server = now() - 600;
    let mut c = fixture(&a, scripted(vec![export(server + 30), config(server)]));
    c.auth = Auth::Login;
    c.command(Command::LoginQr).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Auth(Auth::Qr))));
    let Event::Qr(mut image) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(c.refresh, Some(image.deadline));
    assert!(image.dark(4, 4));
    // Simulate the wall clock moving back while the monotonic timer fires.
    image.expires = SystemTime::now() + Duration::from_secs(600);
    image.deadline = Instant::now();
    assert!(image.expired());
    assert!(!image.dark(4, 4));
}
