//! bzImage / boot protocol 2.06+ loader.
//!
//! Implements the 32-bit protected-mode boot path documented in
//! Documentation/x86/boot.rst: build `struct boot_params` (the zero page)
//! at 0x1000, copy the kernel payload to 0x100000, place the initrd and
//! command line, plant the protocol GDT at 0x500 (two leading nulls so
//! __BOOT_CS lands at selector 0x10 and __BOOT_DS at 0x18) and return the
//! register state the vCPU needs before its first KVM_RUN.

use crate::consts::*;
use crate::error::{CoreError, Result};
use crate::guestmem::GuestMemory;

/// Offsets inside `struct boot_params` (zero page).  Verified against
/// Documentation/x86/boot.rst (offsets are absolute within the zero page).
mod zp {
    pub const EXT_RAMDISK_IMAGE: u64 = 0x200;
    pub const EXT_RAMDISK_SIZE: u64 = 0x204;
    pub const E820_MAP: u64 = 0x2D0;
    pub const E820_MAX_ENTRIES: usize = 128;
}

/// Offsets inside `struct screen_info` (include/uapi/linux/screen_info.h).
mod si {
    pub const ORIG_VIDEO_ISVGA: u64 = 0x0F;
    pub const LFB_WIDTH: u64 = 0x12;
    pub const LFB_HEIGHT: u64 = 0x14;
    pub const LFB_DEPTH: u64 = 0x16;
    pub const LFB_BASE: u64 = 0x18;
    pub const LFB_SIZE: u64 = 0x1C;
    pub const LFB_LINELENGTH: u64 = 0x24;
    pub const RED_SIZE: u64 = 0x26;
    pub const RED_POS: u64 = 0x27;
    pub const GREEN_SIZE: u64 = 0x28;
    pub const GREEN_POS: u64 = 0x29;
    pub const BLUE_SIZE: u64 = 0x2A;
    pub const BLUE_POS: u64 = 0x2B;
    pub const VESA_ATTRIBUTES: u64 = 0x34;
    pub const CAPABILITIES: u64 = 0x36;
}

/// `VGA_MODE_TYPE`/`VIDEO_TYPE_VLFB` - VESA linear framebuffer.
const VIDEO_TYPE_VLFB: u8 = 0x23;
/// `VIDEO_CAPABILITY_SKIP_QUIRKS`.
const VIDEO_CAPABILITY_SKIP_QUIRKS: u32 = 1;

/// loadflags: LOADED_HIGH | CAN_USE_HEAP.
const LOADFLAGS_LOADED_HIGH: u8 = 0x01;
const LOADFLAGS_CAN_USE_HEAP: u8 = 0x80;

/// Unknown bootloader type.
const TYPE_OF_LOADER_UNKNOWN: u8 = 0xFF;

/// One E820 entry is exactly 20 packed bytes in the zero page: the kernel's
/// `struct boot_e820_entry` is `__attribute__((packed))` (u64 addr, u64 size,
/// u32 type). A naturally-aligned Rust struct (24 bytes with tail padding)
/// silently misaligns every entry after the first, which the guest reads as a
/// garbage map - the kernel then sees no RAM above conventional memory and
/// dies during memory init ("... are not marked as E820_TYPE_RAM!").
pub const E820_ENTRY_SIZE: usize = 20;

/// E820 kinds as seen by the kernel.
pub const E820_RAM: u32 = 1;
pub const E820_RESERVED: u32 = 2;

/// A parsed bzImage.
pub struct BzImage {
    /// Full kernel payload (the protected-mode part).
    pub payload: Vec<u8>,
    /// The kernel's own setup header (file bytes 0x1F1..0x400), copied
    /// verbatim into the zero page as the boot protocol requires.
    pub header: Vec<u8>,
    /// Protocol version, e.g. 0x0213.
    pub version: u16,
    /// `code32_start` from the header (kernel entry address).
    pub code32_start: u32,
    /// Boot protocol `initrd_addr_max`.
    pub initrd_addr_max: u32,
}

impl BzImage {
    /// Parse a bzImage from a file.
    pub fn load(path: &std::path::Path) -> Result<BzImage> {
        let data = std::fs::read(path).map_err(|e| {
            CoreError::Io(std::io::Error::new(
                e.kind(),
                format!("{}: {e}", path.display()),
            ))
        })?;
        Self::from_bytes(data)
    }

