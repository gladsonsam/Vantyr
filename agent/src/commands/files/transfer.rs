//! Chunked file transfer: `ReadFile` downloads and `WriteFileChunk` uploads.

use std::sync::Mutex;

use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::clip;
use crate::commands::protocol::{FilePath, WriteFileChunk};
use crate::commands::send_reply;
use crate::outbound::replies::{FileChunk, FileUploadResult};
use crate::permissions::Generation;

/// An in-flight chunked upload from the dashboard (`WriteFileChunk`).
struct FileUploadSession {
    /// Where the file is written; the same for every chunk.
    target: std::path::PathBuf,
    next_expected_chunk: usize,
    total_chunks: usize,
    bytes_written: u64,
    generation: Option<crate::permissions::Generation>,
}

/// In-flight uploads keyed by destination path, so concurrent uploads to different files don't
/// truncate or interleave into each other's session state.
static FILE_UPLOAD_SESSIONS: Mutex<Option<std::collections::HashMap<String, FileUploadSession>>> =
    Mutex::new(None);

/// Raw bytes per `ReadFile` read and per dashboard `WriteFileChunk` payload (before base64).
/// Keep in sync with `REMOTE_FILE_CHUNK_BYTES` in `../../frontend/src/components/tabs/FilesTab.tsx`.
const REMOTE_FILE_CHUNK_BYTES: usize = 3 * 1024 * 1024;

/// Send one `file_chunk` of a download: `Ok` is the base64 slice, `Err` the message
/// that ended the download.
async fn send_chunk(
    out: &mpsc::Sender<Message>,
    generation: Option<Generation>,
    path: &str,
    chunk_index: usize,
    total_chunks: usize,
    body: Result<&str, &str>,
) {
    let (data, is_error) = match body {
        Ok(data) => (data, false),
        Err(message) => (message, true),
    };
    let reply = FileChunk {
        path,
        data,
        chunk_index,
        total_chunks,
        is_error,
    };
    send_reply(out, generation, &reply).await;
}

pub(in crate::commands) fn read_file(
    cmd: FilePath,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
) {
    const MAX_FILE_PATH_CHARS: usize = 2048;
    let path = clip(&cmd.path, MAX_FILE_PATH_CHARS);
    let out = out_tx;
    crate::permissions::spawn_for_command(generation, async move {
        use base64::{engine::general_purpose, Engine as _};
        use tokio::io::AsyncReadExt;

        let meta = match tokio::fs::metadata(&path).await {
            Ok(m) => m,
            Err(e) => {
                send_chunk(&out, generation, &path, 0, 1, Err(&e.to_string())).await;
                return;
            }
        };
        let file_len = meta.len();

        let mut f = match tokio::fs::File::open(&path).await {
            Ok(f) => f,
            Err(e) => {
                send_chunk(&out, generation, &path, 0, 1, Err(&e.to_string())).await;
                return;
            }
        };

        let total_chunks = if file_len == 0 {
            1usize
        } else {
            (file_len as usize).div_ceil(REMOTE_FILE_CHUNK_BYTES)
        };

        if file_len == 0 {
            send_chunk(&out, generation, &path, 0, 1, Ok("")).await;
            return;
        }

        let mut idx: usize = 0;
        let mut buf = vec![0u8; REMOTE_FILE_CHUNK_BYTES];
        loop {
            let n = match f.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    send_chunk(
                        &out,
                        generation,
                        &path,
                        idx,
                        total_chunks,
                        Err(&e.to_string()),
                    )
                    .await;
                    return;
                }
            };
            let data = general_purpose::STANDARD.encode(&buf[..n]);
            send_chunk(&out, generation, &path, idx, total_chunks, Ok(&data)).await;
            idx += 1;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });
}

/// Uploads named `__desktop__/<name>` land on the desktop of whoever is signed in,
/// beside a file of the same name rather than over it. Other paths are taken as is.
const DESKTOP_PREFIX: &str = "__desktop__/";

fn upload_target(path: &str) -> Option<std::path::PathBuf> {
    let Some(name) = path.strip_prefix(DESKTOP_PREFIX) else {
        return Some(path.into());
    };
    // The name alone counts, so nothing can point elsewhere.
    let name = name.rsplit(['/', '\\']).next()?;
    Some(free_name(&desktop_dir()?, name))
}

fn desktop_dir() -> Option<std::path::PathBuf> {
    // Linux names the folder in a settings file that not every desktop writes.
    dirs::desktop_dir().or_else(|| {
        dirs::home_dir()
            .map(|home| home.join("Desktop"))
            .filter(|p| p.is_dir())
    })
}

