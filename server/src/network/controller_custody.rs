//! Controller-purpose credential encryption and protected durable key custody.
//!
//! This is a narrow adapter over ring AEAD. It shares no Recall keys, format,
//! marker or business lifecycle. Key paths never belong in parent-facing DTOs.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use uuid::Uuid;

const KEY_MAGIC: &[u8; 8] = b"VNYRCK01";
const ENVELOPE_MAGIC: &[u8; 8] = b"VNYRCE01";
const PURPOSE: &[u8] = b"vantyr/network-controller-credential/v1\0";
const KEY_BYTES: usize = 32;
const KEY_FILE_BYTES: usize = 8 + 16 + KEY_BYTES;
const HEADER_BYTES: usize = 8 + 16 + 12;
const TAG_BYTES: usize = 16;
pub const MAX_SECRET_BYTES: usize = 4096;
pub const MAX_ENVELOPE_BYTES: usize = HEADER_BYTES + MAX_SECRET_BYTES + TAG_BYTES;
const KEY_FILE: &str = "controller-credential.key";
const INITIALIZED: &str = "controller-custody.initialized";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustodyError {
    Unavailable,
    MissingKey,
    CorruptKey,
    WrongKey,
    InvalidScope,
    Bounds,
    Io,
    Authentication,
}

impl CustodyError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "controller_custody_unavailable",
            Self::MissingKey => "controller_custody_key_missing",
            Self::CorruptKey => "controller_custody_key_invalid",
            Self::WrongKey => "controller_custody_wrong_key",
            Self::InvalidScope => "controller_custody_invalid_scope",
            Self::Bounds => "controller_custody_bound_exceeded",
            Self::Io => "controller_custody_io_unavailable",
            Self::Authentication => "controller_custody_authentication_failed",
        }
    }
}

impl std::fmt::Display for CustodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for CustodyError {}

/// Startup failure disables controller mutations only. Diagnostics are fixed
/// codes; no key path or underlying I/O error is returned to handlers/logs.
pub fn initialize(
    managed_dir: Option<&Path>,
    operator_file: Option<&Path>,
    required_keys: &[Uuid],
) -> (
    Option<std::sync::Arc<ControllerCredentialStore>>,
    Option<&'static str>,
) {
    let loaded = match (managed_dir, operator_file) {
        (None, None) => return (None, Some(CustodyError::Unavailable.code())),
        (Some(dir), None) => ControllerCredentialStore::open_managed(dir, required_keys),
        (None, Some(file)) => ControllerCredentialStore::open_operator_file(file, required_keys),
        (Some(_), Some(_)) => Err(CustodyError::Unavailable),
    };
    match loaded {
        Ok(store) => (Some(std::sync::Arc::new(store)), None),
        Err(error) => (None, Some(error.code())),
    }
}

/// Values come from authorized stored connection rows, never caller-supplied
/// ciphertext metadata. Credential replacement increments the version.
#[derive(Clone, Copy)]
pub struct CredentialScope {
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub credential_version: u64,
}

/// Wi-Fi keys share maintained key custody, but cannot be substituted for a
/// router credential or another creation plan's key.
#[derive(Clone, Copy)]
pub struct WifiKeyScope {
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub plan_id: Uuid,
}
/// Recovery material for one reviewed personal Wi-Fi switch. A separate AAD
/// prevents substitution with controller credentials or created-network keys.
#[derive(Clone, Copy)]
pub struct EnterpriseScope {
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub plan_id: Uuid,
}
impl EnterpriseScope {
    fn aad(self, key: Uuid) -> Result<Vec<u8>, CustodyError> {
        if self.household_id.is_nil() || self.connection_id.is_nil() || self.plan_id.is_nil() {
            return Err(CustodyError::InvalidScope);
        }
        let mut aad = b"vantyr/network-personal-wifi-recovery/v1\0".to_vec();
        for id in [self.household_id, self.connection_id, self.plan_id, key] {
            aad.extend_from_slice(id.as_bytes());
        }
        Ok(aad)
    }
}
pub const MAX_ENTERPRISE_SECRET_BYTES: usize = 256 * 1024;
pub const MAX_ENTERPRISE_ENVELOPE_BYTES: usize =
    HEADER_BYTES + MAX_ENTERPRISE_SECRET_BYTES + TAG_BYTES;
