//! The appliance's private local channel. Network control planes still require
//! verified HTTPS. Plain HTTP is accepted only through a private Unix socket;
//! reqwest performs no TCP connection or DNS lookup for that client.
use std::path::Path;

use reqwest::{ClientBuilder, Url};

pub(crate) fn origin_allowed(origin: &Url, socket: Option<&Path>) -> bool {
    if !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.path().trim_end_matches('/').is_empty()
    {
        return false;
    }
    match socket {
        None => origin.scheme() == "https",
        Some(_) => {
            cfg!(unix)
                && origin.scheme() == "http"
                && origin.host_str() == Some("localhost")
                && origin.port().is_none()
        }
    }
}

pub(crate) fn configure(
    builder: ClientBuilder,
    origin: &Url,
    socket: Option<&Path>,
    credential: &Path,
) -> Result<ClientBuilder, &'static str> {
    if !origin_allowed(origin, socket) {
        return Err("control plane requires verified HTTPS or a private local socket");
    }
    let Some(socket) = socket else {
        return Ok(builder);
    };
    #[cfg(unix)]
    {
        use std::{
            fs,
            os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
            path::Component,
        };
        if !socket.is_absolute()
            || socket
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err("local socket path must be absolute");
        }
        let parent = socket
            .parent()
            .ok_or("local socket has no private directory")?;
        let directory =
            fs::symlink_metadata(parent).map_err(|_| "local socket directory unavailable")?;
        // The app may be restarting while durable DNS starts independently.
        // A missing socket is a later transport failure, never a TCP fallback.
        let endpoint = match fs::symlink_metadata(socket) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err("local socket unavailable"),
        };
        let token = fs::symlink_metadata(credential)
            .map_err(|_| "private service credential unavailable")?;
        if !directory.is_dir()
            || directory.file_type().is_symlink()
            || !token.file_type().is_file()
            || directory.permissions().mode() & 0o077 != 0
            || token.permissions().mode() & 0o077 != 0
            || directory.uid() != token.uid()
        {
            return Err("local socket and credential must belong to the same private service");
        }
        if endpoint.is_some_and(|endpoint| {
            !endpoint.file_type().is_socket()
                || endpoint.permissions().mode() & 0o077 != 0
                || endpoint.permissions().mode() & 0o200 == 0
                || endpoint.uid() != token.uid()
        }) {
            return Err("local socket must be private and owned by the service");
        }
        Ok(builder.unix_socket(socket))
    }
    #[cfg(not(unix))]
    {
        let _ = (builder, socket, credential);
        Err("private appliance sockets require Unix")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_mode_never_permits_plaintext_network_control() {
        assert!(origin_allowed(
            &Url::parse("https://example.com").unwrap(),
            None
        ));
        assert!(!origin_allowed(
            &Url::parse("http://localhost").unwrap(),
            None
        ));
        assert!(!origin_allowed(
            &Url::parse("http://10.77.0.53").unwrap(),
            Some(Path::new("/private/control.sock"))
        ));
        assert!(!origin_allowed(
            &Url::parse("http://localhost:9000").unwrap(),
            Some(Path::new("/private/control.sock"))
        ));
        assert!(!origin_allowed(
            &Url::parse("https://localhost").unwrap(),
            Some(Path::new("/private/control.sock"))
        ));
    }
}