/// `name` in `folder`, numbered when it is taken: `a.txt`, `a (2).txt`, …
fn free_name(folder: &std::path::Path, name: &str) -> std::path::PathBuf {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    (2..1000)
        .map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

pub(in crate::commands) fn write_file_chunk(
    cmd: WriteFileChunk,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
) {
    const MAX_FILE_PATH_CHARS: usize = 2048;
    use base64::{engine::general_purpose, Engine as _};
    use std::io::Write;

    let path = clip(&cmd.path, MAX_FILE_PATH_CHARS);
    let total_chunks = cmd.total_chunks.unwrap_or(0) as usize;
    let chunk_index = cmd.chunk_index.unwrap_or(0) as usize;
    let data_b64 = cmd.data.as_str();

    let push_result = |path_s: String, ok: bool, err: String, out: mpsc::Sender<Message>| {
        crate::permissions::spawn_for_command(generation, async move {
            let reply = FileUploadResult {
                path: &path_s,
                ok,
                error: &err,
            };
            send_reply(&out, generation, &reply).await;
        });
    };

    if path.is_empty() || total_chunks == 0 || chunk_index >= total_chunks {
        push_result(path, false, "invalid upload parameters".to_string(), out_tx);
        return;
    }

    let decoded = match general_purpose::STANDARD.decode(data_b64) {
        Ok(b) => b,
        Err(e) => {
            let mut g = FILE_UPLOAD_SESSIONS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(map) = g.as_mut() {
                map.remove(&path);
            }
            push_result(path, false, format!("base64 decode: {e}"), out_tx);
            return;
        }
    };

    let mut g = FILE_UPLOAD_SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(std::collections::HashMap::new);
    if chunk_index == 0 {
        let Some(target) = upload_target(&path) else {
            drop(g);
            push_result(path, false, "no desktop to put it on".to_string(), out_tx);
            return;
        };
        map.insert(
            path.clone(),
            FileUploadSession {
                target,
                next_expected_chunk: 0,
                total_chunks,
                bytes_written: 0,
                generation,
            },
        );
    }
    // Validate this chunk against the open session for *this path* only.
    let (target, prior_bytes) = match map.get(&path) {
        Some(s)
            if s.next_expected_chunk == chunk_index
                && s.total_chunks == total_chunks
                && s.generation == generation =>
        {
            (s.target.clone(), s.bytes_written)
        }
        Some(_) => {
            map.remove(&path);
            drop(g);
            push_result(
                path,
                false,
                "upload chunk out of sequence or total mismatch".to_string(),
                out_tx,
            );
            return;
        }
        _ => {
            drop(g);
            push_result(
                path,
                false,
                "missing upload session; send chunk 0 first".to_string(),
                out_tx,
            );
            return;
        }
    };

    let new_total = prior_bytes.saturating_add(decoded.len() as u64);

    // Disk write + fsync are blocking; hand other tasks to the second worker so telemetry
    // isn't stalled. Kept synchronous (not spawn_blocking) to preserve chunk ordering.
    let write_res = tokio::task::block_in_place(|| {
        if !generation.is_some_and(|g| g.valid_fresh()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "stale file generation",
            ));
        }
        if chunk_index == 0 {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&target)?;
            f.write_all(&decoded)?;
            f.sync_all()?;
        } else {
            let mut f = std::fs::OpenOptions::new().append(true).open(&target)?;
            f.write_all(&decoded)?;
            f.sync_all()?;
        }
        Ok::<(), std::io::Error>(())
    });

    if let Err(e) = write_res {
        map.remove(&path);
        drop(g);
        push_result(path, false, e.to_string(), out_tx);
        return;
    }

    let done = chunk_index + 1 == total_chunks;
    if done {
        map.remove(&path);
    } else if let Some(s) = map.get_mut(&path) {
        s.bytes_written = new_total;
        s.next_expected_chunk = chunk_index + 1;
    }
    drop(g);

    if done {
        push_result(path, true, String::new(), out_tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_uploads_keep_to_the_desktop_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(free_name(dir.path(), "a.txt"), dir.path().join("a.txt"));
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        std::fs::write(dir.path().join(".rc"), "").unwrap();
        assert_eq!(free_name(dir.path(), "a.txt"), dir.path().join("a (2).txt"));
        assert_eq!(free_name(dir.path(), ".rc"), dir.path().join(".rc (2)"));
        for path in ["__desktop__/../../x.txt", "__desktop__/..\\x.txt"] {
            let target = upload_target(path);
            assert_eq!(target.is_some(), desktop_dir().is_some());
            if let Some(target) = target {
                assert_eq!(target.file_name().unwrap(), "x.txt");
                assert_eq!(target.parent(), desktop_dir().as_deref());
            }
        }
        assert_eq!(upload_target("/tmp/x"), Some("/tmp/x".into()));
    }
}