    /// Parse a bzImage from memory.
    pub fn from_bytes(data: Vec<u8>) -> Result<BzImage> {
        if data.len() < 0x400 {
            return Err(CoreError::ImageFormat("kernel image too small".into()));
        }
        if &data[0x202..0x206] != b"HdrS" {
            return Err(CoreError::ImageFormat(
                "not a bzImage (missing HdrS)".into(),
            ));
        }
        let version = u16::from_le_bytes([data[0x206], data[0x207]]);
        if version < 0x0206 {
            return Err(CoreError::ImageFormat(format!(
                "boot protocol 0x{version:04x} too old (need >= 2.06)"
            )));
        }
        let setup_sects = if data[0x1F1] == 0 {
            4
        } else {
            data[0x1F1] as u64
        };
        let syssize = u32::from_le_bytes([data[0x1F4], data[0x1F5], data[0x1F6], data[0x1F7]]);
        let payload_off = (1 + setup_sects) * 512;
        let payload_len = (syssize as u64).saturating_mul(16) as usize;
        if payload_off as usize + payload_len > data.len() {
            return Err(CoreError::ImageFormat(
                "bzImage header size fields exceed file length".into(),
            ));
        }
        let code32_start = u32::from_le_bytes([data[0x214], data[0x215], data[0x216], data[0x217]]);
        let initrd_addr_max =
            u32::from_le_bytes([data[0x22C], data[0x22D], data[0x22E], data[0x22F]]);
        let payload = data[payload_off as usize..payload_off as usize + payload_len].to_vec();
        let header = data[0x1F1..0x400].to_vec();
        Ok(BzImage {
            payload,
            header,
            version,
            code32_start,
            initrd_addr_max,
        })
    }
}

/// Register state the vCPU needs for kernel entry.
#[derive(Debug, Clone, Copy)]
pub struct BootState {
    pub rip: u64,
    pub rsi: u64,
    pub gdt_base: u64,
    pub gdt_len: u16,
}

/// The screen configuration installed into the zero page.
#[derive(Debug, Clone, Copy)]
pub struct BootScreen {
    pub width: u32,
    pub height: u32,
    pub vram_gpa: u64,
}

