//! # Input Injection Module
//!
//! Deserialises JSON control commands that arrive as **text frames** on the
//! WebSocket and executes them via the [`enigo`] input-simulation library
//! (v0.2+).

use anyhow::{Context, Result};
use enigo::{Axis, Button, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use tracing::{info, warn};

mod command;

#[cfg(windows)]
pub use command::supersedes_move;
use command::{special_key_to_enigo, ControlCommand, KeyTarget};

// Cursor placement and desktop notifications are the OS-specific parts.
#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
use self::linux as imp;
#[cfg(windows)]
use self::windows as imp;

// ─────────────────────────────────────────────────────────────────────────────
// Controller
// ─────────────────────────────────────────────────────────────────────────────

/// Owns an [`Enigo`] context and dispatches inbound [`ControlCommand`]s.
///
/// Construct once per session and reuse — creating multiple `Enigo` instances
/// simultaneously can conflict on some Windows input driver backends.
pub struct InputController {
    enigo: Enigo,
    held_keys: Vec<Key>,
    keyboard: imp::Keyboard,
    held_buttons: Vec<Button>,
    /// The device's own mouse and keyboard are ignored.
    blocking: bool,
    generation: Option<crate::permissions::Generation>,
    lease: Option<crate::permissions::WorkerLease>,
}

const MAX_TYPE_TEXT_CHARS: usize = 2_000;
/// Clamp scroll delta to prevent runaway scrolling from a malformed payload.
const MAX_SCROLL_NOTCHES: i32 = 20;
/// Milliseconds X11 holds back each mouse button event, wheel notches included, while
/// the session waits. Just enough to tell a press from its release by time.
const X11_BUTTON_DELAY_MS: u32 = 1;

/// Show a message from the dashboard on the device.
pub fn notify(title: &str, message: &str) {
    imp::notify(title, message);
}

fn release_held<T: Copy, E>(held: &mut Vec<T>, mut release: impl FnMut(T) -> Result<(), E>) {
    held.retain(|item| release(*item).is_err());
}
impl InputController {
    /// Initialise the Enigo input backend.
    pub fn new() -> Result<Self> {
        let settings = Settings {
            linux_delay: X11_BUTTON_DELAY_MS,
            ..Settings::default()
        };
        let enigo = Enigo::new(&settings).context("Failed to initialise Enigo input controller")?;
        Ok(Self {
            enigo,
            held_keys: Vec::new(),
            keyboard: imp::Keyboard::default(),
            held_buttons: Vec::new(),
            blocking: false,
            generation: None,
            lease: None,
        })
    }

    /// Lifecycle cleanup must bypass authorization: revoked input still needs
    /// release events. Keep failed releases tracked for a later retry.
    pub fn release_all(&mut self) {
        release_held(&mut self.held_keys, |key| {
            self.enigo.key(key, Direction::Release)
        });
        self.keyboard.release_all(&mut self.enigo);
        release_held(&mut self.held_buttons, |button| {
            self.enigo.button(button, Direction::Release)
        });
        self.blocking = self.blocking && imp::block_local_input(false).is_err();
        self.generation = None;
        if self.is_idle() {
            self.lease = None;
        }
    }
    /// Nothing is held or blocked on the device.
    pub fn is_idle(&self) -> bool {
        self.held_keys.is_empty()
            && self.keyboard.is_idle()
            && self.held_buttons.is_empty()
            && !self.blocking
    }
    /// A mouse button is held, so every move on the way matters.
    #[cfg(windows)]
    pub fn is_dragging(&self) -> bool {
        !self.held_buttons.is_empty()
    }
    pub fn cleanup_revoked(&mut self) {
        if self.generation.is_some_and(|g| !g.valid())
            || self.generation.is_none() && !self.is_idle()
        {
            self.release_all();
        }
    }

    fn move_absolute(&mut self, x: i32, y: i32) -> Result<()> {
        imp::move_absolute(&mut self.enigo, x, y)
    }
    /// Parse control JSON, validate permissions/geometry, then inject input.
    pub fn handle_command(&mut self, json: &str) -> Result<()> {
        self.handle(serde_json::from_str(json)?)
    }

    /// [`Self::handle_command`] for a command that is already parsed.
    pub fn handle(&mut self, mut val: serde_json::Value) -> Result<()> {
        anyhow::ensure!(
            crate::permissions::allowed(crate::permissions::Module::RemoteInput),
            "remote input not locally authorized"
        );
        self.cleanup_revoked();
        let generation = if val["__module_generation"].is_null() {
            crate::permissions::Generation::capture(crate::permissions::Module::RemoteInput)
        } else {
            serde_json::from_value(val["__module_generation"].clone()).ok()
        };
        anyhow::ensure!(
            generation
                .is_some_and(|g| g.module == crate::permissions::Module::RemoteInput && g.valid()),
            "stale input generation"
        );
        if self.generation != generation {
            self.release_all();
            anyhow::ensure!(self.is_idle(), "previous input releases pending");
            self.generation = generation;
            self.lease = generation.map(crate::permissions::WorkerLease::new);
        }
        // Keep selection locked through OS injection, so a switch cannot publish
        // between coordinate validation and the resulting click/drag.
        let geometry = crate::capture::geometry::selection();
        if let Err(e) = geometry.map_command(&mut val) {
            self.release_all();
            return Err(e);
        }
        let cmd: ControlCommand =
            serde_json::from_value(val).context("Invalid control command JSON")?;

        match cmd {
            // ── Mouse movement ────────────────────────────────────────────────
            ControlCommand::MouseMove { x, y } => {
                self.move_absolute(x, y).context("move_mouse failed")?;
            }

            // ── Atomic click ──────────────────────────────────────────────────
            ControlCommand::MouseClick { x, y, button } => {
                info!("→ MouseClick  x={x}  y={y}  button={button:?}");
                self.move_absolute(x, y)
                    .context("move_mouse (pre-click) failed")?;
                self.enigo
                    .button(button.into(), Direction::Click)
                    .context("button click failed")?;
            }

            ControlCommand::MouseDoubleClick { x, y, button } => {
                info!("→ MouseDoubleClick  x={x}  y={y}  button={button:?}");
                let btn: Button = button.into();
                self.move_absolute(x, y)
                    .context("move_mouse (pre-dblclick) failed")?;
                self.enigo
                    .button(btn, Direction::Click)
                    .context("double-click 1st failed")?;
                self.enigo
                    .button(btn, Direction::Click)
                    .context("double-click 2nd failed")?;
            }

            // ── Drag (split press / release) ──────────────────────────────────
            ControlCommand::MouseDown { x, y, button } => {
                info!("→ MouseDown  x={x}  y={y}  button={button:?}");
                self.move_absolute(x, y)
                    .context("move_mouse (pre-down) failed")?;
                self.enigo
                    .button(button.into(), Direction::Press)
                    .context("button press failed")?;
                let button: Button = button.into();
                if !self.held_buttons.contains(&button) {
                    self.held_buttons.push(button);
                }
            }

            ControlCommand::MouseUp { x, y, button } => {
                info!("→ MouseUp  x={x}  y={y}  button={button:?}");
                self.move_absolute(x, y)
                    .context("move_mouse (pre-up) failed")?;
                self.enigo
                    .button(button.into(), Direction::Release)
                    .context("button release failed")?;
                self.held_buttons.retain(|b| *b != button.into());
            }

            // ── Scroll ────────────────────────────────────────────────────────
            ControlCommand::MouseScroll { delta_x, delta_y } => {
                let dy = delta_y.clamp(-MAX_SCROLL_NOTCHES, MAX_SCROLL_NOTCHES);
                let dx = delta_x.clamp(-MAX_SCROLL_NOTCHES, MAX_SCROLL_NOTCHES);
                if dy != 0 {
                    self.enigo
                        .scroll(dy, Axis::Vertical)
                        .context("scroll vertical failed")?;
                }
                if dx != 0 {
                    self.enigo
                        .scroll(dx, Axis::Horizontal)
                        .context("scroll horizontal failed")?;
                }
            }

            // ── Text entry ────────────────────────────────────────────────────
            ControlCommand::TypeText { text } => {
                if text.is_empty() {
                    return Ok(());
                }
                let chars = text.chars().count();
                if chars > MAX_TYPE_TEXT_CHARS {
                    warn!("Ignoring TypeText: too long ({} chars)", chars);
                    return Ok(());
                }
                info!("→ TypeText  len={}", chars);
                imp::type_text(&mut self.enigo, &text)?;
            }

            // ── Special keys ──────────────────────────────────────────────────
            // Keys are never logged: they may spell a password.
            ControlCommand::KeyPress { key } => {
                self.enigo
                    .key(special_key_to_enigo(key), Direction::Click)
                    .context("key press failed")?;
            }

            ControlCommand::KeyDown {
                key: KeyTarget::Physical(key),
                printed,
                altgr,
            } => self
                .keyboard
                .press(&mut self.enigo, key, printed, altgr)
                .context("key down failed")?,

            ControlCommand::KeyUp {
                key: KeyTarget::Physical(key),
            } => self
                .keyboard
                .release(&mut self.enigo, key)
                .context("key up failed")?,

            ControlCommand::KeyDown {
                key: KeyTarget::Special(key),
                ..
            } => {
                let key = special_key_to_enigo(key);
                self.enigo
                    .key(key, Direction::Press)
                    .context("key down failed")?;
                if !self.held_keys.contains(&key) {
                    self.held_keys.push(key);
                }
            }

            ControlCommand::KeyUp {
                key: KeyTarget::Special(key),
            } => {
                let key = special_key_to_enigo(key);
                self.enigo
                    .key(key, Direction::Release)
                    .context("key up failed")?;
                self.held_keys.retain(|k| *k != key);
            }

            // ── Character key press (respects held modifiers) ─────────────────
            ControlCommand::KeyChar { character } => {
                self.enigo
                    .key(Key::Unicode(character), Direction::Click)
                    .context("key char failed")?;
            }

            ControlCommand::CtrlAltDel => {
                let keys = [Key::Control, Key::Alt, Key::Delete];
                for key in keys {
                    self.enigo.key(key, Direction::Press)?;
                }
                for key in keys.into_iter().rev() {
                    self.enigo.key(key, Direction::Release)?;
                }
            }

            ControlCommand::BlockInput { enabled } => {
                imp::block_local_input(enabled)?;
                self.blocking = enabled;
                info!("Local mouse and keyboard blocked: {enabled}");
            }

            // ── Notifications ─────────────────────────────────────────────────
            ControlCommand::Notify { title, message } => notify(&title, &message),
        }

        crate::capture::screen::note_remote_input();
        Ok(())
    }
}

impl Drop for InputController {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::release_held;
    #[test]
    fn lifecycle_release_retries_failed_os_events() {
        let mut held = vec![1, 2];
        let mut releases = vec![];
        release_held(&mut held, |key| {
            releases.push(key);
            if key == 2 {
                Err(())
            } else {
                Ok(())
            }
        });
        assert_eq!(releases, vec![1, 2]);
        assert_eq!(held, vec![2]);
        release_held(&mut held, |_| Ok::<_, ()>(()));
        assert!(held.is_empty());
    }
}
