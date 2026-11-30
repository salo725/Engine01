//! Flat guest physical memory.
//!
//! Guest RAM lives in (at most) two host buffers: one below the PCI hole and
//! one above 4 GiB, mirroring a standard PC layout. The VBE framebuffer is
//! carved out of the top of low RAM, so guest pixel writes are plain memory
//! writes - no hypervisor exits on the display path. The host renderer reads
//! the same pages directly, which keeps display latency at zero-copy cost.
//!
//! KVM maps these buffers into the VM while our device threads also touch
//! them; this is the standard VMM shared-memory model (coherent on x86).

use crate::consts::{MEM_4G, PCI_HOLE_START, VRAM_SIZE};
use crate::error::{CoreError, Result};
use std::sync::atomic::{AtomicU64, Ordering};

/// One entry of the E820 memory map.
#[derive(Debug, Clone, Copy)]
pub struct E820Entry {
    pub addr: u64,
    pub size: u64,
    pub kind: E820Kind,
}

/// E820 entry kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E820Kind {
    Usable,
    Reserved,
}

/// Flat guest memory: low RAM (0..PCI hole) + high RAM (4G..).
pub struct GuestMemory {
    low: Vec<u8>,
    high: Vec<u8>,
    low_len: u64,
    high_base: u64,
    /// Physical address of the VBE linear framebuffer.
    vram_gpa: AtomicU64,
}

impl GuestMemory {
    /// Allocate `mem_mb` MiB of guest RAM and compute the memory map.
    pub fn new(mem_mb: u64) -> Result<GuestMemory> {
        let total = mem_mb
            .checked_mul(1024 * 1024)
            .ok_or_else(|| CoreError::ImageFormat("memory size overflow".into()))?;
        let low_len = total.min(PCI_HOLE_START);
        let high_len = total - low_len;
        let low = vec![0u8; low_len as usize];
        let high = vec![0u8; high_len as usize];
        Ok(GuestMemory {
            low,
            high,
            low_len,
            high_base: MEM_4G,
            vram_gpa: AtomicU64::new(0),
        })
    }

    /// Total guest RAM in bytes.
    pub fn total(&self) -> u64 {
        self.low_len + self.high.len() as u64
    }

    /// End of the low (below-4G) region, which is also where the VRAM
    /// framebuffer lives (just below `PCI_HOLE_START` or the top of RAM).
    pub fn low_end(&self) -> u64 {
        self.low_len
    }

    /// GPA of the linear framebuffer: top of low RAM minus 16 MiB.
    pub fn vram_gpa(&self) -> u64 {
        let v = self.vram_gpa.load(Ordering::Relaxed);
        if v != 0 {
            v
        } else {
            self.low_len.saturating_sub(VRAM_SIZE)
        }
    }

    /// Compute the E820 map (also fixing the VRAM carveout position).
    pub fn build_e820(&self) -> Vec<E820Entry> {
        let vram = self.vram_gpa();
        let low_usable_end = vram;
        let mut entries = vec![
            E820Entry {
                addr: 0,
                size: crate::consts::LOW_CONVENTIONAL_END,
                kind: E820Kind::Usable,
            },
            E820Entry {
                addr: crate::consts::LOW_CONVENTIONAL_END,
                size: crate::consts::LOW_MEM_1MB - crate::consts::LOW_CONVENTIONAL_END,
                kind: E820Kind::Reserved,
            },
            E820Entry {
                addr: crate::consts::LOW_MEM_1MB,
                size: low_usable_end - crate::consts::LOW_MEM_1MB,
                kind: E820Kind::Usable,
            },
            E820Entry {
                addr: vram,
                size: VRAM_SIZE,
                kind: E820Kind::Reserved,
            },
        ];
        let after_vram = vram + VRAM_SIZE;
        if self.low_len > after_vram {
            entries.push(E820Entry {
                addr: after_vram,
                size: self.low_len - after_vram,
                kind: E820Kind::Usable,
            });
        }
        if !self.high.is_empty() {
            entries.push(E820Entry {
                addr: MEM_4G,
                size: self.high.len() as u64,
                kind: E820Kind::Usable,
            });
        }
        entries
    }

