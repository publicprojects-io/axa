//! The TLS crypto provider every connection a service makes shares.
//!
//! The provider is aws-lc-rs. rustls needs one process-wide provider, and some
//! libraries, such as reqwest's `rustls-no-provider`, panic on their first connection
//! with none installed. Axa installs aws-lc-rs before it opens a connection: in
//! `db::connect` and [`crate::AppContext::new`]. `axa-test` installs it before a test
//! boots. A service's own code that runs earlier, such as a test that builds a client
//! without booting, calls [`install_provider`] itself.
//!
//! The `postgres-toasty` feature builds `ring` too, which its driver names. rustls
//! then picks neither by itself, so call [`install_provider`] as the first
//! line of `main`, before anything else connects. The `keycloak` and `paseto` features
//! also build `ring`, to check and make token signatures, not for TLS.
//!
//! # Post-quantum key exchange
//!
//! A TLS 1.3 connection offers the hybrid group `X25519MLKEM768` alongside the
//! classical groups, so an old peer connects as before. From `rustls` 0.23.48,
//! aws-lc-rs offers `X25519MLKEM768` first by default; the
//! `post-quantum-cryptography` feature also enables `rustls/prefer-post-quantum` so
//! builds locked to an earlier `rustls` 0.23 release prefer it too.
//!
//! [`install_counting_provider`] counts the group each connection agreed on, so that a
//! hybrid that is lost shows.
//!
//! It does **not** reach SQL Server unless the connection string says `encrypt=strict`,
//! as the driver otherwise offers TLS 1.2 alone. Nor does it change any signature,
//! token, or inbound TLS. See `help/post-quantum-cryptography` in the repository.

use std::sync::{Mutex, OnceLock, PoisonError};

use rustls::{
    NamedGroup, ProtocolVersion, SupportedProtocolVersion,
    crypto::{
        ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
    },
    ffdhe_groups::FfdheGroup,
};

/// Install Axa's rustls crypto provider for the process, aws-lc-rs, unless one is
/// already installed. Safe to call any number of times, from any thread.
pub fn install_provider() {
    // An error means another provider is installed already, which is what we want.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// The key exchanges completed through [`install_counting_provider`], by group.
static AGREED: Mutex<Vec<(NamedGroup, u64)>> = Mutex::new(Vec::new());

/// [`install_provider`], counting the group each TLS handshake agrees on, for
/// [`key_exchanges`] to tell. Call it as the first line of `main`: it answers `false`,
/// and counts nothing, when the process already has a provider.
///
/// The key exchange is aws-lc-rs's own, unchanged: each is passed on and counted once it
/// succeeds.
#[must_use = "it counts nothing when another provider was installed first"]
pub fn install_counting_provider() -> bool {
    counting_provider().install_default().is_ok()
}

/// How many TLS key exchanges have completed on each group, such as `X25519MLKEM768`,
/// since [`install_counting_provider`] was called, in the order first seen. Empty without
/// it. A classical group that appears, or grows, where every peer should offer the hybrid
/// is a connection that lost it without an error.
///
/// It counts the connections that take the process's provider: HTTP clients, object
/// stores, Redis, mail, and the databases through Toasty on Postgres, Diesel on MySQL, and
/// SQL Server. sqlx, and so all that is built on it, and `axa-postgres-diesel` name aws-lc-rs
/// themselves, and are not counted. Nor is the inbound TLS a proxy ends. It cannot name the
/// peer.
#[must_use]
pub fn key_exchanges() -> Vec<(String, u64)> {
    let agreed = AGREED.lock().unwrap_or_else(PoisonError::into_inner);
    agreed
        .iter()
        .map(|(group, count)| (format!("{group:?}"), *count))
        .collect()
}

fn count(group: NamedGroup) {
    let mut agreed = AGREED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, count)) = agreed.iter_mut().find(|(known, _)| *known == group) {
        // Past what a `u64` holds, the count stays where it is: ARI-13.
        if let Some(next) = count.checked_add(1) {
            *count = next;
        }
    } else {
        agreed.push((group, 1));
    }
}