impl WifiKeyScope {
    fn aad(self, key_id: Uuid) -> Result<Vec<u8>, CustodyError> {
        if self.household_id.is_nil() || self.connection_id.is_nil() || self.plan_id.is_nil() {
            return Err(CustodyError::InvalidScope);
        }
        let mut aad = b"vantyr/network-created-wifi-key/v1\0".to_vec();
        for id in [self.household_id, self.connection_id, self.plan_id, key_id] {
            aad.extend_from_slice(id.as_bytes());
        }
        Ok(aad)
    }
}

impl CredentialScope {
    fn aad(self, key_id: Uuid) -> Result<Vec<u8>, CustodyError> {
        if self.household_id.is_nil()
            || self.connection_id.is_nil()
            || self.credential_version == 0
            || self.credential_version > i64::MAX as u64
        {
            return Err(CustodyError::InvalidScope);
        }
        let mut aad = Vec::with_capacity(PURPOSE.len() + 16 * 3 + 8);
        aad.extend_from_slice(PURPOSE);
        aad.extend_from_slice(self.household_id.as_bytes());
        aad.extend_from_slice(self.connection_id.as_bytes());
        aad.extend_from_slice(&self.credential_version.to_be_bytes());
        aad.extend_from_slice(key_id.as_bytes());
        Ok(aad)
    }
}

/// No Debug/Serialize implementation: accidental logging is a compile error.
pub struct ControllerSecret(Vec<u8>);
impl ControllerSecret {
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}
impl Drop for ControllerSecret {
    fn drop(&mut self) {
        // Best effort clearing; no claim of compiler-guaranteed zeroization.
        self.0.fill(0);
    }
}

/// No Debug/Serialize/Clone implementation for runtime key material. Settings
/// may share the loaded store through Arc without duplicating source key bytes.
pub struct ControllerCredentialStore {
    key_id: Uuid,
    key: LessSafeKey,
}

impl ControllerCredentialStore {
    pub fn key_id(&self) -> Uuid {
        self.key_id
    }

    /// Initialize ONLY a fresh empty managed state directory with no encrypted
    /// records. A missing key after initialization or with existing records is
    /// recovery-required; it is never silently regenerated.
    pub fn open_managed(dir: &Path, required_keys: &[Uuid]) -> Result<Self, CustodyError> {
        protected_directory(dir)?;
        let key_path = dir.join(KEY_FILE);
        if !key_path.exists() {
            if !required_keys.is_empty() || dir.join(INITIALIZED).exists() {
                return Err(CustodyError::MissingKey);
            }
            if fs::read_dir(dir)
                .map_err(|_| CustodyError::Io)?
                .next()
                .is_some()
            {
                return Err(CustodyError::CorruptKey);
            }
            let mut bytes = Vec::with_capacity(KEY_FILE_BYTES);
            bytes.extend_from_slice(KEY_MAGIC);
            bytes.extend_from_slice(Uuid::new_v4().as_bytes());
            let mut raw = [0u8; KEY_BYTES];
            SystemRandom::new()
                .fill(&mut raw)
                .map_err(|_| CustodyError::Unavailable)?;
            bytes.extend_from_slice(&raw);
            raw.fill(0);
            let result = publish_no_clobber(dir, KEY_FILE, &bytes);
            bytes.fill(0);
            result?;
        }
        let store = Self::load_key_file(&key_path)?;
        store.check_required_keys(required_keys)?;
        let marker = dir.join(INITIALIZED);
        if !marker.exists() {
            publish_no_clobber(dir, INITIALIZED, store.key_id.as_bytes())?;
        }
        if read_private_file(&marker, 16)?.as_slice() != store.key_id.as_bytes() {
            return Err(CustodyError::CorruptKey);
        }
        Ok(store)
    }

    /// Operator-mounted key input is read-only: no creation/chmod/repair.
    pub fn open_operator_file(path: &Path, required_keys: &[Uuid]) -> Result<Self, CustodyError> {
        let store = Self::load_key_file(path)?;
        store.check_required_keys(required_keys)?;
        Ok(store)
    }

    fn check_required_keys(&self, required_keys: &[Uuid]) -> Result<(), CustodyError> {
        if required_keys.iter().any(|id| *id != self.key_id) {
            return Err(CustodyError::WrongKey);
        }
        Ok(())
    }

    fn load_key_file(path: &Path) -> Result<Self, CustodyError> {
        let mut bytes = read_private_file(path, KEY_FILE_BYTES)?;
        let result = Self::parse_key(&bytes);
        bytes.fill(0);
        result
    }

