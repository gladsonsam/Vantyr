//! Windows WASAPI loopback audio capture (desktop audio → float PCM frames).
//!
//! Captures whatever the default output device is playing and sends raw Float32LE
//! PCM frames to the server, which relays them to live viewers. When the default
//! device changes, goes away or fails, capture reopens on the new one.
//!
//! Frame layout (binary WebSocket message):
//!   [0..4]  b"AUD\0"  — magic discriminator (4 bytes)
//!   [4..8]  sample_rate  u32 LE
//!   [8..10] channels     u16 LE
//!   [10..]  Float32LE interleaved PCM samples

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tokio::sync::mpsc;
use tracing::{info, warn};
use vantyr_protocol::frames::AUDIO_FRAME_MAGIC;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

/// What viewers get whatever the device is set to; Windows converts.
const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// WAVEFORMATEX.wFormatTag value for IEEE float samples.
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// 200 ms, in 100-nanosecond units.
const BUFFER_DURATION: i64 = 2_000_000;
/// Loopback has no packets while nothing plays, so the bare header is repeated: it
/// tells the server and a waiting viewer that sound works.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(5);
/// How often to look for a new default device, or for any device at all.
const DEVICE_CHECK: Duration = Duration::from_secs(1);

/// Spawn a background thread that captures WASAPI loopback audio and sends
/// frames to `frame_tx` until `stop` is set.
pub fn start_audio_capture(
    frame_tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    generation: crate::permissions::Generation,
) {
    let Ok(lease) =
        crate::permissions::command_worker(generation, crate::permissions::Module::LiveAudio)
    else {
        return;
    };
    std::thread::spawn(move || {
        let _lease = lease;
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let capture = Capture {
            frame_tx: &frame_tx,
            stop: &stop,
            generation,
        };
        let mut last_error = String::new();
        while capture.running() {
            if let Err(e) = capture.device_pass() {
                let error = format!("{e:#}");
                if error != last_error {
                    warn!("Audio capture interrupted, retrying: {error}");
                    last_error = error;
                }
                std::thread::sleep(DEVICE_CHECK);
            }
        }
        unsafe { CoUninitialize() };
    });
}

struct Capture<'a> {
    frame_tx: &'a mpsc::Sender<Vec<u8>>,
    stop: &'a AtomicBool,
    generation: crate::permissions::Generation,
}

impl Capture<'_> {
    fn running(&self) -> bool {
        !self.stop.load(Ordering::Relaxed) && self.generation.valid() && !self.frame_tx.is_closed()
    }

    /// Drops the frame when the viewer cannot keep up: late sound is worse than none.
    fn send(&self, samples: &[u8]) {
        let mut frame = Vec::with_capacity(AUDIO_FRAME_MAGIC.len() + 6 + samples.len());
        frame.extend_from_slice(AUDIO_FRAME_MAGIC);
        frame.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
        frame.extend_from_slice(&CHANNELS.to_le_bytes());
        frame.extend_from_slice(samples);
        let _ = self
            .frame_tx
            .try_send(crate::permissions::tag_binary(frame, Some(self.generation)));
    }

    /// Capture the default device until told to stop, or until it fails or is no
    /// longer the default (an error, so the caller opens the next one).
    fn device_pass(&self) -> Result<()> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .context("audio device list")?;
        let default_device = || unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) };
        let device = default_device().context("no audio output device")?;
        let id = device_id(&device)?;
        let client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.context("open the audio device")?;

        let block_align = CHANNELS * 4;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_DURATION,
                0,
                &raw const format,
                None,
            )
        }
        .context("start loopback capture")?;
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.context("loopback capture service")?;
        unsafe { client.Start() }.context("start the audio stream")?;
        info!("Capturing audio.");

        self.send(&[]);
        let mut announced = Instant::now();
        let mut checked = Instant::now();
        while self.running() {
            if announced.elapsed() >= ANNOUNCE_EVERY {
                self.send(&[]);
                announced = Instant::now();
            }
            if checked.elapsed() >= DEVICE_CHECK {
                if default_device().ok().and_then(|d| device_id(&d).ok()) != Some(id.clone()) {
                    bail!("the default audio device changed");
                }
                checked = Instant::now();
            }
            if unsafe { capture.GetNextPacketSize() }.context("audio device lost")? == 0 {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            unsafe {
                capture.GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
            }
            .context("audio device lost")?;
            let bytes = frames as usize * usize::from(block_align);
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                // Keeps the timing of what follows.
                self.send(&vec![0; bytes]);
            } else {
                // SAFETY: GetBuffer returned `frames` whole frames at `data`.
                self.send(unsafe { std::slice::from_raw_parts(data, bytes) });
            }
            unsafe { capture.ReleaseBuffer(frames) }.context("audio device lost")?;
        }
        let _ = unsafe { client.Stop() };
        Ok(())
    }
}

/// The device's endpoint id string.
fn device_id(device: &IMMDevice) -> Result<String> {
    let id = unsafe { device.GetId() }.context("audio device id")?;
    let text = unsafe { id.to_string() };
    unsafe { CoTaskMemFree(Some(id.0.cast())) };
    Ok(text?)
}
