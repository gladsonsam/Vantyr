//! App-owned certificate custody. Creating material does not install trust.
//! Keep this directory in the server's private volume, never the DNS volume.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use secrecy::{ExposeSecret, SecretString};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use uuid::Uuid;
use vantyr_network_pki::{CaMetadata, CaSigner, IssuedLeaf, LeafRequest};

/// Held by the single home service owner. No secret-bearing Debug or Serialize.
pub(super) struct HomeCertificates {
    directory: PathBuf,
    signer: std::sync::Arc<CaSigner>,
    home: Uuid,
    _lock: fs::File,
}

impl HomeCertificates {
    #[cfg(unix)]
    pub fn open(directory: &Path, home: Uuid) -> Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        ensure!(
            directory.is_absolute()
                && !directory
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir)),
            "Invalid certificate directory"
        );
        let created = match fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error.into()),
        };
        let metadata = fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && metadata.permissions().mode() & 0o077 == 0
                && metadata.uid() == server_uid()?,
            "Certificate directory must belong to the server and be private"
        );
        let lock = fs::File::open(directory)?;
        lock.try_lock()
            .context("Certificate storage is already in use")?;
        let paths = vantyr_network_pki::paths_for(directory, "home-inspection")?;
        let secret_path = directory.join("unlock.secret");
        let owner_path = directory.join("home.id");
        if created {
            // A partial first initialization is deliberately not silently
            // regenerated: the already-issued public root might be in use.
            write_new_private(&owner_path, home.to_string().as_bytes())?;
            let secret = super::gateway_auth::new_secret();
            write_new_private(&secret_path, secret.as_bytes())?;
            vantyr_network_pki::init_ca(
                directory,
                "home-inspection",
                &SecretString::from(secret),
                &Default::default(),
                OffsetDateTime::now_utc(),
            )?;
            fs::File::open(directory)?.sync_all()?;
        }
        let owner = vantyr_network_pki::read_bounded_private(&owner_path, 36)?;
        ensure!(
            owner == home.to_string().as_bytes(),
            "Certificate storage belongs to another Home"
        );
        let secret = vantyr_network_pki::read_secret_file(&secret_path)?;
        // Recover only missing public representations of this exact existing
        // vault; mismatches, a lost secret or a lost vault always stop here.
        vantyr_network_pki::export_public(directory, "home-inspection", &secret)?;
        let signer = vantyr_network_pki::unlock(&paths.vault, &secret)?;
        Ok(Self {
            directory: directory.to_owned(),
            signer: std::sync::Arc::new(signer),
            home,
            _lock: lock,
        })
    }

    pub fn public_metadata(&self) -> CaMetadata {
        self.signer.metadata()
    }

    /// Only the app owner holding this private directory's exclusive lock
    /// receives the location for its scoped activity credential.
    pub(super) fn activity_storage(&self) -> (&Path, Uuid) {
        (&self.directory, self.home)
    }

    pub fn signer(&self) -> std::sync::Arc<CaSigner> {
        self.signer.clone()
    }

    pub fn public_der(&self) -> Vec<u8> {
        self.signer.public_cert_der().to_vec()
    }

    /// The owner must stop the previous generation before publishing and
    /// starting a replacement. Existing connections keep only in-memory TLS
    /// material; startup validates the newly written matching pair again.
    pub fn listener_config(
        &mut self,
        server_name: &str,
        now: OffsetDateTime,
    ) -> Result<vantyr_network_proxy::ingress_tls::ListenerTlsConfig> {
        let leaf = self.transport_leaf(server_name, now)?;
        let certificate = self.directory.join("listener.cert.pem");
        let key = self.directory.join("listener.key.pem");
        replace_private(&key, leaf.private_key_pem.expose_secret().as_bytes())?;
        replace_private(
            &certificate,
            format!("{}{}", leaf.cert_pem, self.signer.public_cert_pem()).as_bytes(),
        )?;
        let config = vantyr_network_proxy::ingress_tls::ListenerTlsConfig {
            certificate_file: certificate.to_string_lossy().into_owned(),
            private_key_file: key.to_string_lossy().into_owned(),
            handshake_timeout_secs: 10,
        };
        config.check_materials()?;
        Ok(config)
    }

    /// Renew the transport leaf under the same root, never device trust.
    /// The caller publishes its matching key/certificate as one generation.
    pub fn transport_leaf(&self, server_name: &str, now: OffsetDateTime) -> Result<IssuedLeaf> {
        let expiry = OffsetDateTime::parse(&self.signer.metadata().not_after, &Rfc3339)?;
        let remaining = (expiry - now).whole_seconds();
        ensure!(
            remaining > 600,
            "Web-protection certificate needs renewal approval"
        );
        let (dns_names, ip_addresses) = match server_name.parse() {
            Ok(ip) => (Vec::new(), vec![ip]),
            Err(_) => (vec![server_name.to_owned()], Vec::new()),
        };
        Ok(self.signer.issue_server_leaf(LeafRequest {
            dns_names,
            ip_addresses,
            now,
            validity_secs: remaining.min(86400) as u64,
        })?)
    }

    pub fn inspection_config(
        &self,
        device_ids: Vec<String>,
    ) -> vantyr_network_proxy::InspectionConfig {
        vantyr_network_proxy::InspectionConfig {
            enabled: true,
            ca_dir: self.directory.to_string_lossy().into_owned(),
            ca_name: "home-inspection".to_owned(),
            secret_file_path: self
                .directory
                .join("unlock.secret")
                .to_string_lossy()
                .into_owned(),
            enabled_device_ids: device_ids,
            ..Default::default()
        }
    }
}

