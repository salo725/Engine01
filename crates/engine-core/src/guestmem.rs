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

/// Page-aligned, demand-zero host buffer for guest RAM.
///
/// KVM requires the userspace address of every memory slot to be
/// page-aligned (a plain `Vec<u8>` would fail KVM_SET_USER_MEMORY_REGION
/// with EINVAL). mmap/VirtualAlloc also give demand-zero pages, so untouched
/// guest RAM costs no host RSS - exactly what a low-footprint engine wants.
pub struct AlignedBuf {
    ptr: *mut u8,
    len: usize,
}

impl AlignedBuf {
    /// Allocate `len` bytes (rounded up to page size), zero-initialized.
    pub fn new(len: usize) -> Result<AlignedBuf> {
        if len == 0 {
            return Ok(AlignedBuf {
                ptr: std::ptr::NonNull::dangling().as_ptr(),
                len: 0,
            });
        }
        #[cfg(unix)]
        let ptr = unsafe {
            let p = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            if p == libc::MAP_FAILED {
                return Err(CoreError::Hypervisor(format!(
                    "guest ram allocation of {len} bytes failed"
                )));
            }
            p as *mut u8
        };
        #[cfg(windows)]
        let ptr = {
            // VirtualAlloc: page-aligned, demand-zero memory (pages are
            // only committed by writes), the same contract mmap gives on
            // unix. A heap allocation would have to be zeroed eagerly,
            // touching every page of a 2 GiB guest up front.
            winmem::alloc(len)?
        };
        Ok(AlignedBuf { ptr, len })
    }

    /// Buffer length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The buffer as a byte slice.
    pub fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: [ptr, ptr+len) is a valid mapping owned by self.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    /// The start of the mapping, for code that fills guest RAM before the
    /// vCPUs are created.
    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr
    }
}

// SAFETY: the mapping is owned exclusively by this handle and shared with KVM
// under the standard VMM memory model (see the module docs).
unsafe impl Send for AlignedBuf {}
unsafe impl Sync for AlignedBuf {}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        if self.len == 0 {
            return;
        }
        #[cfg(unix)]
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
        #[cfg(windows)]
        winmem::free(self.ptr, self.len);
    }
}

/// Page-aligned, demand-zero memory on Windows (the mmap counterpart).
#[cfg(windows)]
mod winmem {
    use std::os::raw::c_void;

    const MEM_COMMIT: u32 = 0x0000_1000;
    const MEM_RESERVE: u32 = 0x0000_2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;

    extern "system" {
        fn VirtualAlloc(
            addr: *mut c_void,
            size: usize,
            alloc_type: u32,
            protect: u32,
        ) -> *mut c_void;
        fn VirtualFree(addr: *mut c_void, size: usize, free_type: u32) -> i32;
    }

    pub(super) fn alloc(len: usize) -> crate::error::Result<*mut u8> {
        // SAFETY: FFI per memoryapi.h; a null address lets the system choose
        // the page-aligned placement.
        let p = unsafe {
            VirtualAlloc(
                std::ptr::null_mut(),
                len,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        if p.is_null() {
            return Err(crate::error::CoreError::Hypervisor(format!(
                "VirtualAlloc of {len} bytes of guest memory failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(p as *mut u8)
    }

    pub(super) fn free(ptr: *mut u8, _len: usize) {
        // SAFETY: FFI per memoryapi.h; the whole region is released in one
        // call (size must be 0 for MEM_RELEASE).
        unsafe {
            VirtualFree(ptr as *mut c_void, 0, MEM_RELEASE);
        }
    }
}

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
    low: AlignedBuf,
    high: AlignedBuf,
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
        let low = AlignedBuf::new(low_len as usize)?;
        let high = AlignedBuf::new(high_len as usize)?;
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
        if !self.high_buf().is_empty() {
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
        let low = self.low.as_slice();
        let high = self.high.as_slice();
        if gpa < self.low_len {
            let start = gpa as usize;
            let stop = end.min(self.low_len) as usize;
            if end <= self.low_len {
                low.get(start..stop)
            } else {
                None // crosses the PCI hole
            }
        } else if gpa >= self.high_base {
            let off = (gpa - self.high_base) as usize;
            let stop = off.checked_add(len)?;
            if end - self.high_base <= high.len() as u64 {
                high.get(off..stop)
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

    /// The low buffer (KVM memory slot 0).
    pub fn low_buf(&self) -> &[u8] {
        self.low.as_slice()
    }

    /// High buffer (RAM above 4 GiB).
    pub fn high_buf(&self) -> &[u8] {
        self.high.as_slice()
    }

    /// Host slice covering the framebuffer for the renderer (read-only view).
    pub fn vram_slice(&self) -> &[u8] {
        let gpa = self.vram_gpa();
        let len = VRAM_SIZE as usize;
        // SAFETY: the backing Vec is alive as long as self, never reallocated
        // (guest memory is pre-allocated at construction), and only shared
        // with KVM and device threads via the same coherence model.
        let low = self.low.as_slice();
        let base = low.as_ptr();
        let off = gpa as usize;
        if off + len <= low.len() {
            unsafe { std::slice::from_raw_parts(base.add(off), len) }
        } else {
            &low[0..0]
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
