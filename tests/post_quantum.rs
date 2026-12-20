#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "RCA-SCOPE-4: tests may use plain operators"
)]
//! SRV-23: the key exchange each client agrees on, with the
//! `post-quantum-cryptography` feature, measured rather than read from its source.
//!
//! Each client connects to a listener here that speaks as much of its protocol as comes
//! before TLS, then reads its `ClientHello` on rustls and notes the group agreed. The
//! listener offers every group, so a client without the hybrid shows a classical one.
//! No certificate has to be trusted: the group is settled before the client reads it.
//!
//! It is a binary of its own, as it installs the process's provider.

use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, mpsc},
    time::Duration,
};

use rustls::{
    NamedGroup, ProtocolVersion, ServerConfig, ServerConnection,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};

const HYBRID: NamedGroup = NamedGroup::X25519MLKEM768;
const PATIENCE: Duration = Duration::from_secs(30);

/// What a client's `ClientHello` settled: the TLS version, and with TLS 1.3 the group.
type Agreed = (ProtocolVersion, Option<NamedGroup>);

const HYBRID_OVER_TLS_13: Agreed = (ProtocolVersion::TLSv1_3, Some(HYBRID));

/// What a protocol does before TLS starts.
#[derive(Clone, Copy)]
enum Before {
    /// TLS from the first byte.
    Nothing,
    Postgres,
    MySql,
    /// TDS, which also carries the TLS handshake inside its own packets.
    SqlServer,
}

/// One TDS packet's body.
fn tds_packet(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut header = [0_u8; 8];
    stream.read_exact(&mut header)?;
    let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
    let mut body = vec![0; length.saturating_sub(header.len())];
    stream.read_exact(&mut body)?;
    Ok(body)
}

fn greet(stream: &mut TcpStream, before: Before) -> io::Result<()> {
    match before {
        Before::Nothing => Ok(()),
        Before::Postgres => {
            let mut request = [0_u8; 8];
            stream.read_exact(&mut request)?;
            assert_eq!(request, [0, 0, 0, 8, 4, 210, 22, 47], "an SSLRequest");
            stream.write_all(b"S")
        }
        Before::MySql => {
            // Protocol 41, TLS, secure connection, and plugin authentication, with the
            // flags clients expect beside them.
            let capabilities: u32 = 0x01AF_AA09;
            let [low_0, low_1, high_0, high_1] = capabilities.to_le_bytes();
            let mut hello = vec![10];
            hello.extend_from_slice(b"8.4.0\0");
            hello.extend_from_slice(&1_u32.to_le_bytes());
            hello.extend_from_slice(b"abcdefgh\0");
            hello.extend_from_slice(&[low_0, low_1, 0xFF, 2, 0, high_0, high_1, 21]);
            hello.extend_from_slice(&[0; 10]);
            hello.extend_from_slice(b"ijklmnopqrst\0caching_sha2_password\0");
            let length = u32::try_from(hello.len()).unwrap().to_le_bytes();
            stream.write_all(&[length[0], length[1], length[2], 0])?;
            stream.write_all(&hello)?;
            // The client's SSLRequest.
            stream.read_exact(&mut [0_u8; 36])
        }
        Before::SqlServer => {
            tds_packet(stream)?;
            // The answer to PRELOGIN: a version, and encryption on.
            let body = [
                0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 0xFF, // options
                16, 0, 0, 0, 0, 0, // version
                1, // ENCRYPT_ON
            ];
            let length = u16::try_from(body.len() + 8).unwrap().to_be_bytes();
            stream.write_all(&[4, 1, length[0], length[1], 0, 0, 1, 0])?;
            stream.write_all(&body)
        }
    }
}

fn server_config() -> Arc<ServerConfig> {
    let provider =
        Arc::clone(rustls::crypto::CryptoProvider::get_default().expect("provider installed"));
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap(),
    )
}

fn handshake(mut stream: TcpStream, before: Before) -> io::Result<Agreed> {
    stream.set_read_timeout(Some(PATIENCE))?;
    greet(&mut stream, before)?;
    let mut server = ServerConnection::new(server_config()).map_err(io::Error::other)?;
    loop {
        let bytes = if matches!(before, Before::SqlServer) {
            tds_packet(&mut stream)?
        } else {
            let mut buffer = [0_u8; 4096];
            let read = stream.read(&mut buffer)?;
            buffer.into_iter().take(read).collect()
        };
        if bytes.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            server.read_tls(&mut rest)?;
            server.process_new_packets().map_err(io::Error::other)?;
        }
        if let Some(version) = server.protocol_version() {
            let group = server.negotiated_key_exchange_group();
            return Ok((version, group.map(rustls::crypto::SupportedKxGroup::name)));
        }
    }
}