#[cfg(unix)]
pub(super) fn write_new_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn replace_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = (|| {
        write_new_private(&temporary, bytes)?;
        // Same-directory rename replaces an entry, never follows a symlink.
        fs::rename(&temporary, path)?;
        fs::File::open(path.parent().context("Missing certificate directory")?)?.sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(unix)]
fn server_uid() -> Result<u32> {
    // Metadata from the process-owned procfs entry avoids introducing unsafe
    // code just to enforce the same-owner private-directory invariant.
    use std::os::unix::fs::MetadataExt;
    Ok(fs::metadata("/proc/self")?.uid())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn home_certificate_custody_survives_restart_and_rejects_loss_or_rebinding() {
        let base = std::env::temp_dir().join(format!("vantyr-home-ca-{}", Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(base.clone());
        let directory = base.join("certificates");
        let home = Uuid::new_v4();
        let mut ca = HomeCertificates::open(&directory, home).unwrap();
        let fingerprint = ca.public_metadata().cert_fingerprint_sha256;
        assert!(HomeCertificates::open(&directory, home).is_err());
        assert!(ca
            .transport_leaf("proxy.home.test", OffsetDateTime::now_utc())
            .is_ok());
        ca.listener_config("proxy.home.test", OffsetDateTime::now_utc())
            .unwrap();
        ca.listener_config("proxy.home.test", OffsetDateTime::now_utc())
            .unwrap();
        assert!(ca
            .listener_config("*.home.test", OffsetDateTime::now_utc())
            .is_err());
        drop(ca);
        let ca = HomeCertificates::open(&directory, home).unwrap();
        assert_eq!(ca.public_metadata().cert_fingerprint_sha256, fingerprint);
        drop(ca);
        assert!(HomeCertificates::open(&directory, Uuid::new_v4()).is_err());
        fs::remove_file(directory.join("unlock.secret")).unwrap();
        assert!(HomeCertificates::open(&directory, home).is_err());
        let metadata =
            vantyr_network_pki::inspect_metadata(&directory.join("home-inspection.public.json"))
                .unwrap();
        assert_eq!(metadata.cert_fingerprint_sha256, fingerprint);
    }
}
