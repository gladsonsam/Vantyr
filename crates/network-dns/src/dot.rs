//! Protected certificate custody, one-shot TLS preparation and bounded
//! operator-triggered rotation for the explicit DNS-over-TLS, DNS-over-HTTPS
//! (HTTP/2), HTTP/3 and DNS-over-QUIC server listeners.
//!
//! This module only turns operator-supplied certificate/key *paths* into
//! maintained rustls identities and `ServerConfig`s. It never generates
//! material, never installs a host CA, never installs a custom/insecure
//! verifier and never writes to disk. All listeners share the
//! same immutable `FilteringHandler` state as the plaintext sockets, so
//! decrypted queries receive the identical immutable policy and source-IP
//! device mapping.
//!
//! All enabled listeners are prepared ONCE, for the config actually selected
//! (bootstrap or persisted bundle), before any durable state write and before
//! any socket bind. The prepared bundle is passed through to `serve`, so no
//! path is re-read and there is no preflight/reload window in which the on-disk
//! material can change between validation and use.
//!
//! Rotation uses ONE shared resolver manager: each registered `ServerConfig`
//! keeps its pinned protocol versions, ALPN and QUIC 0-RTT settings verbatim and
//! resolves its identity through a thin adapter that reads one role from a
//! single immutable `CertificateSet` behind a `RwLock`. An explicit operator
//! operation revalidates every enabled identity at its fixed path and flips the
//! whole set in one write lock, or changes nothing. No certificate bytes are
//! ever persisted: the operator files remain authoritative on restart.
//!
//! Scope boundary: certificate/key consistency and current validity are
//! checked here with maintained parsers. Changing any listener transport field
//! (bind, path, enabled) is still a transport change rejected by config reload;
//! rotation only replaces key material at the already selected paths.
//! DNSCrypt server listeners and per-client DoH path identities are out of scope.

use std::fs::OpenOptions;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, RwLock};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use anyhow::{bail, Result};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::ServerConfig;

use crate::config::Config;

/// Byte bound for each PEM file. Mirrors the existing bounded CA material
/// limit; the read itself stops at one byte over so an oversized file is
/// rejected without allocating it.
const MAX_TLS_PEM_BYTES: usize = 16 * 1024;

/// The typed identity slot a listener reads. All roles share one immutable set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ListenerRole {
    Dot,
    Doh,
    Doq,
    H3,
}

/// ONE immutable certificate set. A publish replaces the whole value under a
/// single write lock, so every listener flips to its new key together or none
/// do. An absent slot means that listener is disabled.
#[derive(Clone, Debug, Default)]
pub(crate) struct CertificateSet {
    dot: Option<Arc<CertifiedKey>>,
    doh: Option<Arc<CertifiedKey>>,
    doq: Option<Arc<CertifiedKey>>,
    h3: Option<Arc<CertifiedKey>>,
    h3_hostname: Option<String>,
}

/// Shared thin adapter held by `DnsServer` and referenced by every registered
/// rustls `ServerConfig`. No TLS config is rebuilt on rotation: versions, ALPN
/// and QUIC 0-RTT settings stay exactly as prepared at startup.
#[derive(Clone, Debug)]
pub(crate) struct CertResolverManager {
    shared: Arc<RwLock<CertificateSet>>,
}

impl Default for CertResolverManager {
    fn default() -> Self {
        Self::new(CertificateSet::default())
    }
}

impl CertResolverManager {
    fn new(set: CertificateSet) -> Self {
        Self {
            shared: Arc::new(RwLock::new(set)),
        }
    }

    fn resolver(&self, role: ListenerRole) -> Arc<dyn ResolvesServerCert> {
        Arc::new(RoleResolver {
            shared: Arc::clone(&self.shared),
            role,
        })
    }

    /// ONE infallible swap. Callers prepare the complete candidate first; a
    /// failed candidate never reaches this method, so the live set, durable
    /// bytes and all generations/counters stay untouched on failure.
    pub(crate) fn publish(&self, set: CertificateSet) {
        let mut guard = self
            .shared
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = set;
    }
}

#[derive(Debug)]
struct RoleResolver {
    shared: Arc<RwLock<CertificateSet>>,
    role: ListenerRole,
}