/// Install the kernel, initrd, cmdline, E820 map, screen info and GDT into
/// guest memory; returns the vCPU entry state.
pub fn setup(
    mem: &GuestMemory,
    kernel: &BzImage,
    initrd: Option<&[u8]>,
    cmdline: &str,
    screen: BootScreen,
) -> Result<BootState> {
    if !cmdline.is_ascii() {
        return Err(CoreError::ImageFormat("cmdline must be ASCII".into()));
    }
    if cmdline.len() >= 2047 {
        return Err(CoreError::ImageFormat(
            "cmdline too long (>=2047 bytes)".into(),
        ));
    }

    // --- zero page ---------------------------------------------------------
    let mut zp = [0u8; 4096];
    // copy the kernel's own setup header (kernel-provided fields)
    zp[0x1F1..0x400].copy_from_slice(&kernel.header);

    // bootloader identity
    zp[0x210] = TYPE_OF_LOADER_UNKNOWN;
    zp[0x211] = LOADFLAGS_LOADED_HIGH | LOADFLAGS_CAN_USE_HEAP;
    zp_put_u16(&mut zp, 0x224, 0xFE00); // heap_end_ptr

    // entry point
    let entry = kernel.code32_start as u64;
    zp_put_u32(&mut zp, 0x214, kernel.code32_start);

    // initrd
    if let Some(rd) = initrd {
        let addr = mem.initrd_addr(rd.len() as u64);
        let max = if kernel.initrd_addr_max == 0 {
            0xFFFF_FFFF
        } else {
            kernel.initrd_addr_max as u64
        };
        if addr + rd.len() as u64 > max {
            return Err(CoreError::ImageFormat(
                "initrd does not fit below initrd_addr_max".into(),
            ));
        }
        mem.write(addr, rd)?;
        zp_put_u32(&mut zp, 0x218, addr as u32);
        zp_put_u32(&mut zp, 0x21C, rd.len() as u32);
        zp_put_u32(&mut zp, zp::EXT_RAMDISK_IMAGE, (addr >> 32) as u32);
        zp_put_u32(
            &mut zp,
            zp::EXT_RAMDISK_SIZE,
            ((rd.len() as u64) >> 32) as u32,
        );
    }

    // command line
    let mut cmdline_bytes = cmdline.as_bytes().to_vec();
    cmdline_bytes.push(0);
    mem.write(CMDLINE_ADDR, &cmdline_bytes)?;
    zp_put_u32(&mut zp, 0x228, CMDLINE_ADDR as u32);
    zp_put_u32(&mut zp, 0x238, cmdline_bytes.len() as u32 + 16); // cmdline_size hint

    // hardware subarchitecture: 0 = PC-compatible
    zp_put_u32(&mut zp, 0x23C, 0);

    // E820
    let entries = mem.build_e820();
    let n = entries.len().min(zp::E820_MAX_ENTRIES);
    zp[0x1E8] = n as u8;
    for (i, e) in entries.iter().take(n).enumerate() {
        // packed 20-byte stride, matching struct boot_e820_entry
        let off = zp::E820_MAP as usize + i * E820_ENTRY_SIZE;
        let kind = match e.kind {
            crate::guestmem::E820Kind::Usable => E820_RAM,
            crate::guestmem::E820Kind::Reserved => E820_RESERVED,
        };
        zp_put_u64(&mut zp, off as u64, e.addr);
        zp_put_u64(&mut zp, off as u64 + 8, e.size);
        zp_put_u32(&mut zp, off as u64 + 16, kind);
    }

    // screen_info (VESA linear framebuffer)
    zp_put_u8(&mut zp, si::ORIG_VIDEO_ISVGA, VIDEO_TYPE_VLFB);
    zp_put_u16(&mut zp, si::LFB_WIDTH, screen.width as u16);
    zp_put_u16(&mut zp, si::LFB_HEIGHT, screen.height as u16);
    zp_put_u16(&mut zp, si::LFB_DEPTH, 32);
    zp_put_u32(&mut zp, si::LFB_BASE, screen.vram_gpa as u32);
    // lfb_size is in 16 KiB units
    zp_put_u32(&mut zp, si::LFB_SIZE, (VRAM_SIZE / (16 * 1024)) as u32);
    zp_put_u16(
        &mut zp,
        si::LFB_LINELENGTH,
        (screen.width as usize * 4) as u16,
    );
    zp_put_u8(&mut zp, si::RED_SIZE, 8);
    zp_put_u8(&mut zp, si::RED_POS, 16);
    zp_put_u8(&mut zp, si::GREEN_SIZE, 8);
    zp_put_u8(&mut zp, si::GREEN_POS, 8);
    zp_put_u8(&mut zp, si::BLUE_SIZE, 8);
    zp_put_u8(&mut zp, si::BLUE_POS, 0);
    // vesa_attributes: supported | color | graphics | no windowing | LFB
    zp_put_u16(&mut zp, si::VESA_ATTRIBUTES, 0x00B9);
    zp_put_u32(&mut zp, si::CAPABILITIES, VIDEO_CAPABILITY_SKIP_QUIRKS);

    mem.write(ZERO_PAGE_ADDR, &zp)?;

    // --- kernel payload ----------------------------------------------------
    let load_at = if kernel.code32_start == 0 {
        KERNEL_LOAD_ADDR
    } else {
        kernel.code32_start as u64
    };
    mem.write(load_at, &kernel.payload)?;

    // --- GDT ---------------------------------------------------------------
    // The 32-bit boot protocol (Documentation/arch/x86/boot.rst) mandates:
    // selectors __BOOT_CS(0x10) and __BOOT_DS(0x18) must be 4G flat segments
    // and CS/DS/ES/SS must point at them - so the GDT leads with two nulls.
    let gdt: [u64; 5] = [
        0,
        0,
        0x00CF_9A00_0000_FFFF, // code32 @ 0x10 (__BOOT_CS)
        0x00CF_9300_0000_FFFF, // data32 @ 0x18 (__BOOT_DS)
        0x0000_8B00_0000_0067, // 32-bit busy TSS @ 0x20
    ];
    let mut gdt_bytes = [0u8; 40];
    for (i, e) in gdt.iter().enumerate() {
        gdt_bytes[i * 8..i * 8 + 8].copy_from_slice(&e.to_le_bytes());
    }
    mem.write(BOOT_GDT_ADDR, &gdt_bytes)?;

    // --- boot trampoline ---------------------------------------------------
    // Some nested-KVM hosts store the vCPU segments from KVM_SET_SREGS with
    // the granularity bit forced clear, capping them at 1 MiB - the kernel
    // entry at 0x100000 is unreachable under such segments. Start the vCPU
    // here instead, well inside the first 1 MiB, running a trampoline that
    // `lgdt`s the guest GDT planted above (4 GiB flat descriptors), reloads
    // every data segment from it and far-jumps to the kernel entry through
    // `__BOOT_CS`. Guest-executed segment loads update the VMCS through the
    // hardware itself, so this path works even on hosts that corrupt the
    // KVM_SET_SREGS stores.
    let gdtr_operand_off: u32 = 0x20;
    let mut t: Vec<u8> = Vec::new();
    // lgdt [gdtr]                    ; 0F 01 15 <disp32>
    t.extend_from_slice(&[0x0F, 0x01, 0x15]);
    t.extend_from_slice(&((BOOT_TRAMPOLINE_ADDR + gdtr_operand_off as u64) as u32).to_le_bytes());
    // mov ax, __BOOT_DS              ; 66 B8 18 00
    t.extend_from_slice(&[0x66, 0xB8]);
    t.extend_from_slice(&BOOT_DS_SELECTOR.to_le_bytes());
    // mov ds, ax / es / ss / fs / gs ; 8E D8 / 8E C0 / 8E D0 / 8E E0 / 8E E8
    t.extend_from_slice(&[0x8E, 0xD8, 0x8E, 0xC0, 0x8E, 0xD0, 0x8E, 0xE0, 0x8E, 0xE8]);
    // ljmp __BOOT_CS:entry           ; EA <offset32> <selector16>
    t.extend_from_slice(&[0xEA]);
    t.extend_from_slice(&(entry as u32).to_le_bytes());
    t.extend_from_slice(&BOOT_CS_SELECTOR.to_le_bytes());
    // pad to the gdtr operand, then: limit (5 entries) + base BOOT_GDT_ADDR
    while t.len() < gdtr_operand_off as usize {
        t.push(0x90);
    }
    t.extend_from_slice(&((gdt.len() * 8 - 1) as u16).to_le_bytes());
    t.extend_from_slice(&(BOOT_GDT_ADDR as u32).to_le_bytes());
    debug_assert_eq!(t.len(), 0x26);
    mem.write(BOOT_TRAMPOLINE_ADDR, &t)?;

    Ok(BootState {
        rip: BOOT_TRAMPOLINE_ADDR,
        rsi: ZERO_PAGE_ADDR,
        gdt_base: BOOT_GDT_ADDR,
        gdt_len: (gdt.len() * 8 - 1) as u16,
    })
}

