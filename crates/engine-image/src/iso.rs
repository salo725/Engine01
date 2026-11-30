//! Minimal ISO 9660 reader - just enough to list and extract files from an
//! Android-x86 ISO without mounting or root. Supports plain (non-Rock Ridge)
//! paths; names are matched case-insensitively with and without the `;1`
//! version suffix.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const SECTOR: u64 = 2048;
const PVD_SECTOR: u64 = 16;

/// An open ISO image.
pub struct IsoReader<F> {
    file: F,
    root_extent: u32,
    root_size: u32,
}

/// One directory entry.
#[derive(Debug, Clone)]
pub struct IsoEntry {
    /// Full path, e.g. `/boot/vmlinuz`.
    pub path: String,
    /// Byte length.
    pub size: u32,
    /// Whether this is a directory.
    pub is_dir: bool,
    /// Extent LBA (data files).
    pub extent: u32,
}

#[derive(Debug)]
struct RawRecord {
    lba: u32,
    size: u32,
    flags: u8,
    name: String,
}

impl<F: Read + Seek> IsoReader<F> {
    /// Open and parse the primary volume descriptor.
    pub fn open(mut file: F) -> Result<IsoReader<F>, String> {
        let mut pvd = [0u8; SECTOR as usize];
        let mut sector = PVD_SECTOR;
        loop {
            file.seek(SeekFrom::Start(sector * SECTOR))
                .map_err(|e| e.to_string())?;
            file.read_exact(&mut pvd).map_err(|e| e.to_string())?;
            if &pvd[1..6] != b"CD001" {
                return Err("not an ISO 9660 image".into());
            }
            match pvd[0] {
                1 => break, // primary volume descriptor
                255 => return Err("ISO has no primary volume descriptor".into()),
                _ => sector += 1,
            }
        }
        // root directory record at PVD offset 156 (34 bytes)
        let rec = &pvd[156..190];
        let lba = u32::from_le_bytes(rec[2..6].try_into().unwrap());
        let size = u32::from_le_bytes(rec[10..14].try_into().unwrap());
        Ok(IsoReader {
            file,
            root_extent: lba,
            root_size: size,
        })
    }

    fn read_records(&mut self, lba: u32, size: u32) -> Result<Vec<RawRecord>, String> {
        let mut buf = vec![0u8; size as usize];
        self.file
            .seek(SeekFrom::Start(lba as u64 * SECTOR))
            .map_err(|e| e.to_string())?;
        self.file.read_exact(&mut buf).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut off = 0usize;
        while off + 1 < buf.len() {
            let rec_len = buf[off] as usize;
            if rec_len == 0 {
                // records do not cross sector boundaries
                off = (off / SECTOR as usize + 1) * SECTOR as usize;
                if off >= buf.len() {
                    break;
                }
                continue;
            }
            if off + rec_len > buf.len() {
                break;
            }
            let rec = &buf[off..off + rec_len];
            off += rec_len;
            let lba = u32::from_le_bytes(rec[2..6].try_into().unwrap_or([0; 4]));
            let size = u32::from_le_bytes(rec[10..14].try_into().unwrap_or([0; 4]));
            let flags = rec[25];
            let name_len = rec[32] as usize;
            if name_len == 0 || 33 + name_len > rec.len() {
                continue;
            }
            let raw = &rec[33..33 + name_len];
            if raw == b"\0" || raw == b"\x01" {
                continue; // self / parent
            }
            let mut name = String::from_utf8_lossy(raw).into_owned();
            if let Some(pos) = name.find(';') {
                name.truncate(pos);
            }
            if !name.is_empty() {
                out.push(RawRecord {
                    lba,
                    size,
                    flags,
                    name,
                });
            }
        }
        Ok(out)
    }

    /// List the whole tree (bounded depth).
    pub fn walk(&mut self) -> Result<Vec<IsoEntry>, String> {
        let mut out = Vec::new();
        let (rl, rs) = (self.root_extent, self.root_size);
        self.walk_dir(rl, rs, "", 0, &mut out)?;
        Ok(out)
    }

