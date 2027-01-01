// SPDX-License-Identifier: GPL-3.0-or-later
//! The real connection, to nobody but this test.
use super::*;
use crate::{AccountId, Network, session::AccountSession, wire::Wire};
use grammers_client::tl::functions as f;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const SOON: Duration = Duration::from_secs(20);

/// The place of data centre 4, and a connection to it.
async fn line(proxy: Option<&TcpListener>) -> (TcpListener, Wire, Line) {
    let place = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let session = Arc::new(AccountSession::fresh(AccountId(2), 1));
    let mut option = session.dc_option(4).unwrap().unwrap();
    let std::net::SocketAddr::V4(address) = place.local_addr().unwrap() else {
        panic!("not the address of the test")
    };
    option.ipv4 = address;
    session.set_dc_option(&option).await.unwrap();
    let network = Network {
        ipv6: false,
        socks5: proxy.map(|proxy| proxy.local_addr().unwrap()),
    };
    let wire = Wire::open(session, 1, network);
    let line = wire.courier().line(4).await.unwrap();
    (place, wire, line)
}

async fn ping(wire: &Wire, line: &Line) -> Result<(), RpcFailure> {
    let ping = f::Ping { ping_id: 1 };
    wire.courier().ask_there(line, SOON, &ping).await.map(drop)
}

/// Nobody knocks at the place itself.
async fn untouched(place: &TcpListener) -> bool {
    let wait = Duration::from_millis(300);
    timeout(wait, place.accept()).await.is_err()
}

#[tokio::test]
async fn another_data_centre_is_reached_through_the_proxy_alone() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (place, wire, line) = line(Some(&proxy)).await;
    let port = place.local_addr().unwrap().port();
    let talk = async {
        let (mut stream, _) = proxy.accept().await.unwrap();
        let mut greeting = [0; 2];
        stream.read_exact(&mut greeting).await.unwrap();
        assert_eq!(greeting[0], 5);
        let mut methods = vec![0; greeting[1].into()];
        stream.read_exact(&mut methods).await.unwrap();
        assert!(methods.contains(&0));
        stream.write_all(&[5, 0]).await.unwrap();
        let mut target = [0; 10];
        stream.read_exact(&mut target).await.unwrap();
        assert_eq!(target[..8], [5, 1, 0, 1, 127, 0, 0, 1]);
        assert_eq!(target[8..], port.to_be_bytes());
        // Refused, and the connection ends.
        stream
            .write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(ping(&wire, &line), talk);
    assert_eq!(result, Err(RpcFailure::Other(Failure::Proxy)));
    assert!(untouched(&place).await);
    // A proxy which is not there is no reason to go without it.
    drop(proxy);
    assert_eq!(
        ping(&wire, &line).await,
        Err(RpcFailure::Other(Failure::Proxy))
    );
    assert!(untouched(&place).await);
}

/// Also in the middle of an attempt to connect.
#[tokio::test]
async fn a_dropped_connection_is_closed_at_once() {
    let (place, wire, line) = line(None).await;
    let mut stream = {
        let mut asked = std::pin::pin!(ping(&wire, &line));
        tokio::select! {
            result = &mut asked => panic!("{result:?}"),
            stream = place.accept() => stream.unwrap().0,
        }
    };
    let mut bytes = [0; 1];
    let read = timeout(SOON, stream.read_exact(&mut bytes)).await;
    assert!(read.unwrap().is_ok(), "nothing has been said");
    drop(line);
    let end = async { while matches!(stream.read(&mut [0; 512]).await, Ok(1..)) {} };
    assert!(timeout(SOON, end).await.is_ok());
    assert!(untouched(&place).await);
}
