//! Private service-token reader shared by management and reporting. Read the
//! bounded file for each control-plane request so an atomic credential repair
//! takes effect without restarting DNS. Invalid replacements fail closed.
use crate::controller::read_private_file;
use secrecy::SecretString;
use std::{
    fmt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_BEARER_BYTES: usize = 128;

#[derive(Clone)]
pub(crate) struct ServiceCredential {
    path: PathBuf,
    #[cfg(test)]
    fixture: Option<SecretString>,
}
impl fmt::Debug for ServiceCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServiceCredential([REDACTED])")
    }
}
impl ServiceCredential {
    pub fn load(path: &Path) -> Result<Self, ()> {
        let value = Self {
            path: path.to_owned(),
            #[cfg(test)]
            fixture: None,
        };
        let _ = value.header()?;
        Ok(value)
    }
    pub fn header(&self) -> Result<SecretString, ()> {
        #[cfg(test)]
        if let Some(value) = &self.fixture {
            return Ok(value.clone());
        }
        let bytes = read_private_file(&self.path, MAX_BEARER_BYTES + 1).map_err(|_| ())?;
        let value = std::str::from_utf8(&bytes).map_err(|_| ())?.trim();
        let raw = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
            .unwrap_or(value);
        let (id, secret) = raw.split_once('.').ok_or(())?;
        if value.is_empty()
            || value.len() > MAX_BEARER_BYTES
            || id.len() != 36
            || Uuid::parse_str(id).is_err()
            || secret.is_empty()
            || secret.len() > 43
            || !secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(());
        }
        Ok(SecretString::from(format!("Bearer {id}.{secret}")))
    }
    #[cfg(test)]
    pub fn fixture(value: &str) -> Self {
        Self {
            path: PathBuf::new(),
            fixture: Some(SecretString::from(value.to_owned())),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;
    use std::{
        fs,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    #[test]
    fn rotation_is_loaded_without_restart_and_bad_files_never_fall_back() {
        let dir =
            std::env::temp_dir().join(format!("vantyr-service-credential-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let path = dir.join("credential");
        let first = format!("{}.{}", Uuid::new_v4(), "a".repeat(43));
        let second = format!("{}.{}", Uuid::new_v4(), "b".repeat(43));
        let write = |p: &Path, value: &str| {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(p)
                .unwrap();
            file.write_all(value.as_bytes()).unwrap();
            file.sync_all().unwrap();
        };
        write(&path, &first);
        let source = ServiceCredential::load(&path).unwrap();
        assert_eq!(
            source.header().unwrap().expose_secret(),
            format!("Bearer {first}")
        );
        let replacement = dir.join("replacement");
        write(&replacement, &second);
        fs::rename(replacement, &path).unwrap();
        assert_eq!(
            source.header().unwrap().expose_secret(),
            format!("Bearer {second}")
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(source.header().is_err());
        fs::remove_file(&path).unwrap();
        assert!(source.header().is_err());
        assert_eq!(format!("{source:?}"), "ServiceCredential([REDACTED])");
    }
}
