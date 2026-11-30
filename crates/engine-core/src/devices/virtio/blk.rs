//! virtio-blk backend: a raw disk image served with `read_at`/`write_at`
//! on the host file (no page cache churn beyond the OS's own), O(512)
//! sector semantics, flush support.

use super::{Desc, VirtioBackend, VIRTIO_ID_BLOCK};
use crate::guestmem::GuestMemory;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// feature bits
const VIRTIO_BLK_F_SEG_MAX: u32 = 1 << 2;
const VIRTIO_BLK_F_GEOMETRY: u32 = 1 << 4;
const VIRTIO_BLK_F_BLK_SIZE: u32 = 1 << 6;
const VIRTIO_BLK_F_FLUSH: u32 = 1 << 9;

// request types
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;

// status codes
const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_S_IOERR: u8 = 1;

/// Metrics for the UI gauges.
#[derive(Default)]
pub struct BlkMetrics {
    pub reads: AtomicU64,
    pub writes: AtomicU64,
    pub bytes_read: AtomicU64,
    pub bytes_written: AtomicU64,
}

/// Raw-image virtio-blk device.
pub struct Blk {
    file: HostFile,
    capacity_sectors: u32,
    read_only: bool,
    pub metrics: Arc<BlkMetrics>,
}

/// Positional host file access on both platforms (pread/pwrite semantics).
struct HostFile {
    file: std::fs::File,
}

impl HostFile {
    #[cfg(unix)]
    fn read_at(&self, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;
        self.file.read_at(buf, off)
    }
    #[cfg(windows)]
    fn read_at(&self, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
        use std::os::windows::fs::FileExt;
        self.file.seek_read(buf, off)
    }
    #[cfg(unix)]
    fn write_at(&self, buf: &[u8], off: u64) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;
        self.file.write_at(buf, off)
    }
    #[cfg(windows)]
    fn write_at(&self, buf: &[u8], off: u64) -> std::io::Result<usize> {
        use std::os::windows::fs::FileExt;
        self.file.seek_write(buf, off)
    }
    fn flush(&self) -> std::io::Result<()> {
        self.file.sync_data()
    }
}

impl Blk {
    /// Open `path` as a block device image.
    pub fn open(path: &Path, read_only: bool) -> std::io::Result<Blk> {
        let file = if read_only {
            OpenOptions::new().read(true).open(path)?
        } else {
            OpenOptions::new().read(true).write(true).open(path)?
        };
        let len = file.metadata()?.len();
        Ok(Blk {
            file: HostFile { file },
            capacity_sectors: (len / 512) as u32,
            read_only,
            metrics: Arc::new(BlkMetrics::default()),
        })
    }
}

impl VirtioBackend for Blk {
    fn device_id(&self) -> u16 {
        VIRTIO_ID_BLOCK
    }

    fn class_code(&self) -> u8 {
        0x01 // mass storage
    }

    fn host_features(&self) -> u32 {
        let mut f = VIRTIO_BLK_F_SEG_MAX | VIRTIO_BLK_F_GEOMETRY | VIRTIO_BLK_F_BLK_SIZE;
        if !self.read_only {
            f |= VIRTIO_BLK_F_FLUSH;
        }
        f
    }

    fn queue_count(&self) -> usize {
        1
    }

    fn queue_size(&self, _q: usize) -> u16 {
        128
    }

    fn config_read(&self, off: u16) -> u8 {
        // struct virtio_blk_config (legacy head):
        //   0: capacity u32, 4: size_max u32, 8: seg_max u32,
        //   12: cylinders u16, heads u8, sectors u8,
        //   16: blk_size u32, 20: sectors_max u32 (0 when unsupported)
        let word = match off & !3 {
            0 => self.capacity_sectors,
            4 => 0,                               // size_max
            8 => 2,                               // seg_max
            12 => 16u32 | (4 << 16) | (63 << 24), // cylinders|heads|sectors
            16 => 512,                            // blk_size
            _ => 0,
        };
        (word >> (8 * (off & 3))) as u8
    }

    fn config_write(&mut self, _off: u16, _value: u8) {}

