//! The device clipboard: text and pictures, read and written on request while
//! somebody controls the device. Nothing is stored, sent unasked, or logged.
// The console-session pinning is Windows behaviour, but its matching rules are
// unit-tested on every platform.
#[cfg(any(windows, test))]
pub mod session;

// The clipboard's revision and the Windows console-session pinning are the
// OS-specific parts; `arboard` covers the rest.
#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
use self::linux as imp;
#[cfg(windows)]
use self::windows as imp;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use arboard::{Clipboard, ImageData};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::commands::ServerCommand;
use crate::outbound::replies::ClipboardResult;
use crate::permissions::{Generation, Module};

const MAX_TEXT_BYTES: usize = 1024 * 1024;
const MAX_PNG_BYTES: usize = 6 * 1024 * 1024;
/// Decoded pictures larger than this (8K) are refused before they are unpacked.
const MAX_PIXELS: u64 = 7680 * 4320;
/// How long the request may take, from its arrival at the agent.
const TIMEOUT: Duration = Duration::from_secs(4);
/// The same for a request that waits for a change. The server waits a little longer.
const WATCH_TIMEOUT: Duration = Duration::from_secs(25);
/// How often a watch looks at the clipboard.
const WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// How often a request that is being carried out checks that it still may. Grants are
/// not read more often than this either, and the reply is checked once more before
/// it leaves.
const RECHECK_INTERVAL: Duration = Duration::from_millis(100);

type Requests = Mutex<HashMap<uuid::Uuid, watch::Sender<bool>>>;

/// Requests being carried out, by id, with their cancel switch.
fn requests() -> std::sync::MutexGuard<'static, HashMap<uuid::Uuid, watch::Sender<bool>>> {
    static REQUESTS: OnceLock<Requests> = OnceLock::new();
    REQUESTS
        .get_or_init(Requests::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn request_id(value: &Value) -> Option<uuid::Uuid> {
    value["request_id"].as_str()?.parse().ok()
}

pub fn cancel(value: &Value) {
    if let Some(cancel) = request_id(value).and_then(|id| requests().get(&id).cloned()) {
        cancel.send_replace(true);
    }
}

struct RequestGuard(uuid::Uuid);
impl Drop for RequestGuard {
    fn drop(&mut self) {
        requests().remove(&self.0);
    }
}

pub fn available() -> bool {
    imp::available()
}
/// Whether a `clipboard_result` is still for the active console session
/// (Windows); a stale reply must not leave the machine.
pub fn reply_session_current(value: &Value) -> bool {
    imp::reply_session_current(value)
}

/// Bind an inbound clipboard command to this moment: a local deadline, never one
/// supplied by the server, and (Windows) the active console session, so that a
/// session switch before it runs fails it closed.
pub fn pin_request(value: &mut Value) {
    let timeout = if value["watch"] == true {
        WATCH_TIMEOUT
    } else {
        TIMEOUT
    };
    value["__clipboard_deadline_ms"] = (now_ms() + timeout.as_millis() as u64).into();
    imp::pin_request(value);
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_millis() as u64)
}

fn remaining(value: &Value) -> Result<Duration> {
    let left = value["__clipboard_deadline_ms"]
        .as_u64()
        .context("missing clipboard deadline")?
        .saturating_sub(now_ms());
    ensure!(left > 0, "clipboard deadline expired");
    Ok(Duration::from_millis(left).min(WATCH_TIMEOUT))
}

/// Whether the request may still run: in time, for the session on screen, and
/// permitted on this device.
fn current(value: &Value, generation: Generation) -> Result<()> {
    remaining(value)?;
    ensure!(
        imp::execution_allowed(value),
        "clipboard console session changed or unavailable"
    );
    ensure!(generation.valid(), "clipboard revoked");
    Ok(())
}

/// What the clipboard holds, as far as it can be shared.
#[derive(Debug, PartialEq)]
enum Content {
    Text(String),
    Png(Vec<u8>),
}

fn check_text(text: &str) -> Result<()> {
    ensure!(
        text.len() <= MAX_TEXT_BYTES && !text.contains('\0'),
        "invalid clipboard text"
    );
    Ok(())
}

/// Run `f` on the clipboard. On Linux the process that copied something serves it
/// to others, so the handle stays open.
fn with_clipboard<T>(f: impl FnOnce(&mut Clipboard) -> Result<T>) -> Result<T> {
    static CLIPBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);
    let mut open = CLIPBOARD.lock().unwrap_or_else(PoisonError::into_inner);
    let clipboard = match &mut *open {
        Some(clipboard) => clipboard,
        none => none.insert(Clipboard::new().context("open the clipboard")?),
    };
    f(clipboard)
}