    /// Map a GPA to a host slice, if it covers `[gpa, gpa+len)`.
    fn range(&self, gpa: u64, len: usize) -> Option<&[u8]> {
        if len == 0 {
            return Some(&[]);
        }
        let end = gpa.checked_add(len as u64)?;
        if gpa < self.low_len {
            let start = gpa as usize;
            let stop = end.min(self.low_len) as usize;
            if end <= self.low_len {
                Some(&self.low[start..stop])
            } else {
                None // crosses the PCI hole
            }
        } else if gpa >= self.high_base {
            let off = (gpa - self.high_base) as usize;
            let stop = off.checked_add(len)?;
            if end - self.high_base <= self.high.len() as u64 {
                Some(&self.high[off..stop])
            } else {
                None
            }
        } else {
            None
        }
    }

    #[allow(clippy::mut_from_ref)]
    unsafe fn range_mut_unchecked(&self, gpa: u64, len: usize) -> Option<&mut [u8]> {
        // SAFETY: callers only get a slice into a buffer that never resizes
        // and is shared with KVM/the device threads under the standard VMM
        // memory-sharing model (see the module docs).
        self.range(gpa, len)
            .map(|s| unsafe { std::slice::from_raw_parts_mut(s.as_ptr() as *mut u8, s.len()) })
    }

    /// Read `len` bytes at `gpa` into `out`. Returns Ok(()) on success.
    pub fn read(&self, gpa: u64, out: &mut [u8]) -> Result<()> {
        let src = self
            .range(gpa, out.len())
            .ok_or(CoreError::BadAddress(gpa))?;
        out.copy_from_slice(src);
        Ok(())
    }

    /// Write `buf` at `gpa`.
    pub fn write(&self, gpa: u64, buf: &[u8]) -> Result<()> {
        // SAFETY: buffer never resizes; shared-memory model per module docs.
        let dst = unsafe { self.range_mut_unchecked(gpa, buf.len()) }
            .ok_or(CoreError::BadAddress(gpa))?;
        dst.copy_from_slice(buf);
        Ok(())
    }

    /// Read a plain-old-data value at `gpa`.
    pub fn read_obj<T: Pod>(&self, gpa: u64) -> Result<T> {
        let mut v = T::zeroed();
        let buf = v.as_bytes_mut();
        self.read(gpa, buf)?;
        Ok(v)
    }

    /// Write a plain-old-data value at `gpa`.
    pub fn write_obj<T: Pod>(&self, gpa: u64, val: &T) -> Result<()> {
        self.write(gpa, val.as_bytes())
    }

    /// Zero a guest region.
    pub fn zero(&self, gpa: u64, len: u64) -> Result<()> {
        let mut remaining = len;
        let mut cur = gpa;
        // Write in chunks to avoid one huge allocation.
        let chunk = [0u8; 4096];
        while remaining > 0 {
            let n = remaining.min(chunk.len() as u64) as usize;
            self.write(cur, &chunk[..n])?;
            cur += n as u64;
            remaining -= n as u64;
        }
        Ok(())
    }

    /// Copy a raw slice (used by KVM_SET_USER_MEMORY_REGION setup).
    pub fn low_buf(&self) -> &[u8] {
        &self.low
    }

    /// High buffer (RAM above 4 GiB).
    pub fn high_buf(&self) -> &[u8] {
        &self.high
    }

    /// Host slice covering the framebuffer for the renderer (read-only view).
    pub fn vram_slice(&self) -> &[u8] {
        let gpa = self.vram_gpa();
        let len = VRAM_SIZE as usize;
        // SAFETY: the backing Vec is alive as long as self, never reallocated
        // (guest memory is pre-allocated at construction), and only shared
        // with KVM and device threads via the same coherence model.
        let base = self.low.as_ptr();
        let off = gpa as usize;
        if off + len <= self.low.len() {
            unsafe { std::slice::from_raw_parts(base.add(off), len) }
        } else {
            &self.low[0..0]
        }
    }