    fn handle_chain(&mut self, _q: usize, descs: &[Desc], mem: &GuestMemory) -> u32 {
        if descs.len() < 2 {
            return 0;
        }
        // header: {type u32, reserved u32, sector u64} = 16 bytes
        let mut hdr = [0u8; 16];
        if descs[0].len < 16 || descs[0].write {
            return 0;
        }
        if mem.read(descs[0].addr, &mut hdr).is_err() {
            return 0;
        }
        let req_type = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let sector = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        let data = &descs[1..descs.len().saturating_sub(1).max(1)];
        let status_idx = descs.len() - 1;
        let status_desc = &descs[status_idx];
        let mut status = VIRTIO_BLK_S_OK;
        let mut written = 0u32;

        match req_type {
            VIRTIO_BLK_T_IN => {
                let mut remaining = sector * 512;
                let mut transferred: u64 = 0;
                for d in data.iter().filter(|d| d.write) {
                    let mut chunk = vec![0u8; d.len as usize];
                    match self.file.read_at(&mut chunk, remaining) {
                        Ok(n) if n == chunk.len() => {
                            if mem.write(d.addr, &chunk).is_ok() {
                                transferred += n as u64;
                                written += n as u32;
                            }
                        }
                        _ => {
                            status = VIRTIO_BLK_S_IOERR;
                        }
                    }
                    remaining += d.len as u64;
                }
                self.metrics.reads.fetch_add(1, Ordering::Relaxed);
                self.metrics
                    .bytes_read
                    .fetch_add(transferred, Ordering::Relaxed);
            }
            VIRTIO_BLK_T_OUT => {
                if self.read_only {
                    status = VIRTIO_BLK_S_IOERR;
                } else {
                    let mut off = sector * 512;
                    for d in data.iter().filter(|d| !d.write) {
                        let mut chunk = vec![0u8; d.len as usize];
                        if mem.read(d.addr, &mut chunk).is_ok() {
                            match self.file.write_at(&chunk, off) {
                                Ok(_) => written += d.len,
                                Err(_) => status = VIRTIO_BLK_S_IOERR,
                            }
                        }
                        off += d.len as u64;
                    }
                    self.metrics.writes.fetch_add(1, Ordering::Relaxed);
                    self.metrics
                        .bytes_written
                        .fetch_add(written as u64, Ordering::Relaxed);
                }
            }
            VIRTIO_BLK_T_FLUSH => {
                if !self.read_only && self.file.flush().is_err() {
                    status = VIRTIO_BLK_S_IOERR;
                }
            }
            _ => {
                status = VIRTIO_BLK_S_IOERR;
            }
        }

        if status_desc.write && status_desc.len >= 1 {
            let _ = mem.write(status_desc.addr, &[status]);
        }
        written.max(1)
    }

    fn on_reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_disk() -> (std::path::PathBuf, Vec<u8>) {
        let mut data = vec![0u8; 512 * 16];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let dir = std::env::temp_dir();
        let p = dir.join(format!("engine01-blk-test-{}.img", std::process::id()));
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(&data).unwrap();
        (p, data)
    }

    #[test]
    fn read_request_roundtrip() {
        let (p, data) = make_disk();
        let mem = GuestMemory::new(1024).unwrap();
        let mut blk = Blk::open(&p, false).unwrap();

        // request header at 0x2000_0000: type=IN(0), reserved, sector=2
        let mut hdr = [0u8; 16];
        hdr[8..16].copy_from_slice(&2u64.to_le_bytes());
        let _ = mem.write(0x2000_0000, &hdr).unwrap();
        let _ = mem.write(0x3000_0000, &data[..512]).unwrap();
        let descs = [
            Desc {
                addr: 0x2000_0000,
                len: 16,
                write: false,
            },
            Desc {
                addr: 0x3000_0000,
                len: 512,
                write: true,
            },
            Desc {
                addr: 0x3000_0200,
                len: 1,
                write: true,
            },
        ];
        let written = blk.handle_chain(0, &descs, &mem);
        assert!(written >= 512);
        // guest buffer now equals disk sector 2
        let mut got = vec![0u8; 512];
        mem.read(0x3000_0000, &mut got).unwrap();
        assert_eq!(got, data[1024..1536].to_vec());
        // status OK
        let st = mem.read_obj::<u8>(0x3000_0200).unwrap();
        assert_eq!(st, 0);
        std::fs::remove_file(&p).ok();
    }
}
