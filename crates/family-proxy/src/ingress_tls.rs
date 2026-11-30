//! TLS for the client-to-proxy hop, independent of optional HTTPS inspection.
//! Rustls owns parsing, key matching and the handshake. No plaintext fallback.

use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use rama::tls::rustls::dep::{rustls, tokio_rustls::TlsAcceptor};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use vantyr_network_pki::{read_bounded_private, read_bounded_public};

const MAX_CERT_BYTES: u64 = 64 * 1024;
const MAX_KEY_BYTES: u64 = 32 * 1024;
fn default_handshake_timeout() -> u64 {
    10
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerTlsConfig {
    pub certificate_file: String,
    pub private_key_file: String,
    #[serde(default = "default_handshake_timeout")]
    pub handshake_timeout_secs: u64,
}

impl ListenerTlsConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        for path in [&self.certificate_file, &self.private_key_file] {
            if path.len() > 1024 || path.contains('\0') || !Path::new(path).is_absolute() {
                bail!("proxy TLS requires bounded absolute certificate and key paths");
            }
        }
        if !(1..=30).contains(&self.handshake_timeout_secs) {
            bail!("proxy TLS handshake timeout must be 1..=30 seconds");
        }
        Ok(())
    }

    /// Used by the CLI's configuration check as well as before listener bind.
    pub fn check_materials(&self) -> Result<()> {
        self.load().map(drop)
    }

    pub(crate) fn load(&self) -> Result<TlsAcceptor> {
        self.validate()?;
        crate::inspection::install_crypto_provider();
        let cert = read_bounded_public(Path::new(&self.certificate_file), MAX_CERT_BYTES)
            .context("proxy TLS certificate file rejected")?;
        let key = read_bounded_private(Path::new(&self.private_key_file), MAX_KEY_BYTES)
            .context("proxy TLS private key file rejected")?;
        let chain = CertificateDer::pem_slice_iter(&cert)
            .collect::<Result<Vec<_>, _>>()
            .context("proxy TLS certificate PEM rejected")?;
        if chain.is_empty() || chain.len() > 8 {
            bail!("proxy TLS certificate chain must contain 1..=8 certificates");
        }
        let key = match PrivateKeyDer::from_pem_slice(&key) {
            Ok(parsed) => parsed,
            Err(_) => PrivateKeyDer::try_from(key)
                .map_err(|_| anyhow::anyhow!("proxy TLS private key must be valid PEM or DER"))?,
        };
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .context("proxy TLS protocol configuration rejected")?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .context("proxy TLS certificate and key do not match")?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}