    fn parse_key(bytes: &[u8]) -> Result<Self, CustodyError> {
        if bytes.len() != KEY_FILE_BYTES || &bytes[..8] != KEY_MAGIC {
            return Err(CustodyError::CorruptKey);
        }
        let key_id = Uuid::from_slice(&bytes[8..24]).map_err(|_| CustodyError::CorruptKey)?;
        if key_id.is_nil() {
            return Err(CustodyError::CorruptKey);
        }
        let key =
            UnboundKey::new(&AES_256_GCM, &bytes[24..]).map_err(|_| CustodyError::CorruptKey)?;
        Ok(Self {
            key_id,
            key: LessSafeKey::new(key),
        })
    }

    pub fn seal(&self, scope: CredentialScope, secret: &[u8]) -> Result<Vec<u8>, CustodyError> {
        self.seal_with_aad(scope.aad(self.key_id)?, secret)
    }
    pub fn seal_wifi_key(
        &self,
        scope: WifiKeyScope,
        secret: &[u8],
    ) -> Result<Vec<u8>, CustodyError> {
        self.seal_with_aad(scope.aad(self.key_id)?, secret)
    }
    pub fn unseal_wifi_key(
        &self,
        scope: WifiKeyScope,
        envelope: &[u8],
    ) -> Result<ControllerSecret, CustodyError> {
        self.unseal_with_aad(scope.aad(self.key_id)?, envelope)
    }
    pub fn seal_enterprise(
        &self,
        scope: EnterpriseScope,
        secret: &[u8],
    ) -> Result<Vec<u8>, CustodyError> {
        self.seal_bounded(scope.aad(self.key_id)?, secret, MAX_ENTERPRISE_SECRET_BYTES)
    }
    pub fn unseal_enterprise(
        &self,
        scope: EnterpriseScope,
        envelope: &[u8],
    ) -> Result<ControllerSecret, CustodyError> {
        self.unseal_bounded(
            scope.aad(self.key_id)?,
            envelope,
            MAX_ENTERPRISE_ENVELOPE_BYTES,
        )
    }
    fn seal_with_aad(&self, aad: Vec<u8>, secret: &[u8]) -> Result<Vec<u8>, CustodyError> {
        self.seal_bounded(aad, secret, MAX_SECRET_BYTES)
    }
    fn seal_bounded(
        &self,
        aad: Vec<u8>,
        secret: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, CustodyError> {
        if secret.is_empty() || secret.len() > limit {
            return Err(CustodyError::Bounds);
        }
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| CustodyError::Unavailable)?;
        let mut ciphertext = secret.to_vec();
        if self
            .key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut ciphertext,
            )
            .is_err()
        {
            ciphertext.fill(0);
            return Err(CustodyError::Authentication);
        }
        let mut envelope = Vec::with_capacity(HEADER_BYTES + ciphertext.len());
        envelope.extend_from_slice(ENVELOPE_MAGIC);
        envelope.extend_from_slice(self.key_id.as_bytes());
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&ciphertext);
        Ok(envelope)
    }

    pub fn unseal(
        &self,
        scope: CredentialScope,
        envelope: &[u8],
    ) -> Result<ControllerSecret, CustodyError> {
        self.unseal_with_aad(scope.aad(self.key_id)?, envelope)
    }
    fn unseal_with_aad(
        &self,
        aad: Vec<u8>,
        envelope: &[u8],
    ) -> Result<ControllerSecret, CustodyError> {
        self.unseal_bounded(aad, envelope, MAX_ENVELOPE_BYTES)
    }
    fn unseal_bounded(
        &self,
        aad: Vec<u8>,
        envelope: &[u8],
        limit: usize,
    ) -> Result<ControllerSecret, CustodyError> {
        if !(HEADER_BYTES + TAG_BYTES + 1..=limit).contains(&envelope.len()) {
            return Err(CustodyError::Bounds);
        }
        if &envelope[..8] != ENVELOPE_MAGIC {
            return Err(CustodyError::Authentication);
        }
        let key_id =
            Uuid::from_slice(&envelope[8..24]).map_err(|_| CustodyError::Authentication)?;
        if key_id != self.key_id {
            return Err(CustodyError::WrongKey);
        }
        let nonce: [u8; 12] = envelope[24..HEADER_BYTES]
            .try_into()
            .map_err(|_| CustodyError::Authentication)?;
        let mut bytes = envelope[HEADER_BYTES..].to_vec();
        let length = match self.key.open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut bytes,
        ) {
            Ok(plaintext) => plaintext.len(),
            Err(_) => {
                bytes.fill(0);
                return Err(CustodyError::Authentication);
            }
        };
        bytes.truncate(length);
        Ok(ControllerSecret(bytes))
    }
}