/// A listener on a free port, and the group its first client agrees on.
struct Listener {
    port: u16,
    agreed: mpsc::Receiver<io::Result<Agreed>>,
}

impl Listener {
    fn start(before: Before) -> Self {
        // First, as a service's `main` does, and as the guide says to.
        axa::tls::install_provider();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (send, agreed) = mpsc::channel();
        std::thread::spawn(move || {
            let result = listener
                .accept()
                .and_then(|(stream, _)| handshake(stream, before));
            // Nobody is left to tell when the test has given up.
            let _ = send.send(result);
        });
        Self { port, agreed }
    }

    /// Run `client` until its `ClientHello` has been read.
    async fn agreed(self, client: impl Future<Output = ()> + Send + 'static) -> Agreed {
        let client = tokio::spawn(client);
        let result = tokio::task::spawn_blocking(move || self.agreed.recv_timeout(PATIENCE))
            .await
            .unwrap();
        client.abort();
        result.expect("a client connects").expect("a ClientHello")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_http_client_agrees_the_hybrid() {
    use axa::http_client::{Client, Net};

    let listener = Listener::start(Before::Nothing);
    let url = format!("https://127.0.0.1:{}/", listener.port);
    let agreed = listener
        .agreed(async move {
            let loopback = Net::new([127, 0, 0, 1].into(), 32).unwrap();
            let client = Client::builder().allow_nets([loopback]).build().unwrap();
            let _ = client.get(&url).unwrap().send().await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_redis_cache_agrees_the_hybrid() {
    use axa::redis::{Cache, CacheConfig};

    let listener = Listener::start(Before::Nothing);
    let url = format!("rediss://127.0.0.1:{}", listener.port);
    let agreed = listener
        .agreed(async move {
            let config = CacheConfig::new(url, "test", Duration::from_secs(60));
            let cache = Cache::connect(&config).await.unwrap();
            let _ = cache.ping().await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_redis_rate_limit_agrees_the_hybrid() {
    use std::num::NonZeroU32;

    use axa::ratelimit::shared::{MIN_SECRET_BYTES, SharedLimiter, Store, WhenDown};

    let listener = Listener::start(Before::Nothing);
    let url = format!("rediss://127.0.0.1:{}", listener.port);
    let agreed = listener
        .agreed(async move {
            let one = NonZeroU32::new(1).unwrap();
            let store = Store::connect_redis(&url).unwrap();
            let limiter = SharedLimiter::new(
                store,
                "test",
                one,
                one,
                &[0x42; MIN_SECRET_BYTES],
                WhenDown::Refuse,
            )
            .unwrap();
            let _ = limiter.check("client").await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_agrees_the_hybrid() {
    use axa::mail::{Mailer, Message};

    let listener = Listener::start(Before::Nothing);
    let url = format!("smtps://127.0.0.1:{}", listener.port);
    let agreed = listener
        .agreed(async move {
            let message = Message::builder()
                .from("a@example.com".parse().unwrap())
                .to("b@example.com".parse().unwrap())
                .subject("test")
                .body("test".to_string())
                .unwrap();
            let _ = Mailer::from_url(&url, true).unwrap().send(&message).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

/// Set only in the child below, which reads the S3 settings from its environment.
const S3_CHILD: &str = "AXA_PQ_S3_CHILD";

#[tokio::test(flavor = "multi_thread")]
async fn s3_storage_agrees_the_hybrid() {
    use axa::storage::{Key, Storage};

    if std::env::var_os(S3_CHILD).is_some() {
        let storage = Storage::from_url("s3://bucket", true).unwrap();
        let _ = storage.head(&Key::new("object").unwrap()).await;
        return;
    }
    let listener = Listener::start(Before::Nothing);
    // A process of its own, as setting a variable in this one needs `unsafe`.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "s3_storage_agrees_the_hybrid"])
        .env(S3_CHILD, "1")
        .env(
            "AWS_ENDPOINT",
            format!("https://127.0.0.1:{}", listener.port),
        )
        .env("AWS_ACCESS_KEY_ID", "test")
        .env("AWS_SECRET_ACCESS_KEY", "test")
        .env("AWS_REGION", "us-east-1")
        .env_remove("AWS_ALLOW_HTTP")
        .env_remove("AWS_ENDPOINT_URL_S3")
        .spawn()
        .unwrap();
    let agreed = listener.agreed(async {}).await;
    // It would go on retrying a listener that has gone.
    let _ = child.kill();
    child.wait().unwrap();
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_keycloak_key_fetch_agrees_the_hybrid() {
    use axa::keycloak::{KeycloakSettings, KeycloakVerifier};

    let listener = Listener::start(Before::Nothing);
    let port = listener.port;
    let agreed = listener
        .agreed(async move {
            let settings: KeycloakSettings = serde_json::from_value(serde_json::json!({
                "url": format!("https://127.0.0.1:{port}"),
                "realm": "test",
                "audiences": ["test"],
            }))
            .unwrap();
            let _verifier = KeycloakVerifier::new(settings).unwrap();
            // Discovery runs in the background.
            tokio::time::sleep(PATIENCE).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn opentelemetry_export_agrees_the_hybrid() {
    use axa::opentelemetry::{Config, start};
    use tracing_subscriber::{Registry, layer::SubscriberExt};

    let listener = Listener::start(Before::Nothing);
    let endpoint = format!("https://127.0.0.1:{}", listener.port);
    let agreed = listener
        .agreed(async move {
            let mut config = Config::new("test", "0");
            config.endpoint = Some(endpoint);
            let telemetry = start(&config).unwrap();
            let subscriber = Registry::default().with(telemetry.layers());
            tracing::subscriber::with_default(subscriber, || {
                drop(tracing::info_span!("measured").entered());
            });
            let _ = tokio::task::spawn_blocking(move || telemetry.shutdown()).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_diesel_agrees_the_hybrid() {
    use axa::postgres_diesel::{PoolConfig, connect};

    let listener = Listener::start(Before::Postgres);
    let uri = format!(
        "postgres://u:p@127.0.0.1:{}/db?sslmode=require",
        listener.port
    );
    let agreed = listener
        .agreed(async move {
            let _ = connect(&PoolConfig::new(uri)).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_toasty_agrees_the_hybrid() {
    use axa::postgres_toasty::{PoolConfig, connect, toasty};

    let listener = Listener::start(Before::Postgres);
    let uri = format!(
        "postgres://u:p@127.0.0.1:{}/db?sslmode=require",
        listener.port
    );
    let agreed = listener
        .agreed(async move {
            let _ = connect(&PoolConfig::new(uri), toasty::schema::ModelSet::new()).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_diesel_agrees_the_hybrid() {
    use axa::mysql_diesel::{PoolConfig, connect};

    let listener = Listener::start(Before::MySql);
    let uri = format!(
        "mysql://u:p@127.0.0.1:{}/db?ssl-mode=REQUIRED",
        listener.port
    );
    let agreed = listener
        .agreed(async move {
            let _ = connect(&PoolConfig::new(uri)).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

/// Connect to SQL Server with `encrypt`, speaking what comes before TLS in that mode.
async fn sql_server(before: Before, encrypt: &str) -> Agreed {
    use axa::mssql::{PoolConfig, connect};

    let listener = Listener::start(before);
    let text = format!(
        "Server=tcp:127.0.0.1,{};User Id=u;Password=p;Encrypt={encrypt};TrustServerCertificate=true",
        listener.port
    );
    listener
        .agreed(async move {
            let _ = connect(&PoolConfig::new(text)).await;
        })
        .await
}

/// `Encrypt=strict`, TDS 8.0, is TLS from the first byte.
#[tokio::test(flavor = "multi_thread")]
async fn sql_server_with_strict_encryption_agrees_the_hybrid() {
    let agreed = sql_server(Before::Nothing, "strict").await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}

/// The gap the guide states: below `strict`, the driver offers TLS 1.2 alone, which has
/// no hybrid. When this fails, the guide, SRV-23, and `axa::tls` should say so.
#[tokio::test(flavor = "multi_thread")]
async fn sql_server_without_strict_encryption_stays_on_tls_12() {
    let (version, group) = sql_server(Before::SqlServer, "true").await;
    assert_eq!(version, ProtocolVersion::TLSv1_2);
    assert_ne!(group, Some(HYBRID));
}

/// sqlx names its provider itself, aws-lc-rs, so its connections agree the hybrid too.
#[tokio::test(flavor = "multi_thread")]
async fn sqlx_agrees_the_hybrid() {
    use axa::postgres_sqlx::{PoolConfig, connect};

    let listener = Listener::start(Before::Postgres);
    let uri = format!(
        "postgres://u:p@127.0.0.1:{}/db?sslmode=require",
        listener.port
    );
    let agreed = listener
        .agreed(async move {
            let _ = connect(&PoolConfig::new(uri)).await;
        })
        .await;
    assert_eq!(agreed, HYBRID_OVER_TLS_13);
}
