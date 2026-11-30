//! # engine-bridge
//!
//! The bridge between the host engine and the Android guest:
//!
//! * [`adb`] - a compact ADB client (connect / shell / push / pull / APK
//!   install / screencap / app control / volume & keys).
//! * [`helper`] - the enginehelper binary protocol for low-latency uinput
//!   injection.
//! * [`input`] - the input router that turns keymap actions into guest
//!   events (fast path via helper, fallback via `input` command).
//! * [`stats`] - guest statistics for the UI.

pub mod adb;
pub mod helper;
pub mod input;
pub mod stats;

pub use adb::AdbClient;
pub use helper::{HelperClient, HelperEvent, HELPER_PORT};
pub use input::InputRouter;
pub use stats::{snapshot as guest_stats, GuestStats};

/// Default ADB port forwarded into the guest (host side).
pub const ADB_PORT: u16 = 5555;
