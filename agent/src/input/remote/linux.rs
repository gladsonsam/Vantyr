//! Linux remote input: `enigo` absolute moves (X11/XTest). Wayland input needs
//! the RemoteDesktop portal + libei or `/dev/uinput` and is a later increment.

use anyhow::{bail, Context, Result};
use enigo::{Coordinate, Direction, Enigo, Keyboard as _, Mouse};
use tracing::warn;
use vantyr_protocol::keys::PhysicalKey;

/// Keys held on the device. What they print is up to its own layout.
#[derive(Default)]
pub struct Keyboard {
    held: Vec<PhysicalKey>,
}

impl Keyboard {
    pub fn press(
        &mut self,
        enigo: &mut Enigo,
        key: PhysicalKey,
        _printed: Option<char>,
        _altgr: bool,
    ) -> Result<()> {
        // X11 numbers keys from 8.
        enigo.raw(key.evdev + 8, Direction::Press)?;
        if !self.held.contains(&key) {
            self.held.push(key);
        }
        Ok(())
    }

    pub fn release(&mut self, enigo: &mut Enigo, key: PhysicalKey) -> Result<()> {
        enigo.raw(key.evdev + 8, Direction::Release)?;
        self.held.retain(|held| *held != key);
        Ok(())
    }

    /// Release everything; keys whose release failed stay for another try.
    pub fn release_all(&mut self, enigo: &mut Enigo) {
        self.held
            .retain(|key| enigo.raw(key.evdev + 8, Direction::Release).is_err());
    }

    pub fn is_idle(&self) -> bool {
        self.held.is_empty()
    }
}

pub(super) fn type_text(enigo: &mut Enigo, text: &str) -> Result<()> {
    enigo.text(text).context("text injection failed")
}

pub(super) fn block_local_input(block: bool) -> Result<()> {
    if block {
        bail!("local input cannot be blocked on this platform");
    }
    Ok(())
}

pub(super) fn move_absolute(enigo: &mut Enigo, x: i32, y: i32) -> Result<()> {
    enigo
        .move_mouse(x, y, Coordinate::Abs)
        .context("cursor movement failed")?;
    Ok(())
}

/// No desktop notification backend on Linux yet.
pub(super) fn notify(title: &str, message: &str) {
    let _ = (title, message);
    warn!("Notify command is not implemented on this platform");
}