/// aws-lc-rs's provider with each of its groups wrapped in [`Counted`].
fn counting_provider() -> CryptoProvider {
    // rustls asks for groups that live as long as the process, so they are made once.
    static GROUPS: OnceLock<Vec<&'static dyn SupportedKxGroup>> = OnceLock::new();
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups.clone_from(GROUPS.get_or_init(|| {
        provider
            .kx_groups
            .iter()
            .map(|group| -> &'static dyn SupportedKxGroup { Box::leak(Box::new(Counted(*group))) })
            .collect()
    }));
    provider
}

/// A group whose completed exchanges are counted. Every method of the trait is passed on,
/// those with a default too, or a default would stand in for the group's own answer.
#[derive(Debug)]
struct Counted(&'static dyn SupportedKxGroup);

impl SupportedKxGroup for Counted {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        Ok(Box::new(CountedExchange(self.0.start()?)))
    }

    fn start_and_complete(
        &self,
        peer_pub_key: &[u8],
    ) -> Result<CompletedKeyExchange, rustls::Error> {
        let completed = self.0.start_and_complete(peer_pub_key)?;
        count(completed.group);
        Ok(completed)
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        self.0.ffdhe_group()
    }

    fn name(&self) -> NamedGroup {
        self.0.name()
    }

    fn fips(&self) -> bool {
        self.0.fips()
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        self.0.usable_for_version(version)
    }
}

/// An exchange under way on a [`Counted`] group.
struct CountedExchange(Box<dyn ActiveKeyExchange>);

impl ActiveKeyExchange for CountedExchange {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, rustls::Error> {
        let group = self.0.group();
        let secret = self.0.complete(peer_pub_key)?;
        count(group);
        Ok(secret)
    }

    fn complete_for_tls_version(
        self: Box<Self>,
        peer_pub_key: &[u8],
        tls_version: &SupportedProtocolVersion,
    ) -> Result<SharedSecret, rustls::Error> {
        let group = self.0.group();
        let secret = self.0.complete_for_tls_version(peer_pub_key, tls_version)?;
        count(group);
        Ok(secret)
    }

    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        self.0.hybrid_component()
    }

    /// The peer took the classical half of a hybrid offer, so that is the group agreed.
    fn complete_hybrid_component(
        self: Box<Self>,
        peer_pub_key: &[u8],
    ) -> Result<SharedSecret, rustls::Error> {
        let group = self.0.hybrid_component().map(|(group, _)| group);
        let secret = self.0.complete_hybrid_component(peer_pub_key)?;
        count(group.unwrap_or(NamedGroup::Unknown(0)));
        Ok(secret)
    }

    fn pub_key(&self) -> &[u8] {
        self.0.pub_key()
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        self.0.ffdhe_group()
    }

    fn group(&self) -> NamedGroup {
        self.0.group()
    }
}

