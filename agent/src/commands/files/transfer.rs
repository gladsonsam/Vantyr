//! Chunked file transfer: `ReadFile` downloads and `WriteFileChunk` uploads.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Take, Write};
use std::sync::mpsc::{
    sync_channel, Receiver, RecvTimeoutError, SendError, SyncSender, TrySendError,
};
use std::sync::OnceLock;
use std::time::Duration;

use base64::{engine::general_purpose, Engine as _};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tracing::warn;

use super::clip;
use crate::commands::protocol::{FilePath, WriteFileChunk};
use crate::commands::{reply_message, send_reply};
use crate::outbound::replies::{FileChunk, FileUploadResult};
use crate::permissions::{Generation, WorkerLease};

const MAX_FILE_PATH_CHARS: usize = 2048;

/// Raw bytes per download chunk (before base64). The dashboard takes any size. A chunk
/// is one message, and everything else on the socket waits for the one being sent.
const DOWNLOAD_CHUNK_BYTES: usize = 1024 * 1024;
/// Messages waiting to be sent at which a download pauses. The queue is shared, so
/// filling it would hold up the terminal, remote input and telemetry.
const DOWNLOAD_QUEUE: usize = 4;
const QUEUE_PAUSE: Duration = Duration::from_millis(5);

pub(in crate::commands) fn read_file(
    cmd: FilePath,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
) {
    let path = clip(&cmd.path, MAX_FILE_PATH_CHARS);
    crate::permissions::spawn_for_command(generation, async move {
        if let Err(e) = send_file(&out_tx, generation, &path).await {
            let reply = FileChunk {
                path: &path,
                data: &e.to_string(),
                chunk_index: 0,
                total_chunks: 1,
                is_error: true,
            };
            send_reply(&out_tx, generation, &reply).await;
        }
    });
}

/// Send a file as `file_chunk` messages. Ends quietly when the session does.
async fn send_file(
    out: &mpsc::Sender<Message>,
    generation: Option<Generation>,
    path: &str,
) -> std::io::Result<()> {
    let name = path.to_string();
    let (mut file, total_chunks) = blocking(move || open_download(&name)).await?;
    for chunk_index in 0..total_chunks {
        while out.max_capacity() - out.capacity() >= DOWNLOAD_QUEUE && !out.is_closed() {
            tokio::time::sleep(QUEUE_PAUSE).await;
        }
        let name = path.to_string();
        // Reading and encoding a chunk is too long for the runtime's few async threads.
        let (rest, message) = blocking(move || {
            let data = general_purpose::STANDARD.encode(read_chunk(&mut file)?);
            let reply = FileChunk {
                path: &name,
                data: &data,
                chunk_index,
                total_chunks,
                is_error: false,
            };
            Ok((file, reply_message(generation, &reply)))
        })
        .await?;
        file = rest;
        if out.send(message).await.is_err() {
            break;
        }
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// Open a file for download, limited to its present size, and count its chunks. An
/// empty file is one empty chunk.
fn open_download(path: &str) -> std::io::Result<(Take<File>, usize)> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    let chunks = len.div_ceil(DOWNLOAD_CHUNK_BYTES as u64).max(1);
    Ok((file.take(len), chunks as usize))
}

/// The next chunk, always filled: the receiver counts chunks, so a short one in the
/// middle would silently lose the end of the file.
fn read_chunk(file: &mut Take<File>) -> std::io::Result<Vec<u8>> {
    let last = file.limit() <= DOWNLOAD_CHUNK_BYTES as u64;
    let want = file.limit().min(DOWNLOAD_CHUNK_BYTES as u64);
    let mut bytes = Vec::with_capacity(want as usize);
    file.by_ref().take(want).read_to_end(&mut bytes)?;
    if !last && (bytes.len() as u64) < want {
        return Err(std::io::Error::other(
            "the file got shorter while it was being read",
        ));
    }
    Ok(bytes)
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

/// Chunks waiting for the upload worker before the session waits for the disk instead.
const UPLOAD_QUEUE: usize = 4;
/// An upload that stops arriving gives its file back after this long.
const UPLOAD_ABANDONED_AFTER: Duration = Duration::from_secs(10 * 60);

/// One dashboard upload chunk on its way to the upload worker.
struct UploadChunk {
    path: String,
    index: usize,
    total: usize,
    data: String,
    generation: Option<Generation>,
    out: mpsc::Sender<Message>,
    _lease: Option<WorkerLease>,
}

/// Hand a chunk to the upload worker. One thread writes them all: chunks stay in order,
/// and a slow disk does not hold up the session that carries everything else.
pub(in crate::commands) fn write_file_chunk(
    cmd: WriteFileChunk,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
) {
    static WORKER: OnceLock<SyncSender<UploadChunk>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = sync_channel(UPLOAD_QUEUE);
        let thread = std::thread::Builder::new().name("file-upload".into());
        if let Err(e) = thread.spawn(move || write_uploads(&rx)) {
            warn!("Uploads are unavailable: {e}");
        }
        tx
    });
    let chunk = UploadChunk {
        path: clip(&cmd.path, MAX_FILE_PATH_CHARS),
        index: cmd.chunk_index.unwrap_or(0) as usize,
        total: cmd.total_chunks.unwrap_or(0) as usize,
        data: cmd.data,
        generation,
        out: out_tx,
        _lease: generation.map(WorkerLease::new),
    };
    let Err(TrySendError::Full(chunk) | TrySendError::Disconnected(chunk)) = worker.try_send(chunk)
    else {
        return;
    };
    tokio::task::block_in_place(|| {
        // Refused only when the worker is not running.
        if let Err(SendError(chunk)) = worker.send(chunk) {
            let reply = FileUploadResult {
                path: &chunk.path,
                ok: false,
                error: "the upload could not be started",
            };
            let _ = chunk
                .out
                .blocking_send(reply_message(chunk.generation, &reply));
        }
    });
}