impl ResolvesServerCert for RoleResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let guard = self
            .shared
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match self.role {
            ListenerRole::Dot => guard.dot.clone(),
            ListenerRole::Doh => guard.doh.clone(),
            ListenerRole::Doq => guard.doq.clone(),
            ListenerRole::H3 => {
                let expected = guard.h3_hostname.as_deref()?;
                let actual = client_hello.server_name()?;
                if !expected.eq_ignore_ascii_case(actual) {
                    return None;
                }
                guard.h3.clone()
            }
        }
    }
}

/// The maintained rustls configs for the actually selected config, prepared
/// once and consumed by `serve`. Each config resolves through the shared
/// manager, so later key swaps require no re-registration or re-bind.
#[derive(Default)]
pub(crate) struct PreparedTls {
    pub(crate) manager: CertResolverManager,
    pub(crate) dot: Option<Arc<ServerConfig>>,
    pub(crate) doh: Option<Arc<ServerConfig>>,
    pub(crate) doq: Option<Arc<ServerConfig>>,
    pub(crate) h3: Option<Arc<ServerConfig>>,
}

impl PreparedTls {
    /// Prepare BOTH the identities and the listener configs for the ACTUAL
    /// selected config, exactly once. Callers pass the result through to
    /// `serve` rather than reloading from the paths afterwards: a fresh durable
    /// start can fail on bad certificate before it writes any state, and no
    /// listener can be partly registered if another's material is invalid.
    pub(crate) fn prepare(config: &Config) -> Result<Self> {
        let manager = CertResolverManager::new(load_identities(config)?);
        let dot = match &config.dot_listener {
            Some(spec) if spec.enabled => Some(server_config(
                b"dot",
                false,
                manager.resolver(ListenerRole::Dot),
            )?),
            _ => None,
        };
        let doh = match &config.doh_listener {
            Some(spec) if spec.enabled => Some(server_config(
                b"h2",
                false,
                manager.resolver(ListenerRole::Doh),
            )?),
            _ => None,
        };
        // DoQ is registered on a maintained QUIC endpoint, which requires
        // TLS 1.3 only and the single `doq` ALPN. Early data is explicitly
        // disabled; 0-RTT queries are never accepted.
        let doq = match &config.doq_listener {
            Some(spec) if spec.enabled => Some(server_config(
                b"doq",
                true,
                manager.resolver(ListenerRole::Doq),
            )?),
            _ => None,
        };
        let h3 = match &config.h3_listener {
            Some(spec) if spec.enabled => Some(server_config(
                b"h3",
                true,
                manager.resolver(ListenerRole::H3),
            )?),
            _ => None,
        };
        Ok(Self {
            h3,
            manager,
            dot,
            doh,
            doq,
        })
    }
}

/// Prepare ALL enabled listener identities from the operator files named by
/// one config. This is the single reuse seam for both cold startup and
/// explicit rotation: every candidate is fully validated before the caller may
/// publish any of it, so one bad listener rejects the entire candidate.
pub(crate) fn load_identities(config: &Config) -> Result<CertificateSet> {
    let dot = match &config.dot_listener {
        Some(spec) if spec.enabled => Some(Arc::new(load_certified_key(
            &spec.cert_path,
            &spec.key_path,
            "DoT",
        )?)),
        _ => None,
    };
    let doh = match &config.doh_listener {
        Some(spec) if spec.enabled => Some(Arc::new(load_certified_key(
            &spec.cert_path,
            &spec.key_path,
            "DoH",
        )?)),
        _ => None,
    };
    let doq = match &config.doq_listener {
        Some(spec) if spec.enabled => Some(Arc::new(load_certified_key(
            &spec.cert_path,
            &spec.key_path,
            "DoQ",
        )?)),
        _ => None,
    };
    let h3 = match &config.h3_listener {
        Some(spec) if spec.enabled => Some(Arc::new(load_certified_key(
            &spec.cert_path,
            &spec.key_path,
            "HTTP/3",
        )?)),
        _ => None,
    };
    Ok(CertificateSet {
        dot,
        doh,
        doq,
        h3,
        h3_hostname: config
            .h3_listener
            .as_ref()
            .filter(|spec| spec.enabled)
            .map(|spec| spec.hostname.clone()),
    })
}

