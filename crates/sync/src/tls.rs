use anyhow::{Result, ensure};
use duplex_governance::{PublicKey, Signer};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rcgen::{KeyPair, PKCS_ED25519, PublicKeyData};
use rustls::{
    DigitallySignedStruct, DistinguishedName, Error, SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{aws_lc_rs, verify_tls13_signature_with_raw_key},
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::{
        AlwaysResolvesServerRawPublicKeys,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::CertifiedKey,
};
use std::{fs, io::Write, path::Path, sync::Arc};

#[derive(Clone)]
pub struct Identity {
    cert: Arc<CertifiedKey>,
    signer: Arc<Signer>,
}

pub type Pin = blake3::Hash;
pub(crate) const ALPN: &[u8] = b"duplex/chat/4";
pub(crate) const JOIN_ALPN: &[u8] = b"duplex/join/1";
pub(crate) const LINK_ALPN: &[u8] = b"duplex/link/1";

impl Identity {
    pub fn load(path: &Path) -> Result<Self> {
        let der = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let bytes = KeyPair::generate_for(&PKCS_ED25519)?.serialize_der();
                let mut options = fs::OpenOptions::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.write(true).create_new(true).open(path)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                bytes
            }
            Err(e) => return Err(e.into()),
        };
        let signer = Arc::new(Signer::from_pkcs8(&der)?);
        let der = PrivatePkcs8KeyDer::from(der);
        let pair = KeyPair::from_pkcs8_der_and_sign_algo(&der, &PKCS_ED25519)?;
        let spki = pair.subject_public_key_info();
        ensure!(
            spki.as_slice() == signer.public_key().spki().as_slice(),
            "Ed25519 SPKI mismatch"
        );
        let key = aws_lc_rs::sign::any_supported_type(&der.into())?;
        Ok(Self {
            cert: Arc::new(CertifiedKey::new(vec![spki.into()], key)),
            signer,
        })
    }

    pub fn fingerprint(&self) -> Pin {
        blake3::hash(&self.cert.cert[0])
    }

    pub fn public_key(&self) -> PublicKey {
        self.signer.public_key()
    }

    pub fn signer(&self) -> &Arc<Signer> {
        &self.signer
    }

    /// Server configuration accepting both `duplex/chat/4` and `duplex/join/1` from any peer
    /// proving ownership of a valid Ed25519 raw public key. Membership / invite authorization
    /// is enforced dynamically immediately after handshake completion.
    pub(crate) fn server_dynamic(&self) -> Result<quinn::ServerConfig> {
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(Arc::new(AnyEd25519))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                self.cert.clone(),
            )));
        tls.alpn_protocols = vec![ALPN.to_vec(), JOIN_ALPN.to_vec(), LINK_ALPN.to_vec()];
        tls.send_tls13_tickets = 0;
        tls.ignore_client_order = true;
        let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        cfg.transport_config(transport());
        Ok(cfg)
    }

    #[allow(dead_code)]
    pub(crate) fn server(&self, pins: Vec<Pin>) -> Result<quinn::ServerConfig> {
        ensure!(
            !pins.contains(&self.fingerprint()),
            "Cannot pair with this device"
        );
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(Arc::new(Trusted(pins)))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                self.cert.clone(),
            )));
        tls.alpn_protocols = vec![ALPN.to_vec()];
        tls.send_tls13_tickets = 0;
        tls.ignore_client_order = true;
        let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        cfg.transport_config(transport());
        Ok(cfg)
    }

    pub(crate) fn client(&self, pin: Pin) -> Result<quinn::ClientConfig> {
        self.client_with_alpn(pin, ALPN)
    }

    pub(crate) fn client_join(&self, pin: Pin) -> Result<quinn::ClientConfig> {
        self.client_with_alpn(pin, JOIN_ALPN)
    }

    pub(crate) fn client_link(&self, pin: Pin) -> Result<quinn::ClientConfig> {
        self.client_with_alpn(pin, LINK_ALPN)
    }

    fn client_with_alpn(&self, pin: Pin, alpn: &[u8]) -> Result<quinn::ClientConfig> {
        let mut tls = rustls::ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Trusted(vec![pin])))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                self.cert.clone(),
            )));
        tls.alpn_protocols = vec![alpn.to_vec()];
        let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        cfg.transport_config(transport());
        Ok(cfg)
    }
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut cfg = quinn::TransportConfig::default();
    cfg.max_concurrent_uni_streams(32u8.into())
        .max_concurrent_bidi_streams(16u8.into())
        .keep_alive_interval(Some(std::time::Duration::from_secs(5)));
    Arc::new(cfg)
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    let mut p = aws_lc_rs::default_provider();
    p.kx_groups = vec![aws_lc_rs::kx_group::X25519MLKEM768];
    // rustls 0.23.48+ requires TLS13_AES_128_GCM_SHA256 in the provider for RFC 9001 QUIC Initial
    // packets (checked inside rustls::quic::{Client,Server}Connection::new even with quinn::with_initial).
    // List ChaCha20-Poly1305 first and enforce `ignore_client_order = true` so Duplex peers always
    // negotiate ChaCha20-Poly1305 for handshake and 1-RTT traffic.
    p.cipher_suites = vec![
        aws_lc_rs::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
    ];
    Arc::new(p)
}

