//! EngineOS bundle manifest (`image.json`).
//!
//! An EngineOS bundle is a directory:
//!
//! ```text
//! engineos-9.0-r2-gaming/
//! ├── image.json          this manifest
//! ├── kernel              guest bzImage (booted via the protocol loader)
//! ├── ramdisk.img         guest initrd
//! ├── disk.img            ext4 system disk: /android-9.0-r2/system.img
//! ├── data-template.img   empty ext4 copied per instance
//! └── SHA256SUMS
//! ```
//!
//! Bundles ship as `.tar.gz` releases built by the CI image pipeline from a
//! pre-built, 100% free Android-x86 base, debloated for gaming.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Manifest format version.
pub const MANIFEST_FORMAT: u32 = 1;

/// The files inside a bundle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageFiles {
    /// The ext4 system disk (guest /dev/vda).
    pub disk: String,
    /// Guest kernel (bzImage).
    pub kernel: String,
    /// Guest initrd.
    pub ramdisk: String,
    /// Empty ext4 template copied per instance (guest /dev/vdb).
    pub data_template: String,
}

/// Debloat report produced by the image pipeline.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DebloatInfo {
    /// Removed packages/apps.
    pub removed: Vec<String>,
    /// System size before, MiB.
    pub size_before_mib: f32,
    /// System size after, MiB.
    pub size_after_mib: f32,
}

/// The bundle manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineImageManifest {
    pub format: u32,
    pub name: String,
    pub version: String,
    pub android: String,
    pub base: String,
    pub kernel_cmdline: String,
    pub files: ImageFiles,
    #[serde(default)]
    pub debloat: DebloatInfo,
    pub created: String,
    /// sha256 of each file (hex, lowercase).
    #[serde(default)]
    pub sha256: BTreeMap<String, String>,
}

impl EngineImageManifest {
    /// Load from a bundle directory.
    pub fn load(dir: &Path) -> Result<EngineImageManifest, String> {
        let p = dir.join("image.json");
        let s =
            std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        let m: EngineImageManifest =
            serde_json::from_str(&s).map_err(|e| format!("bad image.json: {e}"))?;
        if m.format != MANIFEST_FORMAT {
            return Err(format!(
                "unsupported manifest format {} (want {MANIFEST_FORMAT})",
                m.format
            ));
        }
        Ok(m)
    }

    /// Absolute paths of the bootable files.
    pub fn paths(&self, dir: &Path) -> BundlePaths {
        BundlePaths {
            disk: dir.join(&self.files.disk),
            kernel: dir.join(&self.files.kernel),
            ramdisk: dir.join(&self.files.ramdisk),
            data_template: dir.join(&self.files.data_template),
        }
    }
}

/// Resolved file paths inside a bundle.
#[derive(Debug, Clone)]
pub struct BundlePaths {
    pub disk: PathBuf,
    pub kernel: PathBuf,
    pub ramdisk: PathBuf,
    pub data_template: PathBuf,
}

/// An imported, verified EngineOS bundle.
#[derive(Debug, Clone)]
pub struct EngineImage {
    pub manifest: EngineImageManifest,
    pub dir: PathBuf,
    pub paths: BundlePaths,
}

impl EngineImage {
    /// Open and verify a bundle directory.
    pub fn open(dir: &Path) -> Result<EngineImage, String> {
        let manifest = EngineImageManifest::load(dir)?;
        let paths = manifest.paths(dir);
        for (name, p) in [
            ("disk", &paths.disk),
            ("kernel", &paths.kernel),
            ("ramdisk", &paths.ramdisk),
            ("data_template", &paths.data_template),
        ] {
            if !p.exists() {
                return Err(format!("bundle file {name} missing: {}", p.display()));
            }
        }
        Ok(EngineImage {
            manifest,
            dir: dir.to_path_buf(),
            paths,
        })
    }

    /// Verify the sha256 sums recorded in the manifest (fast skip when none).
    pub fn verify(&self, progress: &mut dyn FnMut(&str, u64)) -> Result<(), String> {
        for (file, want) in &self.manifest.sha256 {
            let p = self.dir.join(file);
            if !p.exists() {
                return Err(format!("verify: {} missing", p.display()));
            }
            progress(file, p.metadata().map(|m| m.len()).unwrap_or(0));
            let got = file_sha256(&p)?;
            if got != *want {
                return Err(format!("verify: {file} sha256 mismatch (got {got})"));
            }
        }
        Ok(())
    }

    /// Total size on disk in bytes.
    pub fn total_bytes(&self) -> u64 {
        [
            &self.paths.disk,
            &self.paths.kernel,
            &self.paths.ramdisk,
            &self.paths.data_template,
        ]
        .iter()
        .filter_map(|p| p.metadata().ok())
        .map(|m| m.len())
        .sum()
    }
}

/// SHA-256 of a file, hex lowercase.
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 1 << 20];
    use std::io::Read;
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_bundle(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("kernel"), b"KERNELBLOB").unwrap();
        std::fs::write(dir.join("ramdisk.img"), b"RAMDISKBLOB").unwrap();
        std::fs::write(dir.join("disk.img"), b"DISKBLOBDISKBLOB").unwrap();
        std::fs::write(dir.join("data-template.img"), b"DATABLOB").unwrap();
        let m = EngineImageManifest {
            format: MANIFEST_FORMAT,
            name: "EngineOS 9.0-r2 Gaming".into(),
            version: "9.0-r2-gaming.1".into(),
            android: "9".into(),
            base: "android-x86 9.0-r2".into(),
            kernel_cmdline: "console=ttyS0".into(),
            files: ImageFiles {
                disk: "disk.img".into(),
                kernel: "kernel".into(),
                ramdisk: "ramdisk.img".into(),
                data_template: "data-template.img".into(),
            },
            debloat: DebloatInfo {
                removed: vec!["Email".into()],
                size_before_mib: 1900.0,
                size_after_mib: 1200.0,
            },
            created: "2026-11-30T00:00:00Z".into(),
            sha256: {
                let mut m = BTreeMap::new();
                m.insert(
                    "kernel".to_string(),
                    file_sha256(&dir.join("kernel")).unwrap(),
                );
                m
            },
        };
        std::fs::write(
            dir.join("image.json"),
            serde_json::to_string_pretty(&m).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn open_and_verify() {
        let dir = std::env::temp_dir().join(format!("engine01-img-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_bundle(&dir);
        let img = EngineImage::open(&dir).expect("open");
        assert_eq!(img.manifest.name, "EngineOS 9.0-r2 Gaming");
        img.verify(&mut |_, _| {}).expect("verify");
        // corrupt the kernel -> mismatch
        std::fs::write(dir.join("kernel"), b"TAMPERED").unwrap();
        assert!(img.verify(&mut |_, _| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
