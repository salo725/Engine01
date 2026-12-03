//! # engine-core
//!
//! The virtualization core of Engine01, written in pure Rust with no external
//! crate dependencies on the hot path. It contains:
//!
//! * [`hypervisor`] - a thin hypervisor abstraction with a KVM backend
//!   (Linux, production) and a WHPX backend (Windows, preview).
//! * [`arch`] - x86-64 boot protocol (bzImage), firmware tables (ACPI) and
//!   initial CPU state.
//! * [`devices`] - a compact device model: PCI bus, legacy virtio transport
//!   (block + network), 16550A serial, i8042 PS/2, MC146818 RTC and a
//!   VBE/bochs-dispi linear framebuffer.
//! * [`net`] - an in-process mini-NAT: DHCP, ARP, ICMP, DNS forwarding and a
//!   small TCP proxy so the guest gets networking without root privileges.
//! * [`vm`] - machine assembly, the vCPU run loop and live metrics.
//!
//! Design goals: minimal allocations on the run loop, lock-hold times
//! measured in nanoseconds, and a single flat guest RAM buffer so vCPU exits
//! are resolved with pointer arithmetic only.

#![allow(clippy::missing_safety_doc)]

pub mod arch;
pub mod config;
pub mod consts;
pub mod devices;
pub mod error;
pub mod guestmem;
pub mod hypervisor;
pub mod net;
pub mod vm;

pub use config::VmConfig;
pub use error::{CoreError, Result};
pub use guestmem::GuestMemory;
pub use hypervisor::availability::{
    hypervisor_info, hypervisor_smoke_test, HypervisorInfo, SmokeStep,
};
pub use vm::{Machine, MachineHandle, VmStatus};
