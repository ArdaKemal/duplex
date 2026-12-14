use anyhow::{Result, ensure};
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

pub struct Identity(Arc<CertifiedKey>);
pub type Pin = blake3::Hash;
const ALPN: &[u8] = b"duplex/chat/1";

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
        let der = PrivatePkcs8KeyDer::from(der);
        let pair = KeyPair::from_pkcs8_der_and_sign_algo(&der, &PKCS_ED25519)?;
        let key = aws_lc_rs::sign::any_supported_type(&der.into())?;
        Ok(Self(Arc::new(CertifiedKey::new(
            vec![pair.subject_public_key_info().into()],
            key,
        ))))
    }

    pub fn fingerprint(&self) -> Pin {
        blake3::hash(&self.0.cert[0])
    }

    pub(crate) fn server(&self, pins: Vec<Pin>) -> Result<quinn::ServerConfig> {
        ensure!(
            !pins.contains(&self.fingerprint()),
            "Cannot pair with this device"
        );
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(Arc::new(Trusted(pins)))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                self.0.clone(),
            )));
        tls.alpn_protocols = vec![ALPN.to_vec()];
        tls.send_tls13_tickets = 0;
        let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        cfg.transport_config(transport());
        Ok(cfg)
    }

    pub(crate) fn client(&self, pin: Pin) -> Result<quinn::ClientConfig> {
        let mut tls = rustls::ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Trusted(vec![pin])))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                self.0.clone(),
            )));
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        cfg.transport_config(transport());
        Ok(cfg)
    }
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut cfg = quinn::TransportConfig::default();
    cfg.max_concurrent_uni_streams(0u8.into())
        .max_concurrent_bidi_streams(1u8.into())
        .keep_alive_interval(Some(std::time::Duration::from_secs(5)));
    Arc::new(cfg)
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    let mut p = aws_lc_rs::default_provider();
    p.kx_groups = vec![aws_lc_rs::kx_group::X25519MLKEM768];
    // QUIC Initial packets require AES-128. Prefer ChaCha for application traffic.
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
