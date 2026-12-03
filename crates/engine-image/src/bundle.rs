//! Bundle extraction: `.tar.gz` -> bundle directory, plus verification of
//! the embedded `SHA256SUMS`.

use crate::manifest::EngineImage;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Extract `archive` (a `.tar.gz`) into `dest_dir`; returns the bundle dir
/// (the single top-level directory inside the archive, or `dest_dir`).
pub fn extract_bundle(archive: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let gz = flate2::read::GzDecoder::new(f);
    let mut tar = tar::Archive::new(gz);
    tar.set_overwrite(false);
    tar.unpack(dest_dir).map_err(|e| format!("extract: {e}"))?;

    // expect a single top-level directory
    let mut top: Option<PathBuf> = None;
    for e in std::fs::read_dir(dest_dir).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_dir() {
            if top.is_some() {
                top = None;
                break;
            }
            top = Some(p);
        }
    }
    let bundle_dir = match top {
        Some(d) if d.join("image.json").exists() => d,
        _ if dest_dir.join("image.json").exists() => dest_dir.to_path_buf(),
        _ => return Err("no image.json found after extraction".into()),
    };
    let _ = EngineImage::open(&bundle_dir)?;
    Ok(bundle_dir)
}

/// Verify the `SHA256SUMS` file inside a bundle directory.
pub fn verify_sums(bundle_dir: &Path) -> Result<(), String> {
    let sums = bundle_dir.join("SHA256SUMS");
    let content = match std::fs::read_to_string(&sums) {
        Ok(c) => c,
        Err(_) => return Ok(()), // no sums file -> nothing to check
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (want, name) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("bad SHA256SUMS line: {line}"))?;
        let p = bundle_dir.join(name.trim());
        if !p.exists() {
            return Err(format!("SHA256SUMS: {name} missing"));
        }
        let got = crate::manifest::file_sha256(&p)?;
        if got != want.trim().to_ascii_lowercase() {
            return Err(format!("SHA256SUMS: {name} mismatch"));
        }
    }
    Ok(())
}

/// Copy the data template into an instance directory (first boot) and
/// sparse-extend it to `data_mb` MiB. The copy is instant (the template
/// is small); the extension is sparse - only written blocks occupy host
/// space - and the guest's first-boot script grows the ext4 fs onto it
/// (`resize2fs /dev/vdb`, idempotent). A `data_mb` of 0 keeps the
/// template's size.
pub fn instantiate_data_template(
    bundle: &EngineImage,
    instance_data: &Path,
    data_mb: u64,
) -> Result<PathBuf, String> {
    if instance_data.exists() {
        return Ok(instance_data.to_path_buf());
    }
    std::fs::copy(&bundle.paths.data_template, instance_data)
        .map_err(|e| format!("copy data template: {e}"))?;
    if data_mb > 0 {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(instance_data)
            .map_err(|e| format!("open data disk: {e}"))?;
        f.set_len(data_mb * 1024 * 1024)
            .map_err(|e| format!("extend data disk: {e}"))?;
    }
    Ok(instance_data.to_path_buf())
}

/// Read a small text file from a bundle (used by the UI to show notes).
pub fn read_text(path: &Path) -> String {
    let mut s = String::new();
    if let Ok(mut f) = std::fs::File::open(path) {
        let _ = f.read_to_string(&mut s);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{DebloatInfo, EngineImageManifest, ImageFiles};
    use std::collections::BTreeMap;

    fn write_bundle_tar(dir: &Path) -> PathBuf {
        // build a bundle dir, tar.gz it, return the archive path
        let bundle = dir.join("engineos-test");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("kernel"), b"KERNELBLOB").unwrap();
        std::fs::write(bundle.join("ramdisk.img"), b"RAMDISKBLOB").unwrap();
        std::fs::write(bundle.join("disk.img"), b"DISKBLOB").unwrap();
        std::fs::write(bundle.join("data-template.img"), b"DATABLOB").unwrap();
        let m = EngineImageManifest {
            format: crate::manifest::MANIFEST_FORMAT,
            name: "test".into(),
            version: "1".into(),
            android: "9".into(),
            base: "test-base".into(),
            kernel_cmdline: "console=ttyS0".into(),
            files: ImageFiles {
                disk: "disk.img".into(),
                kernel: "kernel".into(),
                ramdisk: "ramdisk.img".into(),
                data_template: "data-template.img".into(),
            },
            debloat: DebloatInfo::default(),
            created: "2026-11-30".into(),
            sha256: BTreeMap::new(),
        };
        std::fs::write(
            bundle.join("image.json"),
            serde_json::to_string_pretty(&m).unwrap(),
        )
        .unwrap();

        let sums = [
            format!(
                "{}  kernel",
                crate::manifest::file_sha256(&bundle.join("kernel")).unwrap()
            ),
            format!(
                "{}  disk.img",
                crate::manifest::file_sha256(&bundle.join("disk.img")).unwrap()
            ),
        ]
        .join("\n");
        std::fs::write(bundle.join("SHA256SUMS"), sums).unwrap();

        let tar_path = dir.join("bundle.tar.gz");
        let f = std::fs::File::create(&tar_path).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        tar.append_dir_all("engineos-test", &bundle).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        tar_path
    }

    #[test]
    fn extract_and_verify() {
        let dir = std::env::temp_dir().join(format!("engine01-tar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = write_bundle_tar(&dir);
        let out = dir.join("out");
        let bundle_dir = extract_bundle(&archive, &out).expect("extract");
        assert!(bundle_dir.join("image.json").exists());
        verify_sums(&bundle_dir).expect("verify sums");
        let _img = EngineImage::open(&bundle_dir).expect("open");
        // tamper + fail
        std::fs::write(bundle_dir.join("kernel"), b"EVIIL").unwrap();
        assert!(verify_sums(&bundle_dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