/// Read one bounded PEM file with protected custody:
///   * the path is opened with `O_NOFOLLOW`, so swapping it for a symlink
///     between a path check and the open cannot redirect the read;
///   * regular-file, byte-bound and (for a private key) mode-0600 checks are
///     made on the OPENED DESCRIPTOR (`file.metadata()`), never on a path that
///     an attacker can change before the read;
///   * at most `MAX_TLS_PEM_BYTES`, read with a bound before allocation.
fn read_protected_pem(path: &str, label: &str, private: bool) -> Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(Path::new(path))
        .map_err(|error| anyhow::anyhow!("{label} cannot be opened: {error}"))?;
    let meta = file
        .metadata()
        .map_err(|error| anyhow::anyhow!("{label} cannot be inspected: {error}"))?;
    if !meta.is_file() {
        bail!("{label} must be a regular file, not a symlink or directory");
    }
    if meta.len() as usize > MAX_TLS_PEM_BYTES {
        bail!("{label} exceeds {MAX_TLS_PEM_BYTES} bytes");
    }
    #[cfg(unix)]
    if private {
        let mode = meta.permissions().mode() & 0o777;
        if mode != 0o600 {
            bail!("{label} must have mode 0600");
        }
    }
    #[cfg(not(unix))]
    let _ = private;

    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let read = file
        .take(MAX_TLS_PEM_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if read > MAX_TLS_PEM_BYTES {
        bail!("{label} exceeds {MAX_TLS_PEM_BYTES} bytes");
    }
    Ok(bytes)
}

/// The ONE reusable protected-certificate load: custody, bounds, X.509 current
/// validity and the maintained rustls key/certificate consistency check all
/// live here. Startup and rotation call this same function, so neither path
/// copies TLS or crypto policy. `label` is used only in diagnostics.
fn load_certified_key(cert_path: &str, key_path: &str, label: &str) -> Result<CertifiedKey> {
    let cert_pem = read_protected_pem(cert_path, &format!("{label} certificate"), false)?;
    let key_pem = read_protected_pem(key_path, &format!("{label} private key"), true)?;

    let certs = pem::parse_many(cert_pem.as_slice())
        .map_err(|_| anyhow::anyhow!("{label} certificate is not valid PEM"))?;
    if certs.is_empty() {
        bail!("{label} certificate contains no certificate");
    }
    let mut chain = Vec::with_capacity(certs.len());
    for cert in &certs {
        if cert.tag() != "CERTIFICATE" {
            bail!("{label} certificate PEM contains a non-certificate block");
        }
        // Maintained X.509 parser: reject a malformed or currently invalid
        // (not-yet-valid / expired) server certificate without any local
        // certificate arithmetic or a custom time source.
        let (_, parsed) = x509_parser::parse_x509_certificate(cert.contents())
            .map_err(|error| anyhow::anyhow!("{label} certificate is not valid X.509: {error}"))?;
        if !parsed.validity().is_valid() {
            bail!("{label} certificate is not currently valid");
        }
        chain.push(CertificateDer::from(cert.contents().to_vec()));
    }

    let key_blocks = pem::parse_many(key_pem.as_slice())
        .map_err(|_| anyhow::anyhow!("{label} private key is not valid PEM"))?;
    let block = key_blocks
        .iter()
        .find(|candidate| candidate.tag().contains("PRIVATE KEY"))
        .ok_or_else(|| anyhow::anyhow!("{label} private key contains no private key block"))?;
    let key = PrivateKeyDer::try_from(block.contents().to_vec())
        .map_err(|error| anyhow::anyhow!("{label} private key is invalid: {error}"))?;

    // `CertifiedKey::from_der` is the maintained consistency check that
    // `with_single_cert` itself uses: a mismatched pair is rejected here. The
    // resulting identity is installed through `with_cert_resolver`, so the
    // config can keep serving with a later identity without being rebuilt.
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    CertifiedKey::from_der(chain, key, &provider)
        .map_err(|error| anyhow::anyhow!("{label} certificate and key do not match: {error}"))
}

/// Build one maintained rustls `ServerConfig` whose identity comes from the
/// shared manager. Protocol versions, ALPN and 0-RTT are the same verbatim
/// settings used before rotation existed; only the certificate source changed.
fn server_config(
    alpn: &[u8],
    tls13_only: bool,
    resolver: Arc<dyn ResolvesServerCert>,
) -> Result<Arc<ServerConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let versions: &[&rustls::SupportedProtocolVersion] = if tls13_only {
        &[&rustls::version::TLS13]
    } else {
        &[&rustls::version::TLS12, &rustls::version::TLS13]
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    config.alpn_protocols = vec![alpn.to_vec()];
    // Explicitly zero: the maintained QUIC endpoint must never accept early
    // data, so no 0-RTT query can be replayed on this listener.
    config.max_early_data_size = 0;
    Ok(Arc::new(config))
}