fn read_private_file(path: &Path, limit: usize) -> Result<Vec<u8>, CustodyError> {
    let before = fs::symlink_metadata(path).map_err(|_| CustodyError::MissingKey)?;
    check_private_file(&before)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path).map_err(|_| CustodyError::Io)?;
    let opened = file.metadata().map_err(|_| CustodyError::Io)?;
    check_private_file(&opened)?;
    same_file(&before, &opened)?;
    let mut bytes = Vec::with_capacity(limit + 1);
    Read::by_ref(&mut file)
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| CustodyError::Io)?;
    if bytes.len() > limit {
        bytes.fill(0);
        return Err(CustodyError::Bounds);
    }
    Ok(bytes)
}

#[cfg(unix)]
fn protected_directory(path: &Path) -> Result<(), CustodyError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    if !path.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(path).map_err(|_| CustodyError::Io)?;
    }
    let meta = fs::symlink_metadata(path).map_err(|_| CustodyError::Io)?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || meta.permissions().mode() & 0o077 != 0
        || !owned_by_service(meta.uid())
    {
        return Err(CustodyError::Unavailable);
    }
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
        .map_err(|_| CustodyError::Unavailable)?;
    let current = opened.metadata().map_err(|_| CustodyError::Unavailable)?;
    same_file(&meta, &current)?;
    if current.permissions().mode() & 0o077 != 0 || !owned_by_service(current.uid()) {
        return Err(CustodyError::Unavailable);
    }
    Ok(())
}
#[cfg(not(unix))]
fn protected_directory(_: &Path) -> Result<(), CustodyError> {
    Err(CustodyError::Unavailable)
}

fn check_private_file(meta: &fs::Metadata) -> Result<(), CustodyError> {
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(CustodyError::CorruptKey);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.permissions().mode() & 0o077 != 0 || !owned_by_service(meta.uid()) {
            return Err(CustodyError::Unavailable);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err(CustodyError::Unavailable)
    }
}

#[cfg(unix)]
fn owned_by_service(owner: u32) -> bool {
    // SAFETY: geteuid takes no pointers and has no preconditions.
    owner == unsafe { libc::geteuid() }
}

fn same_file(before: &fs::Metadata, opened: &fs::Metadata) -> Result<(), CustodyError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != opened.dev()
            || before.ino() != opened.ino()
            || before.uid() != opened.uid()
        {
            return Err(CustodyError::Unavailable);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (before, opened);
        Err(CustodyError::Unavailable)
    }
}