    fn walk_dir(
        &mut self,
        lba: u32,
        size: u32,
        prefix: &str,
        depth: usize,
        out: &mut Vec<IsoEntry>,
    ) -> Result<(), String> {
        if depth > 8 {
            return Ok(());
        }
        for rec in self.read_records(lba, size)? {
            let is_dir = rec.flags & 2 != 0;
            let path = format!("{prefix}/{}", rec.name);
            out.push(IsoEntry {
                path: path.clone(),
                size: rec.size,
                is_dir,
                extent: rec.lba,
            });
            if is_dir {
                self.walk_dir(rec.lba, rec.size, &path, depth + 1, out)?;
            }
        }
        Ok(())
    }

    /// Find the first entry whose path ends with `needle` (case-insensitive).
    pub fn find(&mut self, needle: &str) -> Result<Option<IsoEntry>, String> {
        let n = needle.to_ascii_lowercase();
        Ok(self
            .walk()?
            .into_iter()
            .find(|e| !e.is_dir && e.path.to_ascii_lowercase().ends_with(&n)))
    }

    /// Read a file by entry.
    pub fn read_file(&mut self, entry: &IsoEntry) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; entry.size as usize];
        self.file
            .seek(SeekFrom::Start(entry.extent as u64 * SECTOR))
            .map_err(|e| e.to_string())?;
        self.file.read_exact(&mut buf).map_err(|e| e.to_string())?;
        Ok(buf)
    }
}

/// Extract a file from an ISO on disk by path suffix.
pub fn extract_file(iso: &Path, needle: &str) -> Result<Vec<u8>, String> {
    let f = std::fs::File::open(iso).map_err(|e| e.to_string())?;
    let mut reader = IsoReader::open(f)?;
    let entry = reader
        .find(needle)?
        .ok_or_else(|| format!("{needle} not found in {}", iso.display()))?;
    reader.read_file(&entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a tiny in-memory ISO: PVD + root dir + one file.
    fn make_iso() -> Vec<u8> {
        let mut img = vec![0u8; (SECTOR * 40) as usize];
        // file "hello.txt" at LBA 20 with content
        let content = b"hello engine";
        img[20 * SECTOR as usize..20 * SECTOR as usize + content.len()].copy_from_slice(content);
        // root directory at LBA 18: record for hello.txt
        // (record length = 33 + name_len, padded to even)
        let mut dir = [0u8; 64];
        dir[0] = 42;
        dir[2..6].copy_from_slice(&20u32.to_le_bytes()); // lba
        dir[10..14].copy_from_slice(&(content.len() as u32).to_le_bytes());
        dir[25] = 0; // file
        dir[32] = 9;
        dir[33..42].copy_from_slice(b"HELLO.TXT");
        img[18 * SECTOR as usize..18 * SECTOR as usize + dir.len()].copy_from_slice(&dir);
        // PVD
        let pvd_off = PVD_SECTOR as usize * SECTOR as usize;
        img[pvd_off] = 1;
        img[pvd_off + 1..pvd_off + 6].copy_from_slice(b"CD001");
        // root record: lba 18, size 2048
        let root = &mut img[pvd_off + 156..pvd_off + 190];
        root[0] = 34;
        root[2..6].copy_from_slice(&18u32.to_le_bytes());
        root[10..14].copy_from_slice(&(SECTOR as u32).to_le_bytes());
        root[25] = 2; // dir
        root[32] = 1;
        root[33] = 0;
        img
    }

    #[test]
    fn reads_iso() {
        let iso = make_iso();
        let mut r = IsoReader::open(std::io::Cursor::new(&iso)).unwrap();
        let entry = r.find("hello.txt").unwrap().expect("found");
        assert_eq!(entry.size as usize, b"hello engine".len());
        let data = r.read_file(&entry).unwrap();
        assert_eq!(data, b"hello engine");
    }
}
