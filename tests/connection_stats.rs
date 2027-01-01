//! SRV-26: what `connection_stats` counts. A process of its own, as the gauge is the
//! process's, and another test's server would add to it.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]

use std::{net::SocketAddr, time::Duration};

use axa::server;
use axum::{Router, body::Body, extract::Request, response::Response, routing::get};
use hyper_util::rt::TokioIo;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Upgrades, and keeps the socket until its client closes it.
async fn upgrade(request: Request) -> Response {
    let upgrade = hyper::upgrade::on(request);
    tokio::spawn(async move {
        let mut socket = TokioIo::new(upgrade.await.unwrap());
        let mut byte = [0; 1];
        while socket.read_exact(&mut byte).await.is_ok() {}
    });
    Response::builder()
        .status(axum::http::StatusCode::SWITCHING_PROTOCOLS)
        .header("connection", "upgrade")
        .header("upgrade", "test")
        .body(Body::empty())
        .unwrap()
}

async fn upgraded(address: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: test\r\n\r\n")
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    stream
}

#[tokio::test]
async fn connection_stats_counts_an_upgraded_connection_until_its_socket_closes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route("/", get(upgrade));
    tokio::spawn(server::serve_until(app, listener, std::future::pending()));
    let mut clients = Vec::new();
    for _ in 0..3_u8 {
        clients.push(upgraded(address).await);
    }
    // The tasks that served the upgrades end once the sockets are handed over.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server::connection_stats().open, 3);
    drop(clients);
    tokio::time::timeout(Duration::from_secs(5), async {
        while server::connection_stats().open > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a closed socket is no longer counted");
}
