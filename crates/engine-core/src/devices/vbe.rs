//! Bochs DISPI VBE device + a linear framebuffer carveout in guest RAM.
//!
//! Architecture choice that keeps rendering free: the 16 MiB framebuffer
//! lives inside guest RAM (e820-reserved). Guest pixel writes are plain
//! memory writes - the hypervisor never exits on the display path. The
//! host renderer reads the same pages zero-copy. The device itself only
//! implements the DISPI register file (ports 0x1CE/0x1CF) and inert VGA
//! legacy ports that early boot code may poke.

use crate::consts::{VBE_DISPI_DATA_PORT, VBE_DISPI_INDEX_PORT};
use crate::devices::PioDevice;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

// VBE DISPI register numbers
const REG_ID: u8 = 0;
const REG_XRES: u8 = 1;
const REG_YRES: u8 = 2;
const REG_BPP: u8 = 3;
const REG_ENABLE: u8 = 4;
const REG_VIRT_WIDTH: u8 = 5;
const REG_VIRT_HEIGHT: u8 = 6;
const REG_XOFF: u8 = 7;
const REG_YOFF: u8 = 8;
const REG_VRAM: u8 = 9;

// ENABLE bits
const ENABLE_BIT: u16 = 0x01;
const LFB_BIT: u16 = 0x40;

/// VBE display state shared with the renderer.
#[derive(Default)]
pub struct ScreenState {
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub bpp: AtomicU32,
    pub enabled: AtomicU32,
}

/// Bochs DISPI VBE card.
pub struct VbeCard {
    idx: u8,
    regs: [u16; 16],
    pub screen: Mutex<ScreenState>,
    /// GPAs of the VRAM BAR (the carveout base).
    pub vram_base: u64,
}

impl VbeCard {
    /// A card initialized for `width`x`height`x32 at `vram_base`.
    pub fn new(width: u32, height: u32, vram_base: u64) -> VbeCard {
        let mut regs = [0u16; 16];
        regs[REG_ID as usize] = 0xB0C5;
        regs[REG_XRES as usize] = width as u16;
        regs[REG_YRES as usize] = height as u16;
        regs[REG_BPP as usize] = 32;
        regs[REG_ENABLE as usize] = ENABLE_BIT | LFB_BIT;
        regs[REG_VIRT_WIDTH as usize] = width as u16;
        regs[REG_VIRT_HEIGHT as usize] = height as u16;
        regs[REG_VRAM as usize] = 256; // 16 MiB in 64 KiB units
        let screen = ScreenState {
            width: AtomicU32::new(width),
            height: AtomicU32::new(height),
            bpp: AtomicU32::new(32),
            enabled: AtomicU32::new(1),
        };
        VbeCard {
            idx: 0,
            regs,
            screen: Mutex::new(screen),
            vram_base,
        }
    }

    /// Current display mode for the renderer.
    pub fn mode(&self) -> (u32, u32, u32) {
        let s = self.screen.lock().unwrap();
        (
            s.width.load(Ordering::Relaxed),
            s.height.load(Ordering::Relaxed),
            s.bpp.load(Ordering::Relaxed),
        )
    }

    fn apply_mode(&mut self) {
        let w = self.regs[REG_XRES as usize] as u32;
        let h = self.regs[REG_YRES as usize] as u32;
        let bpp = self.regs[REG_BPP as usize] as u32;
        let en = self.regs[REG_ENABLE as usize];
        let s = self.screen.lock().unwrap();
        if w >= 320 && h >= 240 && bpp == 32 && en & ENABLE_BIT != 0 {
            s.width.store(w, Ordering::Relaxed);
            s.height.store(h, Ordering::Relaxed);
            s.bpp.store(bpp, Ordering::Relaxed);
            s.enabled.store(1, Ordering::Relaxed);
        } else if en & ENABLE_BIT == 0 {
            s.enabled.store(0, Ordering::Relaxed);
        }
    }
}

impl PioDevice for VbeCard {
    fn pio_read(&mut self, port: u16, _size: u8) -> u32 {
        match port {
            VBE_DISPI_INDEX_PORT => self.idx as u32,
            VBE_DISPI_DATA_PORT => self.regs[self.idx as usize % 16] as u32,
            // Inert VGA legacy registers (attr/seq/crtc/graphics/misc):
            // early boot code probes them before fbcon takes over.
            0x3C0..=0x3DF => 0,
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, _size: u8, value: u32) {
        let v = value as u16;
        match port {
            VBE_DISPI_INDEX_PORT => {
                self.idx = (v & 0x0F) as u8;
            }
            VBE_DISPI_DATA_PORT => {
                let i = self.idx as usize % 16;
                match i {
                    x if x == REG_ID as usize => {}
                    x if x == REG_ENABLE as usize => {
                        self.regs[i] = v;
                        self.apply_mode();
                    }
                    x if x == REG_XRES as usize
                        || x == REG_YRES as usize
                        || x == REG_BPP as usize
                        || x == REG_VIRT_WIDTH as usize
                        || x == REG_VIRT_HEIGHT as usize =>
                    {
                        self.regs[i] = v;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_mode() {
        let mut c = VbeCard::new(1280, 720, 0x7F000000);
        assert_eq!(c.mode(), (1280, 720, 32));
        c.pio_write(VBE_DISPI_INDEX_PORT, 2, REG_YRES as u32);
        c.pio_write(VBE_DISPI_DATA_PORT, 2, 1080);
        c.pio_write(VBE_DISPI_INDEX_PORT, 2, REG_ENABLE as u32);
        c.pio_write(VBE_DISPI_DATA_PORT, 2, ENABLE_BIT as u32 | LFB_BIT as u32);
        assert_eq!(c.mode(), (1280, 1080, 32));
    }

    #[test]
    fn vga_legacy_ports_inert() {
        let mut c = VbeCard::new(1280, 720, 0x7F000000);
        c.pio_write(0x3C2, 1, 0x03);
        assert_eq!(c.pio_read(0x3DA, 1), 0);
    }
}