/// Whether a rustls crypto provider is installed for the process, Axa's or another.
#[must_use]
pub fn is_installed() -> bool {
    rustls::crypto::CryptoProvider::get_default().is_some()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
    use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};

    use super::{CryptoProvider, Mutex, PoisonError, install_provider};

    /// Handshake in memory on the installed provider, as a client that names no
    /// provider does, and name the key exchange group the two agreed.
    fn negotiated_group() -> String {
        install_provider();
        let provider =
            Arc::clone(rustls::crypto::CryptoProvider::get_default().expect("provider installed"));
        agreed_between(Arc::clone(&provider), provider)
    }

    /// The group a client and a server on these providers agree.
    fn agreed_between(client: Arc<CryptoProvider>, server: Arc<CryptoProvider>) -> String {
        let made =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
        let mut roots = RootCertStore::empty();
        roots.add(made.cert.der().clone()).expect("root");
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let server = ServerConfig::builder_with_provider(server)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .expect("server config");
        let client = ClientConfig::builder_with_provider(client)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from("localhost").expect("name");
        let mut client = ClientConnection::new(Arc::new(client), name).expect("client");
        let mut server = ServerConnection::new(Arc::new(server)).expect("server");
        // A handshake is a few flights; the bound keeps a broken one from spinning.
        for _ in 0..10_u8 {
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).expect("client writes");
            }
            let mut rest = wire.as_slice();
            while !rest.is_empty() {
                server.read_tls(&mut rest).expect("server reads");
                server.process_new_packets().expect("server accepts");
            }
            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).expect("server writes");
            }
            let mut rest = wire.as_slice();
            while !rest.is_empty() {
                client.read_tls(&mut rest).expect("client reads");
                client.process_new_packets().expect("client accepts");
            }
        }
        assert!(!client.is_handshaking(), "the handshake finished");
        let group = client.negotiated_key_exchange_group().expect("a group");
        format!("{:?}", group.name())
    }

    /// Held by each test that counts, as the counts are the process's.
    static COUNTING: Mutex<()> = Mutex::new(());

    #[test]
    fn each_group_agreed_is_counted_and_a_lost_hybrid_shows() {
        let _alone = COUNTING.lock().unwrap_or_else(PoisonError::into_inner);
        let plain = || Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let counting = || Arc::new(super::counting_provider());
        let counted = |name: &str| {
            super::key_exchanges()
                .into_iter()
                .find(|(group, _)| group == name)
                .map_or(0, |(_, count)| count)
        };
        let names = |provider: &CryptoProvider| -> Vec<_> {
            provider
                .kx_groups
                .iter()
                .map(|group| group.name())
                .collect()
        };
        assert_eq!(names(&counting()), names(&plain()), "the same offer");

        let agreed = agreed_between(plain(), plain());
        let before = counted(&agreed);
        assert_eq!(agreed_between(counting(), plain()), agreed);
        assert_eq!(counted(&agreed), before + 1, "as a client");
        assert_eq!(agreed_between(plain(), counting()), agreed);
        assert_eq!(counted(&agreed), before + 2, "as a server");

        // A peer that knows no hybrid takes the classical half of the offer.
        let mut old = rustls::crypto::aws_lc_rs::default_provider();
        old.kx_groups
            .retain(|group| group.name() == rustls::NamedGroup::X25519);
        let before = counted("X25519");
        assert_eq!(agreed_between(counting(), Arc::new(old)), "X25519");
        assert_eq!(counted("X25519"), before + 1);

        // Once the process has a provider, it is too late to count.
        install_provider();
        assert!(!super::install_counting_provider());
    }

    /// A group as a FIPS build has them, and one of finite fields, which aws-lc-rs has not.
    #[derive(Debug)]
    struct Approved;

    impl super::SupportedKxGroup for Approved {
        fn start(&self) -> Result<Box<dyn super::ActiveKeyExchange>, rustls::Error> {
            Err(rustls::Error::General("a stand-in".to_string()))
        }
        fn name(&self) -> rustls::NamedGroup {
            rustls::NamedGroup::FFDHE2048
        }
        fn fips(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_counted_group_is_as_approved_as_the_group_itself() {
        use super::SupportedKxGroup as _;
        let counted = super::Counted(&Approved);
        assert!(counted.fips());
        assert!(counted.ffdhe_group().is_some());
        assert!(counted.start().is_err());
    }

    #[test]
    fn a_counted_group_answers_every_question_as_the_group_itself_does() {
        use rustls::ProtocolVersion::{TLSv1_2, TLSv1_3};
        let _alone = COUNTING.lock().unwrap_or_else(PoisonError::into_inner);
        let plain = rustls::crypto::aws_lc_rs::default_provider().kx_groups;
        let counted = super::counting_provider().kx_groups;
        assert_eq!(plain.len(), counted.len());
        let all = &plain;
        for (plain, counted) in plain.iter().zip(&counted) {
            assert_eq!(counted.name(), plain.name());
            assert_eq!(counted.fips(), plain.fips());
            assert_eq!(
                counted.ffdhe_group().is_some(),
                plain.ffdhe_group().is_some()
            );
            for version in [TLSv1_2, TLSv1_3] {
                assert_eq!(
                    counted.usable_for_version(version),
                    plain.usable_for_version(version)
                );
            }

            // Both ends reach one secret, whichever way the exchange is completed.
            let started = counted.start().unwrap();
            let same = plain.start().unwrap();
            assert_eq!(started.group(), same.group());
            assert_eq!(
                started.ffdhe_group().is_some(),
                same.ffdhe_group().is_some()
            );
            assert_eq!(started.pub_key().len(), same.pub_key().len());
            assert_eq!(
                started
                    .hybrid_component()
                    .map(|(group, key)| (group, key.len())),
                same.hybrid_component()
                    .map(|(group, key)| (group, key.len()))
            );
            let answer = plain.start_and_complete(started.pub_key()).unwrap();
            let secret = started.complete(&answer.pub_key).unwrap();
            assert_eq!(secret.secret_bytes(), answer.secret.secret_bytes());

            let started = counted.start().unwrap();
            let answer = plain.start_and_complete(started.pub_key()).unwrap();
            let secret = started
                .complete_for_tls_version(&answer.pub_key, &rustls::version::TLS13)
                .unwrap();
            assert_eq!(secret.secret_bytes(), answer.secret.secret_bytes());

            // A peer that takes the classical half of a hybrid offer.
            let started = counted.start().unwrap();
            if let Some((group, key)) = started.hybrid_component() {
                let classical = all.iter().find(|one| one.name() == group).unwrap();
                let answer = classical.start_and_complete(key).unwrap();
                let secret = started.complete_hybrid_component(&answer.pub_key).unwrap();
                assert_eq!(secret.secret_bytes(), answer.secret.secret_bytes());
            }

            // A share that makes no sense is refused, as by the group itself.
            assert!(counted.start_and_complete(&[]).is_err());
        }
    }

    #[cfg(not(feature = "post-quantum-cryptography"))]
    #[test]
    fn the_provider_is_aws_lc_rs_and_installing_it_twice_is_harmless() {
        install_provider();
        install_provider();
        assert!(super::is_installed());
        let installed = rustls::crypto::CryptoProvider::get_default().expect("installed");
        let ours = rustls::crypto::aws_lc_rs::default_provider();
        assert_eq!(
            format!("{:?}", installed.kx_groups),
            format!("{:?}", ours.kx_groups)
        );
        let first = ours
            .kx_groups
            .first()
            .expect("aws-lc-rs has default key-exchange groups");
        let negotiated = negotiated_group();
        assert_eq!(negotiated, format!("{:?}", first.name()));
        assert!(
            matches!(negotiated.as_str(), "X25519MLKEM768" | "X25519"),
            "unexpected default group: {negotiated}"
        );
    }

    #[cfg(feature = "post-quantum-cryptography")]
    #[test]
    fn with_post_quantum_cryptography_a_handshake_takes_the_hybrid_group() {
        install_provider();
        install_provider();
        assert!(super::is_installed());
        assert_eq!(negotiated_group(), "X25519MLKEM768");
    }
}
