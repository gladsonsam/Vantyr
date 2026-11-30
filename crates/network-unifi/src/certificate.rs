//! Certificate review sends no HTTP request or credentials. The review
//! verifier records the public leaf and ALWAYS rejects the TLS handshake.
//! A later, explicitly approved connection uses normal WebPKI verification.
use crate::{config::validated_url, Error};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    CertificateError, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use x509_parser::{extensions::GeneralName, parse_x509_certificate};

const MAX_CERT_BYTES: usize = 32 * 1024;

#[derive(Serialize)]
pub struct CertificateReview {
    pub base_url: String,
    pub connect_ip: Option<IpAddr>,
    pub sha256: String,
    pub names: Vec<String>,
    pub expires_at: String,
    pub certificate_pem: String,
    pub requires_approval: bool,
    pub usable: bool,
}

#[derive(Debug)]
struct Capture {
    leaf: Mutex<Option<(Vec<u8>, bool)>>,
    standard: Arc<WebPkiServerVerifier>,
}
impl ServerCertVerifier for Capture {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if leaf.len() <= MAX_CERT_BYTES {
            let trusted = self
                .standard
                .verify_server_cert(leaf, chain, name, ocsp, now)
                .is_ok();
            *self
                .leaf
                .lock()
                .map_err(|_| rustls::Error::General("certificate review unavailable".into()))? =
                Some((leaf.as_ref().to_vec(), trusted));
        }
        // Deliberately terminate BEFORE a usable TLS stream or HTTP exists.
        Err(rustls::Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ))
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.standard
            .verify_tls12_signature(message, cert, signature)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.standard
            .verify_tls13_signature(message, cert, signature)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.standard.supported_verify_schemes()
    }
}

fn verifier(roots: RootCertStore) -> Result<Arc<WebPkiServerVerifier>, Error> {
    WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .build()
    .map_err(|_| Error::InvalidConfig("certificate review verifier unavailable".into()))
}

pub async fn inspect(address: &str) -> Result<CertificateReview, Error> {
    if address.len() > 2048 {
        return Err(Error::LimitExceeded("console address"));
    }
    let mut url = validated_url(address, true)?;
    let host = url
        .host_str()
        .ok_or_else(|| Error::InvalidConfig("console address is missing".into()))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if let Ok(ip) = host.parse::<IpAddr>() {
        if ip.is_unspecified() || ip.is_multicast() {
            return Err(Error::InvalidConfig(
                "use a concrete console address".into(),
            ));
        }
    }
    let name = ServerName::try_from(host.clone())
        .map_err(|_| Error::InvalidConfig("console name is invalid".into()))?;
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let capture = Arc::new(Capture {
        leaf: Mutex::new(None),
        standard: verifier(roots)?,
    });
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| Error::InvalidConfig("TLS versions unavailable".into()))?
    .dangerous()
    .with_custom_certificate_verifier(capture.clone())
    .with_no_client_auth();
    let peer = tokio::time::timeout(Duration::from_secs(5), async {
        let tcp = TcpStream::connect((host.as_str(), url.port_or_known_default().unwrap_or(443)))
            .await
            .map_err(|_| Error::Transport("console certificate connection"))?;
        let peer = tcp
            .peer_addr()
            .map_err(|_| Error::Transport("console certificate peer"))?;
        // This must fail: Capture never accepts any certificate.
        if TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .is_ok()
        {
            return Err(Error::Transport("certificate review did not stop"));
        }
        Ok(peer)
    })
    .await
    .map_err(|_| Error::Transport("console certificate timeout"))??;
    let (der, trusted) = capture
        .leaf
        .lock()
        .map_err(|_| Error::Transport("console certificate review"))?
        .take()
        .ok_or(Error::Transport(
            "console did not present a usable certificate",
        ))?;
    let (_, cert) =
        parse_x509_certificate(&der).map_err(|_| Error::Malformed("console certificate"))?;
    let sans = cert
        .subject_alternative_name()
        .map_err(|_| Error::Malformed("console certificate names"))?;
    let mut names = Vec::new();
    if let Some(sans) = sans {
        for value in &sans.value.general_names {
            if names.len() == 32 {
                break;
            }
            if let GeneralName::DNSName(value) = value {
                if value.len() <= 253
                    && value.is_ascii()
                    && !value.contains('*')
                    && !value.chars().any(char::is_control)
                    && url::Host::parse(value).is_ok()
                {
                    names.push(value.to_ascii_lowercase());
                }
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    names.retain(|name| seen.insert(name.clone()));
    let expires_at = chrono::DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)
        .ok_or(Error::Malformed("console certificate expiry"))?
        .to_rfc3339();
    let valid_now = cert.validity().is_valid();
    let leaf = CertificateDer::from(der.clone());
    let mut usable = trusted && valid_now;
    if !trusted && cert.subject() == cert.issuer() && valid_now {
        let mut roots = RootCertStore::empty();
        roots
            .add(leaf.clone())
            .map_err(|_| Error::Malformed("console certificate trust"))?;
        let approved = verifier(roots)?;
        // Prefer the entered name if the observed certificate actually covers it.
        let candidates = std::iter::once(host.clone()).chain(names.iter().cloned());
        for candidate in candidates {
            let Ok(name) = ServerName::try_from(candidate.clone()) else {
                continue;
            };
            if approved
                .verify_server_cert(&leaf, &[], &name, &[], UnixTime::now())
                .is_ok()
            {
                url.set_host(Some(&candidate))
                    .map_err(|_| Error::Malformed("console certificate name"))?;
                usable = true;
                break;
            }
        }
    }
    let connect_ip = matches!(url.host(), Some(url::Host::Domain(_))).then_some(peer.ip());
    let encoded = STANDARD.encode(&der);
    let wrapped = encoded
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(CertificateReview {
        base_url: url.to_string().trim_end_matches('/').to_owned(),
        connect_ip,
        sha256: Sha256::digest(&der)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        names,
        expires_at,
        certificate_pem: format!(
            "-----BEGIN CERTIFICATE-----\n{wrapped}\n-----END CERTIFICATE-----\n"
        ),
        requires_approval: !trusted,
        usable,
    })
}
