//! Glimmer's native interface, drawn by our own kernel.
//!
//! `no_std` + `alloc`, no dependencies, integer math only. The kernel gives
//! it a framebuffer-sized back buffer and input events; it gives back the
//! region of the screen that changed.
//!
//! - [`canvas`]: anti-aliased shapes, blending, blits, clipping
//! - [`font`], [`icons`]: Inter and Source Serif 4 text, Lucide icons
//! - [`wm`]: compositor and window manager (z-order, focus, drag, modal sheets, pointer)
//! - [`input`]: event types and PS/2 keyboard/mouse decoders
//! - [`ui`]: Glimmer controls (pill buttons, chips, cards, fields)
//! - [`app`]: the Glimmer app itself (no login; optional passkey sync)

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod app;
pub mod canvas;
pub mod font;
pub mod icons;
pub mod input;
pub mod theme;
pub mod ui;
pub mod wm;

pub use app::{boot, Clock, Machine};
pub use app::bootlog::LogSource;
pub use app::state::{Local, Zone};