fn read_content() -> Result<Option<Content>> {
    with_clipboard(|clipboard| {
        match clipboard.get_text() {
            Ok(text) => {
                check_text(&text)?;
                return Ok(Some(Content::Text(text)));
            }
            Err(arboard::Error::ContentNotAvailable) => {}
            Err(e) => return Err(e.into()),
        }
        match clipboard.get_image() {
            Ok(image) => encode_png(&image).map(|png| Some(Content::Png(png))),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(e.into()),
        }
    })
}

fn write_content(content: Content) -> Result<()> {
    with_clipboard(|clipboard| match content {
        Content::Text(text) if text.is_empty() => Ok(clipboard.clear()?),
        Content::Text(text) => Ok(clipboard.set_text(text)?),
        Content::Png(png) => Ok(clipboard.set_image(decode_png(&png)?)?),
    })
}

fn encode_png(picture: &ImageData<'_>) -> Result<Vec<u8>> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder};
    let (width, height) = (picture.width as u32, picture.height as u32);
    ensure!(
        u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "clipboard picture too large"
    );
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(&picture.bytes, width, height, ExtendedColorType::Rgba8)?;
    ensure!(png.len() <= MAX_PNG_BYTES, "clipboard picture too large");
    Ok(png)
}

fn decode_png(png: &[u8]) -> Result<ImageData<'static>> {
    use image::{codecs::png::PngDecoder, DynamicImage, ImageDecoder};
    ensure!(png.len() <= MAX_PNG_BYTES, "clipboard picture too large");
    let decoder = PngDecoder::new(std::io::Cursor::new(png))?;
    let (width, height) = decoder.dimensions();
    ensure!(
        u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "clipboard picture too large"
    );
    let rgba = DynamicImage::from_decoder(decoder)?.into_rgba8();
    Ok(ImageData {
        width: width as usize,
        height: height as usize,
        bytes: Cow::Owned(rgba.into_raw()),
    })
}

/// The answer to one request.
struct Answer {
    revision: u64,
    content: Option<Content>,
}

/// The clipboard may be read or written just now by another program; that is over
/// in a moment.
async fn blocking<T: Send + 'static>(
    f: impl Fn() -> Result<T> + Send + Sync + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || {
        let mut tries = 0;
        loop {
            match f() {
                Err(_) if tries < 4 => tries += 1,
                result => return result,
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })
    .await?
}

async fn operate(value: &Value, generation: Generation) -> Result<Answer> {
    let _worker = crate::permissions::command_worker(generation, Module::Clipboard)?;
    current(value, generation)?;
    match ServerCommand::parse(value) {
        ServerCommand::ClipboardRead(read) if read.watch => {
            let Some(after) = read.after else {
                return Ok(Answer {
                    revision: revision().await?,
                    content: None,
                });
            };
            // Answer "no change" shortly before the deadline rather than fail.
            while remaining(value).is_ok_and(|left| left > Duration::from_secs(1)) {
                let revision = revision().await?;
                if revision == after {
                    tokio::time::sleep(WATCH_INTERVAL).await;
                    continue;
                }
                // Password managers mark what must not be passed on unasked.
                let content = if imp::is_private() {
                    None
                } else {
                    blocking(read_content).await.unwrap_or(None)
                };
                return Ok(Answer { revision, content });
            }
            Ok(Answer {
                revision: after,
                content: None,
            })
        }
        ServerCommand::ClipboardRead(_) => {
            let content = blocking(read_content).await?;
            ensure!(content.is_some(), "nothing to share on the clipboard");
            Ok(Answer {
                revision: revision().await?,
                content,
            })
        }
        ServerCommand::ClipboardWrite(write) => {
            // The sign-in screen and admin prompts do not paste from it; refusing
            // makes the dashboard type the text instead.
            ensure!(imp::can_paste(), "the desktop on screen has no clipboard");
            let png = write.png.map(|png| BASE64.decode(png)).transpose()?;
            let text = write.text;
            if let Some(text) = &text {
                check_text(text)?;
            }
            ensure!(
                png.is_some() != text.is_some(),
                "text or a picture required"
            );
            blocking(move || {
                write_content(match (&png, &text) {
                    (Some(png), _) => Content::Png(png.clone()),
                    (None, text) => Content::Text(text.clone().unwrap_or_default()),
                })
            })
            .await?;
            Ok(Answer {
                revision: revision().await?,
                content: None,
            })
        }
        _ => anyhow::bail!("invalid clipboard action"),
    }
}

