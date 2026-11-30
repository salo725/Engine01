//! Error type shared across the virtualization core.

use std::fmt;

/// Errors produced by engine-core.
#[derive(Debug)]
pub enum CoreError {
    /// Hypervisor (KVM / WHPX) returned an error.
    Hypervisor(String),
    /// Underlying OS I/O error.
    Io(std::io::Error),
    /// Guest image / kernel format problem.
    ImageFormat(String),
    /// Feature unsupported on this platform or configuration.
    Unsupported(String),
    /// Guest memory address out of range.
    BadAddress(u64),
    /// The virtual machine is already running / not running.
    InvalidState(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::Hypervisor(m) => write!(f, "hypervisor: {m}"),
            CoreError::Io(e) => write!(f, "io: {e}"),
            CoreError::ImageFormat(m) => write!(f, "image format: {m}"),
            CoreError::Unsupported(m) => write!(f, "unsupported: {m}"),
            CoreError::BadAddress(a) => write!(f, "guest address out of range: {a:#x}"),
            CoreError::InvalidState(m) => write!(f, "invalid state: {m}"),
        }
    }
}

impl std::error::Error for CoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CoreError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        CoreError::Io(e)
    }
}

/// Convenience result alias.
pub type Result<T> = std::result::Result<T, CoreError>;