#[cfg(unix)]
fn publish_no_clobber(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), CustodyError> {
    use std::os::unix::fs::OpenOptionsExt;
    let temporary = dir.join(format!(".controller-key-new-{}", Uuid::new_v4()));
    let target = dir.join(name);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| CustodyError::Io)?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| CustodyError::Io)?;
        match fs::hard_link(&temporary, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(CustodyError::Io),
        }
        File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(|_| CustodyError::Io)?;
        Ok(())
    })();
    // Only this invocation's unpredictable temporary file is removed.
    let cleanup = fs::remove_file(&temporary);
    if result.is_ok() && cleanup.is_err() {
        return Err(CustodyError::Io);
    }
    result
}
#[cfg(not(unix))]
fn publish_no_clobber(_: &Path, _: &str, _: &[u8]) -> Result<(), CustodyError> {
    Err(CustodyError::Unavailable)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct PrivateTestDirectory(std::path::PathBuf);
    impl PrivateTestDirectory {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("vantyr-controller-custody-{}", Uuid::new_v4())))
        }
    }
    impl Drop for PrivateTestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn scope() -> CredentialScope {
        CredentialScope {
            household_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            credential_version: 1,
        }
    }

    #[test]
    fn personal_wifi_recovery_is_large_bounded_and_has_distinct_scope() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let cred = scope();
        let target = EnterpriseScope {
            household_id: cred.household_id,
            connection_id: cred.connection_id,
            plan_id: Uuid::new_v4(),
        };
        let raw = vec![b'x'; 65536];
        let cipher = store.seal_enterprise(target, &raw).unwrap();
        assert_eq!(
            store.unseal_enterprise(target, &cipher).unwrap().expose(),
            raw
        );
        assert!(store.unseal(cred, &cipher).is_err());
        assert!(store
            .unseal_enterprise(
                EnterpriseScope {
                    plan_id: Uuid::new_v4(),
                    ..target
                },
                &cipher
            )
            .is_err());
        assert!(store
            .unseal_enterprise(
                EnterpriseScope {
                    household_id: Uuid::new_v4(),
                    ..target
                },
                &cipher
            )
            .is_err());
        assert!(
            store.seal(cred, &raw).is_err(),
            "Router credential bounds stay unchanged"
        );
        assert!(store
            .seal_enterprise(target, &vec![0; MAX_ENTERPRISE_SECRET_BYTES + 1])
            .is_err());
    }

    #[test]
    fn generated_wifi_keys_are_bound_to_plan_and_distinct_from_router_credentials() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let credential = scope();
        let wifi = WifiKeyScope {
            household_id: credential.household_id,
            connection_id: credential.connection_id,
            plan_id: Uuid::new_v4(),
        };
        let ciphertext = store
            .seal_wifi_key(wifi, b"random-generated-wifi-key")
            .unwrap();
        assert_eq!(
            store.unseal_wifi_key(wifi, &ciphertext).unwrap().expose(),
            b"random-generated-wifi-key"
        );
        assert!(store.unseal(credential, &ciphertext).is_err());
        assert!(store
            .unseal_wifi_key(
                WifiKeyScope {
                    plan_id: Uuid::new_v4(),
                    ..wifi
                },
                &ciphertext
            )
            .is_err());
        assert!(store
            .unseal_wifi_key(
                WifiKeyScope {
                    household_id: Uuid::new_v4(),
                    ..wifi
                },
                &ciphertext
            )
            .is_err());
        let router = store.seal(credential, b"router-password").unwrap();
        assert!(store.unseal_wifi_key(wifi, &router).is_err());
    }

    #[test]
    fn restart_and_scope_binding_preserve_ciphertext_authentication() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let scope = scope();
        let secret = b"controller-api-material-kept-out-of-plaintext-storage-and-errors";
        let encrypted = store.seal(scope, secret).unwrap();
        let second = store.seal(scope, secret).unwrap();
        assert!(
            encrypted != second,
            "fresh nonces must produce different envelopes"
        );
        assert!(!encrypted
            .windows(secret.len())
            .any(|window| window == secret));
        let key_id = store.key_id();
        drop(store);
        let recovered = ControllerCredentialStore::open_managed(&directory.0, &[key_id]).unwrap();
        assert!(recovered.unseal(scope, &encrypted).unwrap().expose() == secret);
        for wrong in [
            CredentialScope {
                household_id: Uuid::new_v4(),
                ..scope
            },
            CredentialScope {
                connection_id: Uuid::new_v4(),
                ..scope
            },
            CredentialScope {
                credential_version: 2,
                ..scope
            },
        ] {
            assert!(recovered.unseal(wrong, &encrypted).is_err());
        }
        for index in [0, 8, 24, encrypted.len() - 1] {
            let mut tampered = encrypted.clone();
            tampered[index] ^= 1;
            assert!(recovered.unseal(scope, &tampered).is_err());
        }
        assert!(recovered.unseal(scope, &encrypted[..HEADER_BYTES]).is_err());
        assert!(recovered
            .seal(scope, &vec![1; MAX_SECRET_BYTES + 1])
            .is_err());
    }

    #[test]
    fn initialized_or_encrypted_state_never_regenerates_a_missing_key() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let key_id = store.key_id();
        let original = fs::read(directory.0.join(KEY_FILE)).unwrap();
        publish_no_clobber(&directory.0, KEY_FILE, b"never replace existing key").unwrap();
        assert!(fs::read(directory.0.join(KEY_FILE)).unwrap() == original);
        fs::remove_file(directory.0.join(KEY_FILE)).unwrap();
        assert!(matches!(
            ControllerCredentialStore::open_managed(&directory.0, &[key_id]),
            Err(CustodyError::MissingKey)
        ));
        assert!(matches!(
            ControllerCredentialStore::open_managed(&directory.0, &[]),
            Err(CustodyError::MissingKey)
        ));
        assert!(!directory.0.join(KEY_FILE).exists());
        let fresh = PrivateTestDirectory::new();
        assert!(matches!(
            ControllerCredentialStore::open_managed(&fresh.0, &[key_id]),
            Err(CustodyError::MissingKey)
        ));
        assert!(!fresh.0.join(KEY_FILE).exists());
    }

    #[test]
    fn private_permissions_operator_read_only_and_corruption_fail_closed() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let path = directory.0.join(KEY_FILE);
        assert_eq!(
            fs::metadata(&directory.0).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let before = fs::read(&path).unwrap();
        let loaded =
            ControllerCredentialStore::open_operator_file(&path, &[store.key_id()]).unwrap();
        assert_eq!(loaded.key_id(), store.key_id());
        assert!(fs::read(&path).unwrap() == before);
        assert!(matches!(
            ControllerCredentialStore::open_operator_file(&path, &[Uuid::new_v4()]),
            Err(CustodyError::WrongKey)
        ));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            ControllerCredentialStore::open_operator_file(&path, &[]),
            Err(CustodyError::Unavailable)
        ));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = directory.0.join("operator-link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(ControllerCredentialStore::open_operator_file(&link, &[]).is_err());
        fs::write(&path, b"corrupt private key file").unwrap();
        assert!(matches!(
            ControllerCredentialStore::open_operator_file(&path, &[]),
            Err(CustodyError::CorruptKey)
        ));
    }

    #[test]
    fn published_key_without_marker_is_loaded_without_replacement() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let original = fs::read(directory.0.join(KEY_FILE)).unwrap();
        fs::remove_file(directory.0.join(INITIALIZED)).unwrap();
        let recovered =
            ControllerCredentialStore::open_managed(&directory.0, &[store.key_id()]).unwrap();
        assert_eq!(recovered.key_id(), store.key_id());
        assert_eq!(fs::read(directory.0.join(KEY_FILE)).unwrap(), original);
        assert_eq!(
            fs::read(directory.0.join(INITIALIZED)).unwrap(),
            store.key_id().as_bytes()
        );
    }

    #[test]
    fn directory_marker_and_service_ownership_are_required() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            ControllerCredentialStore::open_managed(&directory.0, &[]),
            Err(CustodyError::Unavailable)
        ));
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            directory.0.join(INITIALIZED),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(matches!(
            ControllerCredentialStore::open_managed(&directory.0, &[store.key_id()]),
            Err(CustodyError::Unavailable)
        ));
        // The ownership predicate is the same one used for opened files, marker and directory.
        let owner = fs::metadata(&directory.0).unwrap();
        use std::os::unix::fs::MetadataExt;
        assert!(owned_by_service(owner.uid()));
        assert!(!owned_by_service(owner.uid().wrapping_add(1)));
    }

    #[test]
    fn startup_bad_configured_key_and_encrypted_rows_are_safely_unavailable() {
        let directory = PrivateTestDirectory::new();
        let store = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        let required = [store.key_id()];
        fs::write(directory.0.join(KEY_FILE), b"broken persisted key").unwrap();
        let (loaded, code) = initialize(Some(&directory.0), None, &required);
        assert!(loaded.is_none());
        assert_eq!(code, Some("controller_custody_key_invalid"));
        assert_eq!(
            fs::read(directory.0.join(KEY_FILE)).unwrap(),
            b"broken persisted key"
        );
        let (loaded, code) = initialize(None, None, &required);
        assert!(loaded.is_none());
        assert_eq!(code, Some("controller_custody_unavailable"));
        let (loaded, _) = initialize(None, None, &[]);
        assert!(
            loaded.is_none(),
            "ordinary unconfigured startup has no custody"
        );
    }

    #[test]
    fn concurrent_initialization_does_not_publish_two_active_keys() {
        let directory = PrivateTestDirectory::new();
        protected_directory(&directory.0).unwrap();
        let path_a = directory.0.clone();
        let path_b = directory.0.clone();
        let a = std::thread::spawn(move || {
            ControllerCredentialStore::open_managed(&path_a, &[]).map(|store| store.key_id())
        });
        let b = std::thread::spawn(move || {
            ControllerCredentialStore::open_managed(&path_b, &[]).map(|store| store.key_id())
        });
        let results = [a.join().unwrap(), b.join().unwrap()];
        let ids: Vec<_> = results.into_iter().filter_map(Result::ok).collect();
        assert!(!ids.is_empty());
        let loaded = ControllerCredentialStore::open_managed(&directory.0, &[]).unwrap();
        assert!(ids.iter().all(|id| *id == loaded.key_id()));
    }
}