async fn revision() -> Result<u64> {
    blocking(imp::revision).await
}

pub fn spawn(value: Value, generation: Generation, tx: mpsc::Sender<Message>) {
    let Some(id) = request_id(&value) else {
        return;
    };
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    {
        let mut active = requests();
        if active.len() >= 128 || active.contains_key(&id) {
            return;
        }
        active.insert(id, cancel_tx);
    }
    let guard = RequestGuard(id);
    let worker = crate::permissions::WorkerLease::new(generation);
    tokio::spawn(async move {
        let _worker = worker;
        let _guard = guard;
        let Ok(timeout) = remaining(&value) else {
            return;
        };
        let operation = tokio::time::timeout(timeout, operate(&value, generation));
        let answer = tokio::select! {
            biased;
            _ = cancel_rx.changed() => None,
            answer = operation => answer.ok().and_then(Result::ok),
            () = async { loop {
                tokio::time::sleep(RECHECK_INTERVAL).await;
                if current(&value, generation).is_err() || tx.is_closed() { break; }
            }} => None,
        };
        let (text, png) = match answer.as_ref().and_then(|a| a.content.as_ref()) {
            Some(Content::Text(text)) => (Some(text.as_str()), None),
            Some(Content::Png(png)) => (None, Some(BASE64.encode(png))),
            None => (None, None),
        };
        let mut reply = crate::outbound::to_value(&ClipboardResult {
            request_id: &value["request_id"],
            ok: answer.is_some(),
            text,
            png: png.as_deref(),
            revision: answer.as_ref().map(|a| a.revision),
        });
        imp::pin_reply(&mut reply, &value);
        // Final network/IPC writer rechecks the generation, including regrants.
        if current(&value, generation).is_err() || !generation.valid_fresh() {
            return;
        }
        let _ = tx.try_send(crate::permissions::tag_message(
            Message::text(reply.to_string()),
            Some(generation),
        ));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expired_and_missing_deadlines_fail_closed() {
        assert!(remaining(&json!({})).is_err());
        assert!(remaining(&json!({"__clipboard_deadline_ms": 0})).is_err());
        assert!(remaining(&json!({"__clipboard_deadline_ms": now_ms()})).is_err());
        let mut read = json!({"type": "ClipboardRead", "__clipboard_deadline_ms": u64::MAX});
        assert!(remaining(&read).unwrap() <= WATCH_TIMEOUT);
        pin_request(&mut read);
        assert!(remaining(&read).unwrap() <= TIMEOUT);
        read["watch"] = true.into();
        pin_request(&mut read);
        assert!(remaining(&read).unwrap() > TIMEOUT);
    }

    #[test]
    fn cancellation_targets_only_its_request_and_guard_removes_registration() {
        let id = uuid::Uuid::new_v4();
        let (tx, rx) = watch::channel(false);
        requests().insert(id, tx);
        let guard = RequestGuard(id);
        cancel(&json!({"request_id": uuid::Uuid::new_v4().to_string()}));
        assert!(!*rx.borrow());
        cancel(&json!({"request_id": id.to_string()}));
        assert!(*rx.borrow());
        drop(guard);
        assert!(!requests().contains_key(&id));
    }

    #[test]
    fn text_limit_counts_utf8_bytes_and_rejects_nul() {
        assert!(check_text(&"a".repeat(MAX_TEXT_BYTES)).is_ok());
        assert!(check_text(&"é".repeat(MAX_TEXT_BYTES / 2)).is_ok());
        assert!(check_text(&"é".repeat(MAX_TEXT_BYTES / 2 + 1)).is_err());
        assert!(check_text("a\0b").is_err());
        assert!(check_text("").is_ok());
    }

    #[test]
    fn pictures_survive_the_trip_and_oversized_ones_are_refused() {
        let picture = ImageData {
            width: 2,
            height: 1,
            bytes: Cow::Owned(vec![255, 0, 0, 255, 0, 0, 255, 128]),
        };
        let back = decode_png(&encode_png(&picture).unwrap()).unwrap();
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.bytes, picture.bytes);
        assert!(decode_png(b"not a picture").is_err());
        let huge = ImageData {
            width: 100_000,
            height: 100_000,
            bytes: Cow::Owned(Vec::new()),
        };
        assert!(encode_png(&huge).is_err());
    }
}