fn zp_put_u8(zp: &mut [u8; 4096], off: u64, v: u8) {
    zp[off as usize] = v;
}
fn zp_put_u16(zp: &mut [u8; 4096], off: u64, v: u16) {
    zp[off as usize..off as usize + 2].copy_from_slice(&v.to_le_bytes());
}
fn zp_put_u32(zp: &mut [u8; 4096], off: u64, v: u32) {
    zp[off as usize..off as usize + 4].copy_from_slice(&v.to_le_bytes());
}
fn zp_put_u64(zp: &mut [u8; 4096], off: u64, v: u64) {
    zp[off as usize..off as usize + 8].copy_from_slice(&v.to_le_bytes());
}

/// The default EngineOS kernel command line (Android-x86 layout).
///
/// `SRC` and `DATA` are upper case on purpose: the kernel hands `key=value`
/// tokens to the ramdisk's `/init` as environment variables, and
/// `scripts/2-mount` only mounts the data partition when `$DATA` is set
/// (`blk=$(basename $DATA)`; otherwise it falls back to a tmpfs, which is
/// what made every install and save vanish on reboot). The ISO's own
/// `isolinux.cfg` passes the same upper-case names.
pub fn android_cmdline(src_dir: &str, data_dev: &str, serial: bool, quiet: bool) -> String {
    // android-x86 boots through its initrd: root=/dev/ram0 makes the
    // kernel run the ramdisk's /init, which scans block devices for
    // SRC=<dir> and mounts the system it finds there (the same contract
    // as the ISO's GRUB entry). Pointing root at the bundle disk (vda)
    // makes the kernel mount the file-holding ext4 as a rootfs, find no
    // /init, panic and reboot via the i8042 reset pulse.
    let mut s = format!(
        "root=/dev/ram0 rw androidboot.hardware=android_x86_64 SRC={src_dir} DATA={data_dev} \
         androidboot.selinux=permissive androidboot.hypervisor.gralloc=default"
    );
    if serial {
        s.push_str(" console=ttyS0");
    }
    if quiet {
        s.push_str(" quiet");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramdisk_sees_upper_case_src_and_data() {
        // the ramdisk's /scripts/2-mount keys on $DATA (upper case); a
        // lower-case token is a different variable to it and /data ends
        // up as a tmpfs
        let s = android_cmdline("/android-9.0-r2", "/dev/vdb", true, false);
        let tokens: Vec<&str> = s.split_whitespace().collect();
        assert!(tokens.contains(&"SRC=/android-9.0-r2"), "{s}");
        assert!(tokens.contains(&"DATA=/dev/vdb"), "{s}");
        assert!(!s.contains("data="), "{s}");
        assert!(s.ends_with(" console=ttyS0"), "{s}");
        let quiet = android_cmdline("/android-9.0-r2", "/dev/vdb", false, true);
        assert!(!quiet.contains("console="), "{quiet}");
        assert!(quiet.ends_with(" quiet"), "{quiet}");
    }

    fn make_bzimage() -> Vec<u8> {
        let mut img = vec![0u8; 0x8000];
        img[0x1F1] = 4; // setup_sects
        img[0x202..0x206].copy_from_slice(b"HdrS");
        img[0x206..0x208].copy_from_slice(&0x0213u16.to_le_bytes());
        // syssize: payload of 0x4000 bytes = 1024 paragraphs
        img[0x1F4..0x1F8].copy_from_slice(&1024u32.to_le_bytes());
        img[0x214..0x218].copy_from_slice(&0x100000u32.to_le_bytes());
        img[0x22C..0x230].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        img
    }

    #[test]
    fn parse_bzimage() {
        let img = BzImage::from_bytes(make_bzimage()).unwrap();
        assert_eq!(img.version, 0x0213);
        assert_eq!(img.code32_start, 0x100000);
        assert_eq!(img.payload.len(), 16 * 1024);
    }

    #[test]
    fn rejects_non_bzimage() {
        assert!(BzImage::from_bytes(vec![0u8; 0x800]).is_err());
    }

    #[test]
    fn boot_setup_installs_kernel() {
        let mem = GuestMemory::new(512).unwrap();
        let kernel = BzImage::from_bytes(make_bzimage()).unwrap();
        let initrd = vec![0xABu8; 4096];
        let st = setup(
            &mem,
            &kernel,
            Some(&initrd),
            "console=ttyS0 rdinit=/bin/sh",
            BootScreen {
                width: 1280,
                height: 720,
                vram_gpa: mem.vram_gpa(),
            },
        )
        .unwrap();
        assert_eq!(st.rip, BOOT_TRAMPOLINE_ADDR);
        assert_eq!(st.rsi, ZERO_PAGE_ADDR);
        // payload installed
        assert_eq!(mem.read_obj::<u64>(0x100000).unwrap(), 0);
        // trampoline installed: lgdt [BOOT_TRAMPOLINE_ADDR + 0x20]
        let mut t = [0u8; 0x26];
        mem.read(BOOT_TRAMPOLINE_ADDR, &mut t).unwrap();
        assert_eq!(&t[0..3], &[0x0F, 0x01, 0x15], "lgdt opcode");
        let gdtr = u32::from_le_bytes(t[3..7].try_into().unwrap());
        assert_eq!(gdtr, (BOOT_TRAMPOLINE_ADDR + 0x20) as u32);
        // ljmp __BOOT_CS:code32_start at the tail of the instruction stream
        let lj = 0x15;
        assert_eq!(t[lj], 0xEA, "ljmp opcode");
        let target = u32::from_le_bytes(t[lj + 1..lj + 5].try_into().unwrap());
        assert_eq!(target, 0x100000, "kernel entry");
        let sel = u16::from_le_bytes(t[lj + 5..lj + 7].try_into().unwrap());
        assert_eq!(sel, BOOT_CS_SELECTOR);
        // gdtr operand: limit covers the five planted entries, base = GDT
        assert_eq!(
            u16::from_le_bytes(t[0x20..0x22].try_into().unwrap()),
            st.gdt_len
        );
        assert_eq!(
            u32::from_le_bytes(t[0x22..0x26].try_into().unwrap()),
            BOOT_GDT_ADDR as u32
        );
        // nop padding between the instruction stream and the gdtr operand
        assert_eq!(&t[0x1C..0x20], &[0x90; 4]);
        // cmdline installed
        let mut cm = [0u8; 4];
        mem.read(CMDLINE_ADDR, &mut cm).unwrap();
        assert_eq!(&cm, b"cons");
        // e820 entries present, packed at the 20-byte stride of
        // struct boot_e820_entry - a 24-byte aligned stride makes every
        // entry after the first read as garbage
        let mut zp = [0u8; 4096];
        mem.read(ZERO_PAGE_ADDR, &mut zp).unwrap();
        let n = zp[0x1E8] as usize;
        assert!(n >= 3);
        let entry = |i: usize| {
            let off = zp::E820_MAP as usize + i * E820_ENTRY_SIZE;
            let addr = u64::from_le_bytes(zp[off..off + 8].try_into().unwrap());
            let size = u64::from_le_bytes(zp[off + 8..off + 16].try_into().unwrap());
            let kind = u32::from_le_bytes(zp[off + 16..off + 20].try_into().unwrap());
            (addr, size, kind)
        };
        let expected = mem.build_e820();
        for i in 0..n {
            let (a, s, k) = entry(i);
            let want = &expected[i];
            assert_eq!(a, want.addr, "e820[{i}].addr");
            assert_eq!(s, want.size, "e820[{i}].size");
            assert!(k == E820_RAM || k == E820_RESERVED, "e820[{i}].type");
            assert_eq!(
                k,
                match want.kind {
                    crate::guestmem::E820Kind::Usable => E820_RAM,
                    crate::guestmem::E820Kind::Reserved => E820_RESERVED,
                },
                "e820[{i}].type value"
            );
        }
        // ramdisk fields
        let a = u32::from_le_bytes(zp[0x218..0x21C].try_into().unwrap());
        let l = u32::from_le_bytes(zp[0x21C..0x220].try_into().unwrap());
        assert_eq!(a as u64 + l as u64, mem.vram_gpa());

        // GDT planted at the protocol selectors: two leading nulls, code
        // at 0x10 (__BOOT_CS), data at 0x18 (__BOOT_DS), TSS at 0x20 - the
        // same selectors the vCPU segment registers are loaded with (see
        // the hypervisor backends); a mismatch triple-faults the kernel.
        let gdt_sel = |sel: u16| mem.read_obj::<u64>(BOOT_GDT_ADDR + sel as u64).unwrap();
        assert_eq!(gdt_sel(0x00), 0, "entry 0 must be null");
        assert_eq!(gdt_sel(0x08), 0, "entry 1 must be null");
        let code = gdt_sel(BOOT_CS_SELECTOR);
        let data = gdt_sel(BOOT_DS_SELECTOR);
        let tss = gdt_sel(BOOT_TSS_SELECTOR);
        // access byte (bits 40..48): present, DPL 0, code/data
        assert_eq!((code >> 40) as u8, 0x9A, "code descriptor access byte");
        assert_eq!((data >> 40) as u8, 0x93, "data descriptor access byte");
        // busy 32-bit TSS (system segment)
        assert_eq!((tss >> 40) as u8, 0x8B, "TSS descriptor access byte");
        // granularity + 32-bit on the code and data descriptors
        assert_eq!((code >> 52) as u8, 0xC);
        assert_eq!((data >> 52) as u8, 0xC);
    }
}