#[derive(Debug)]
struct Trusted(Vec<Pin>);
impl Trusted {
    fn check(&self, key: &CertificateDer<'_>, chain: &[CertificateDer<'_>]) -> Result<(), Error> {
        if chain.is_empty() && self.0.contains(&blake3::hash(key)) {
            Ok(())
        } else {
            Err(Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }
}

#[derive(Debug)]
struct AnyEd25519;
impl AnyEd25519 {
    fn check(&self, key: &CertificateDer<'_>, chain: &[CertificateDer<'_>]) -> Result<(), Error> {
        if chain.is_empty() && PublicKey::from_spki(key).is_ok() {
            Ok(())
        } else {
            Err(Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }
}

macro_rules! signatures {
    () => {
        fn requires_raw_public_keys(&self) -> bool {
            true
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ED25519]
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            Err(Error::General("TLS 1.3 required".into()))
        }
        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            key: &CertificateDer<'_>,
            sig: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            if sig.scheme != SignatureScheme::ED25519 {
                return Err(Error::General("Ed25519 required".into()));
            }
            verify_tls13_signature_with_raw_key(
                msg,
                &key.as_ref().into(),
                sig,
                &aws_lc_rs::default_provider().signature_verification_algorithms,
            )
        }
    };
}
impl ServerCertVerifier for Trusted {
    signatures!();
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(key, chain)?;
        Ok(ServerCertVerified::assertion())
    }
}
impl ClientCertVerifier for Trusted {
    signatures!();
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(key, chain)?;
        Ok(ClientCertVerified::assertion())
    }
}
impl ClientCertVerifier for AnyEd25519 {
    signatures!();
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(key, chain)?;
        Ok(ClientCertVerified::assertion())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_enforces_chacha20_poly1305_and_x25519mlkem768() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("duplex-tls-{}", duplex_core::Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let a = Identity::load(&dir.join("a.pk8"))?;
        let b = Identity::load(&dir.join("b.pk8"))?;
        assert_eq!(a.fingerprint(), a.public_key().pin());
        assert_eq!(b.fingerprint(), b.public_key().pin());

        let mut server_tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(Arc::new(Trusted(vec![a.fingerprint()])))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                b.cert.clone(),
            )));
        server_tls.alpn_protocols = vec![ALPN.to_vec()];
        server_tls.send_tls13_tickets = 0;
        server_tls.ignore_client_order = true;

        // Even if a client offers AES-128-GCM first, server order forces ChaCha20-Poly1305.
        let mut client_provider = aws_lc_rs::default_provider();
        client_provider.kx_groups = vec![aws_lc_rs::kx_group::X25519MLKEM768];
        client_provider.cipher_suites = vec![
            aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
            aws_lc_rs::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ];
        let mut client_tls = rustls::ClientConfig::builder_with_provider(Arc::new(client_provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Trusted(vec![b.fingerprint()])))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                a.cert.clone(),
            )));
        client_tls.alpn_protocols = vec![ALPN.to_vec()];

        let mut client = rustls::quic::ClientConnection::new(
            Arc::new(client_tls),
            rustls::quic::Version::V1,
            ServerName::try_from("duplex.local")?.to_owned(),
            vec![],
        )?;
        let mut server = rustls::quic::ServerConnection::new(
            Arc::new(server_tls),
            rustls::quic::Version::V1,
            vec![],
        )?;

        let mut client_space = rustls::quic::Space::Initial;
        let mut server_space = rustls::quic::Space::Initial;
        let mut buf = Vec::new();
        for _ in 0..16 {
            buf.clear();
            let kc = client.write_hs(&mut buf);
            if !buf.is_empty() {
                server.read_hs_in_space(&buf, client_space)?;
            }
            if let Some(kc) = kc {
                client_space = match kc {
                    rustls::quic::KeyChange::Handshake { .. } => rustls::quic::Space::Handshake,
                    rustls::quic::KeyChange::OneRtt { .. } => rustls::quic::Space::ApplicationData,
                };
            }
            buf.clear();
            let kc = server.write_hs(&mut buf);
            if !buf.is_empty() {
                client.read_hs_in_space(&buf, server_space)?;
            }
            if let Some(kc) = kc {
                server_space = match kc {
                    rustls::quic::KeyChange::Handshake { .. } => rustls::quic::Space::Handshake,
                    rustls::quic::KeyChange::OneRtt { .. } => rustls::quic::Space::ApplicationData,
                };
            }
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
        }
        assert!(!client.is_handshaking() && !server.is_handshaking());
        assert_eq!(
            client.negotiated_cipher_suite().unwrap().suite(),
            rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256
        );
        assert_eq!(
            server.negotiated_cipher_suite().unwrap().suite(),
            rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256
        );
        assert_eq!(
            client.negotiated_key_exchange_group().unwrap().name(),
            rustls::NamedGroup::X25519MLKEM768
        );
        let _ = fs::remove_dir_all(dir);
        Ok(())
    }
}
