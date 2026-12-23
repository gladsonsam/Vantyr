//! `#[tauri::command]` handlers, registered in [`super::run_tauri`].
//!
//! A plain `fn` runs on the window's own thread, so one that hashes, waits or touches the
//! disk is marked `(async)`, which moves it to a worker and keeps the window responsive.

pub mod auth;
pub mod config;
pub mod enrollment;
pub mod logs;
pub mod update;
pub mod window;
