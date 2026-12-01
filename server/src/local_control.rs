//! Private appliance transport. It exposes only the existing authenticated
//! worker routes; dashboard sessions and public setup are never served here.
#[cfg(unix)]
mod unix {
    use crate::state::AppState;
    use anyhow::{ensure, Context};
    use axum::{extract::ConnectInfo, Extension};
    use std::{
        fs,
        net::SocketAddr,
        os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        path::{Path, PathBuf},
        sync::Arc,
    };

    pub struct Control {
        task: tokio::task::JoinHandle<()>,
        path: PathBuf,
        inode: u64,
        device: u64,
        _lock: fs::File,
    }

    impl Drop for Control {
        fn drop(&mut self) {
            self.task.abort();
            // Never remove a replacement endpoint, even on failed shutdown.
            if fs::symlink_metadata(&self.path).is_ok_and(|m| {
                m.file_type().is_socket() && m.ino() == self.inode && m.dev() == self.device
            }) {
                let _ = fs::remove_file(&self.path);
            }
        }
    }

    pub async fn start(directory: &Path, state: Arc<AppState>) -> anyhow::Result<Control> {
        ensure!(
            directory.is_absolute()
                && !directory
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "Private control directory must be absolute"
        );
        match fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let metadata = fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && metadata.permissions().mode() & 0o077 == 0,
            "Private control directory must have owner-only access"
        );
        let lock = fs::File::open(directory)?;
        lock.try_lock()
            .context("Private control directory is already in use")?;
        let path = directory.join("control.sock");
        match fs::symlink_metadata(&path) {
            Ok(m) => {
                ensure!(
                    m.file_type().is_socket()
                        && m.uid() == metadata.uid()
                        && m.permissions().mode() & 0o077 == 0,
                    "Refusing unowned or public control endpoint"
                );
                match tokio::net::UnixStream::connect(&path).await {
                    Ok(_) => anyhow::bail!("Private control endpoint is already listening"),
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(&path)?
                    }
                    Err(e) => {
                        return Err(e).context("Cannot establish whether control endpoint is stale")
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // Publish after chmod, so clients never observe a permissive socket.
        // Keep the staging basename no longer than control.sock. Otherwise a
        // valid final Unix socket path can exceed SUN_LEN only during publish.
        use base64::Engine as _;
        let nonce = uuid::Uuid::new_v4();
        let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&nonce.as_bytes()[..8]);
        let temporary = directory.join(format!(".{nonce}"));
        let listener = tokio::net::UnixListener::bind(&temporary)?;
        let publish = (|| -> anyhow::Result<()> {
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
            fs::rename(&temporary, &path)?;
            Ok(())
        })();
        if let Err(error) = publish {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        let endpoint = fs::symlink_metadata(&path)?;
        // This address identifies the local transport for the existing rate
        // limiter only. It is never used as a DNS client or person observation.
        let app = crate::network::worker_routes()
            .layer(Extension(ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                0,
            )))))
            .with_state(state);
        let task = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app.into_make_service()).await {
                tracing::error!(%error, "Private control listener stopped");
            }
        });
        Ok(Control {
            task,
            path,
            inode: endpoint.ino(),
            device: endpoint.dev(),
            _lock: lock,
        })
    }
}

#[cfg(unix)]
pub use unix::start;
#[cfg(all(unix, test))]
pub use unix::Control;