    /// Where an initrd of `size` bytes should be placed: at the top of the
    /// first usable low RAM region, 4 KiB aligned.
    pub fn initrd_addr(&self, size: u64) -> u64 {
        let top = self.vram_gpa().min(self.low_len);
        top.saturating_sub(size) & !0xFFF
    }
}

/// Marker for plain-old-data types usable with `read_obj`/`write_obj`.
///
/// # Safety
/// Implementors must be valid for any bit pattern and have no padding.
pub unsafe trait Pod: Copy {
    fn zeroed() -> Self;
    fn as_bytes(&self) -> &[u8];
    fn as_bytes_mut(&mut self) -> &mut [u8];
}

macro_rules! impl_pod {
    ($($t:ty),*) => {$(
        unsafe impl Pod for $t {
            fn zeroed() -> Self { 0 as $t }
            fn as_bytes(&self) -> &[u8] {
                unsafe { std::slice::from_raw_parts(self as *const $t as *const u8, std::mem::size_of::<$t>()) }
            }
            fn as_bytes_mut(&mut self) -> &mut [u8] {
                unsafe { std::slice::from_raw_parts_mut(self as *mut $t as *mut u8, std::mem::size_of::<$t>()) }
            }
        }
    )*}
}

impl_pod!(u8, u16, u32, u64, i8, i16, i32, i64, usize, isize);

/// A `[repr(C)]` struct usable via `read_obj`/`write_obj`.
#[macro_export]
macro_rules! pod_struct {
    ($(#[$meta:meta])* $name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[repr(C)]
        #[derive(Debug, Clone, Copy)]
        pub struct $name {
            $(pub $field: $ty,)*
        }
        unsafe impl $crate::guestmem::Pod for $name {
            fn zeroed() -> Self { unsafe { std::mem::zeroed() } }
            fn as_bytes(&self) -> &[u8] {
                unsafe { std::slice::from_raw_parts(self as *const Self as *const u8, std::mem::size_of::<Self>()) }
            }
            fn as_bytes_mut(&mut self) -> &mut [u8] {
                unsafe { std::slice::from_raw_parts_mut(self as *mut Self as *mut u8, std::mem::size_of::<Self>()) }
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e820_layout_small() {
        let m = GuestMemory::new(2048).unwrap();
        assert_eq!(m.low_len, 2048 * 1024 * 1024);
        assert!(m.high.is_empty());
        let vram = m.vram_gpa();
        assert_eq!(vram, 2048 * 1024 * 1024 - VRAM_SIZE);
        let map = m.build_e820();
        // entries must be sorted and non-overlapping
        for w in map.windows(2) {
            assert!(w[0].addr + w[0].size <= w[1].addr, "overlap: {w:?}");
        }
        let total_usable: u64 = map
            .iter()
            .filter(|e| e.kind == E820Kind::Usable)
            .map(|e| e.size)
            .sum();
        // the low 1 MiB BIOS band (639KiB..1MiB) is also reserved
        let reserved_low = crate::consts::LOW_MEM_1MB - crate::consts::LOW_CONVENTIONAL_END;
        assert_eq!(total_usable, 2048 * 1024 * 1024 - VRAM_SIZE - reserved_low);
    }

    #[test]
    fn e820_layout_highmem() {
        let m = GuestMemory::new(4096).unwrap();
        assert_eq!(m.low_len, PCI_HOLE_START);
        assert_eq!(m.high.len() as u64, (4096 << 20) - PCI_HOLE_START);
        let map = m.build_e820();
        assert!(map.iter().any(|e| e.addr == MEM_4G));
    }

    #[test]
    fn read_write_roundtrip() {
        let m = GuestMemory::new(512).unwrap();
        m.write(0x1000, b"hello").unwrap();
        let mut out = [0u8; 5];
        m.read(0x1000, &mut out).unwrap();
        assert_eq!(&out, b"hello");
        let v: u32 = m.read_obj(0x1000).unwrap();
        assert_eq!(v, u32::from_le_bytes(*b"hell"));
        assert!(m.read(PCI_HOLE_START - 8, &mut [0u8; 16]).is_err());
        assert!(m.write(PCI_HOLE_START, &[1]).is_err());
    }
}