fn write_uploads(chunks: &Receiver<UploadChunk>) {
    let mut uploads = Uploads::default();
    loop {
        let chunk = match chunks.recv_timeout(UPLOAD_ABANDONED_AFTER) {
            Ok(chunk) => chunk,
            Err(RecvTimeoutError::Timeout) => {
                uploads.0.clear();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let (ok, error) = match uploads.write(&chunk) {
            Ok(false) => continue,
            Ok(true) => (true, String::new()),
            Err(e) => (false, e),
        };
        let reply = FileUploadResult {
            path: &chunk.path,
            ok,
            error: &error,
        };
        let _ = chunk
            .out
            .blocking_send(reply_message(chunk.generation, &reply));
    }
}

/// An upload between two of its chunks.
struct Upload {
    file: File,
    next: usize,
    total: usize,
    generation: Option<Generation>,
}

/// Open uploads keyed by the path the dashboard sent, so concurrent ones don't
/// interleave.
#[derive(Default)]
struct Uploads(HashMap<String, Upload>);

impl Uploads {
    /// Write one chunk. `Ok(true)` once the whole file is on disk; an error ends the upload.
    fn write(&mut self, chunk: &UploadChunk) -> Result<bool, String> {
        let (path, index, total) = (&chunk.path, chunk.index, chunk.total);
        let generation = chunk.generation;
        if path.is_empty() || total == 0 || index >= total {
            return Err("invalid upload parameters".into());
        }
        // Put back only after a good write, so any failure below ends the upload.
        let started = self.0.remove(path);
        let bytes = general_purpose::STANDARD
            .decode(&chunk.data)
            .map_err(|e| format!("base64 decode: {e}"))?;
        if !generation.is_some_and(Generation::valid_fresh) {
            return Err("stale file generation".into());
        }
        let mut upload = if index == 0 {
            let target = upload_target(path).ok_or("no desktop to put it on")?;
            Upload {
                file: File::create(target).map_err(|e| e.to_string())?,
                next: 0,
                total,
                generation,
            }
        } else {
            started.ok_or("missing upload session; send chunk 0 first")?
        };
        if (upload.next, upload.total, upload.generation) != (index, total, generation) {
            return Err("upload chunk out of sequence or total mismatch".into());
        }
        upload.file.write_all(&bytes).map_err(|e| e.to_string())?;
        upload.next += 1;
        if upload.next < total {
            self.0.insert(path.clone(), upload);
            return Ok(false);
        }
        // Success means it is on the disk; syncing every chunk would add nothing to that.
        upload.file.sync_all().map_err(|e| e.to_string())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::permissions::{with_test_store, Module, State};

    fn request(path: &std::path::Path) -> FilePath {
        FilePath {
            path: path.to_string_lossy().into_owned(),
        }
    }

    /// The next queued reply: (chunk index, total, is_error, decoded data or message).
    async fn next_chunk(queue: &mut mpsc::Receiver<Message>) -> (usize, usize, bool, Vec<u8>) {
        let Some(Message::Text(text)) = queue.recv().await else {
            panic!("expected a file_chunk")
        };
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["type"], "file_chunk");
        let (data, failed) = (v["data"].as_str().unwrap(), v["is_error"] == true);
        let number = |field: &str| v[field].as_u64().unwrap() as usize;
        let data = if failed {
            data.as_bytes().to_vec()
        } else {
            general_purpose::STANDARD.decode(data).unwrap()
        };
        (number("chunk_index"), number("total_chunks"), failed, data)
    }

    #[tokio::test]
    async fn a_download_arrives_whole_in_as_many_chunks_as_announced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        let content: Vec<u8> = (0..DOWNLOAD_CHUNK_BYTES * 6 + 12_345)
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(&path, &content).unwrap();
        let (out, mut queue) = mpsc::channel(16);
        read_file(request(&path), None, out);

        // Nobody is reading yet: the download leaves room for everyone else.
        while queue.len() < DOWNLOAD_QUEUE {
            tokio::time::sleep(QUEUE_PAUSE).await;
        }
        tokio::time::sleep(QUEUE_PAUSE * 10).await;
        assert_eq!(queue.len(), DOWNLOAD_QUEUE);

        let mut received = Vec::new();
        for expected in 0..7 {
            let (index, total, failed, data) = next_chunk(&mut queue).await;
            assert_eq!((index, total, failed), (expected, 7, false));
            received.extend(data);
        }
        assert!(received == content);
        assert!(queue.recv().await.is_none());
    }

    #[tokio::test]
    async fn an_empty_file_is_one_empty_chunk_and_a_missing_one_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty");
        std::fs::write(&path, b"").unwrap();
        let (out, mut queue) = mpsc::channel(4);
        read_file(request(&path), None, out.clone());
        assert_eq!(next_chunk(&mut queue).await, (0, 1, false, Vec::new()));

        let missing = dir.path().join("missing");
        read_file(request(&missing), None, out);
        let (index, total, failed, message) = next_chunk(&mut queue).await;
        assert_eq!((index, total, failed), (0, 1, true));
        assert!(!message.is_empty());
    }

    #[test]
    fn a_file_that_shrinks_mid_download_is_an_error_not_a_short_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let file = File::create(&path).unwrap();
        file.set_len(DOWNLOAD_CHUNK_BYTES as u64 * 2 + 1).unwrap();
        let (mut download, chunks) = open_download(&path.to_string_lossy()).unwrap();
        assert_eq!(chunks, 3);
        assert_eq!(
            read_chunk(&mut download).unwrap().len(),
            DOWNLOAD_CHUNK_BYTES
        );
        file.set_len(DOWNLOAD_CHUNK_BYTES as u64 + 10).unwrap();
        assert!(read_chunk(&mut download).is_err());
    }

    #[test]
    fn uploads_are_written_in_order_and_end_at_the_first_mistake() {
        let mut state = State::default();
        state.local_set(Module::Files, true).unwrap();
        let granted = Generation::from_state(&state, Module::Files);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.bin");
        let (out, _queue) = mpsc::channel(1);
        let chunk = |index, total, data: &str, generation| UploadChunk {
            path: target.to_string_lossy().into_owned(),
            index,
            total,
            data: general_purpose::STANDARD.encode(data),
            generation,
            out: out.clone(),
            _lease: None,
        };
        with_test_store(&state, || {
            std::fs::write(&target, "something longer from before").unwrap();
            let mut uploads = Uploads::default();
            assert_eq!(uploads.write(&chunk(0, 3, "one ", granted)), Ok(false));
            assert_eq!(uploads.write(&chunk(1, 3, "two ", granted)), Ok(false));
            assert_eq!(uploads.write(&chunk(2, 3, "three", granted)), Ok(true));
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "one two three");
            assert!(uploads.0.is_empty());

            // A skipped chunk ends the upload, so the one after it has nothing to join.
            assert_eq!(uploads.write(&chunk(0, 3, "x", granted)), Ok(false));
            assert!(uploads.write(&chunk(2, 3, "z", granted)).is_err());
            assert!(uploads.write(&chunk(1, 3, "y", granted)).is_err());

            assert!(uploads.write(&chunk(3, 3, "", granted)).is_err());
            assert!(uploads.write(&chunk(0, 1, "", None)).is_err());
            let mut broken = chunk(0, 1, "", granted);
            broken.data = "not base64!".into();
            assert!(uploads.write(&broken).is_err());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "x");
        });
    }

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
