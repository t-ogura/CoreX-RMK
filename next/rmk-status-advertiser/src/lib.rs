//! Broadcast the Prospector keyboard-status advertisement from an RMK keyboard.
//!
//! The scanner side ([prospector-zmk-module](https://github.com/t-ogura/prospector-zmk-module))
//! stays on ZMK and is not changed; this crate puts the same 26-byte
//! manufacturer-specific payload on the air from the keyboard's own BLE
//! address. See `docs/DESIGN.md` in the repository for the whole picture.
//!
//! - [`protocol`]: the wire format, frozen to match the ZMK header.
//! - [`scheduler`]: when to refresh (active/idle rates, bursts, name rotation).
//! - [`wpm`]: the typing-speed estimate, ZMK's windowed one rather than RMK's.
//! - the `rmk` feature adds the RMK-facing half: an event collector and the
//!   beacon publisher.
#![cfg_attr(not(test), no_std)]

pub mod protocol;
pub mod scheduler;
pub mod wpm;

#[cfg(feature = "rmk")]
pub mod collector;
#[cfg(feature = "rmk")]
pub use collector::{Collector, Config};
#[cfg(feature = "nrf")]
pub mod nrf;
