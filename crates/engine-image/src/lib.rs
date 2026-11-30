//! # engine-image
//!
//! EngineOS image management:
//!
//! * [`manifest`] - bundle manifest (`image.json`) + verification,
//! * [`download`] - bundle downloader with mirror fallback and integrity
//!   checks,
//! * [`bundle`] - `.tar.gz` extraction, `SHA256SUMS` verification, per
//!   instance data template,
//! * [`iso`] - a minimal ISO 9660 reader (stock Android-x86 ISOs can be
//!   inspected without mounting/root).

pub mod bundle;
pub mod download;
pub mod iso;
pub mod manifest;

pub use bundle::{extract_bundle, verify_sums};
pub use download::{catalog, download, BundleSource, Download};
pub use iso::IsoReader;
pub use manifest::{EngineImage, EngineImageManifest, ImageFiles};
