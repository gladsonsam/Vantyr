//! Stable app-owned Web Push identity. No ephemeral fallback or secret logging.
//! A missing key in an existing store is an error, never silent rotation.
use crate::config::VapidConfig;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use p256::elliptic_curve::{sec1::ToSec1Point, Generate};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Debug, Clone)]
pub(crate) struct Options {
    pub directory: PathBuf,
    pub subject: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    purpose: String,
    public_key: String,
    private_key: String,
}
const PURPOSE: &str = "vantyr-web-push-v1";

/// Reuse the maintained P-256 implementation and verify the pair, including
/// explicit operator-supplied keys. Errors never echo input key material.
pub(crate) fn validate(config: &VapidConfig) -> Result<()> {
    let private = URL_SAFE_NO_PAD
        .decode(&config.private_key)
        .map_err(|_| anyhow::anyhow!("Invalid browser notification private key"))?;
    let secret = p256::SecretKey::from_slice(&private)
        .map_err(|_| anyhow::anyhow!("Invalid browser notification private key"))?;
    let public = URL_SAFE_NO_PAD
        .decode(&config.public_key)
        .map_err(|_| anyhow::anyhow!("Invalid browser notification public key"))?;
    ensure!(
        public == secret.public_key().to_sec1_point(false).as_bytes(),
        "Browser notification keys do not match"
    );
    Ok(())
}
impl Options {
    #[cfg(unix)]
    pub fn load_or_create(&self) -> Result<VapidConfig> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        // The enclosing persistent application directory is initialized before
        // this call. A dedicated child keeps the store out of shared DNS data.
        let created = match fs::DirBuilder::new().mode(0o700).create(&self.directory) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error).context("Preparing private notification storage"),
        };
        let directory = fs::symlink_metadata(&self.directory)?;
        // SAFETY: geteuid takes no arguments and has no caller memory contract.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            directory.is_dir()
                && !directory.file_type().is_symlink()
                && directory.uid() == uid
                && directory.permissions().mode() & 0o077 == 0,
            "Notification storage must belong to the server and be private"
        );
        let lock = fs::File::open(&self.directory)?;
        lock.try_lock()
            .context("Notification key initialization is already running")?;
        let path = self.directory.join("vapid.json");
        if created {
            let secret = p256::SecretKey::generate_from_rng(&mut rand::rng());
            let stored = Stored {
                version: 1,
                purpose: PURPOSE.into(),
                public_key: URL_SAFE_NO_PAD
                    .encode(secret.public_key().to_sec1_point(false).as_bytes()),
                private_key: URL_SAFE_NO_PAD.encode(secret.to_bytes()),
            };
            vantyr_network_pki::write_new_atomic(&path, &serde_json::to_vec(&stored)?, 0o600)?;
            lock.sync_all()?;
        }
        let metadata = fs::symlink_metadata(&path)
            .context("Saved notification key is missing; restore its private backup")?;
        ensure!(
            metadata.uid() == uid && metadata.nlink() == 1,
            "Notification key must be owned by the server and not hard-linked"
        );
        let bytes = vantyr_network_pki::read_bounded_private(&path, 2048)?;
        let stored: Stored = serde_json::from_slice(&bytes).map_err(|_| {
            anyhow::anyhow!("Saved notification key is invalid; restore its private backup")
        })?;
        ensure!(
            stored.version == 1 && stored.purpose == PURPOSE,
            "Saved notification key has an unsupported purpose or version"
        );
        let config = VapidConfig {
            public_key: stored.public_key,
            private_key: stored.private_key,
            subject: self.subject.clone(),
        };
        validate(&config)?;
        Ok(config)
    }

    #[cfg(not(unix))]
    pub fn load_or_create(&self) -> Result<VapidConfig> {
        anyhow::bail!("Automatic notification key custody is unavailable on this platform")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    #[test]
    fn private_notification_identity_survives_restart_and_never_regenerates_a_lost_key() {
        let root = std::env::temp_dir().join(format!("vantyr-push-keys-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let options = Options {
            directory: root.join("notifications"),
            subject: "https://parent.example.test".into(),
        };
        let first = options.load_or_create().unwrap();
        let second = options.load_or_create().unwrap();
        assert!(
            first.public_key == second.public_key && first.private_key == second.private_key,
            "Restart must reuse the saved identity"
        );
        assert!(
            !format!("{first:?}").contains(&first.private_key),
            "Debug must redact the signing key"
        );
        let path = options.directory.join("vapid.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"damaged").unwrap();
        assert!(options.load_or_create().is_err());
        assert!(
            fs::read(&path).unwrap() == b"damaged",
            "Corruption must not rotate the key"
        );
        fs::write(&path, original).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(options.load_or_create().is_err());
        assert!(
            !path.exists(),
            "A lost signing key must never be regenerated silently"
        );
    }
}
