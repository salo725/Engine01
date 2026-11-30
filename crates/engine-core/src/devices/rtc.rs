//! MC146818-compatible RTC / CMOS at ports 0x70/0x71.
//!
//! Read-only wall clock in BCD plus the century register; register B
//! remembers the guest's mode (24h/BCD). Used by the kernel for early time
//! and RTC wake. NMI masking on port 0x70 bit 7 is ignored.

use crate::consts::{CMOS_ADDR_PORT, CMOS_DATA_PORT};
use crate::devices::PioDevice;

/// MC146818 RTC with host wall-clock backing.
pub struct Rtc {
    idx: u8,
    reg_b: u8,
}

impl Rtc {
    /// A fresh RTC.
    pub fn new() -> Rtc {
        Rtc {
            idx: 0,
            reg_b: 0x02,
        }
    }

    fn to_bcd(v: u32) -> u8 {
        (((v / 10) % 10) << 4 | (v % 10)) as u8
    }

    fn field(&self, reg: u8) -> u8 {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let days = secs / 86_400;
        let rem = secs % 86_400;
        // civil-from-days (Howard Hinnant's algorithm)
        let z = days as i64 + 719_468;
        let era = z.div_euclid(14_6097);
        let doe = z - era * 14_6097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = (if m <= 2 { y + 1 } else { y }) as u32;
        let bcd = self.reg_b & 0x04 == 0;
        let cvt = |v: u32| if bcd { Self::to_bcd(v) } else { v as u8 };
        match reg {
            0 => cvt((rem % 60) as u32),
            2 => cvt((rem / 60 % 60) as u32),
            4 => cvt((rem / 3600) as u32),
            6 => cvt(((days + 4) % 7) as u32 + 1), // 1970-01-01 = Thursday
            7 => cvt(d),
            8 => cvt(m),
            9 => cvt(year % 100),
            0x32 => cvt(year / 100),
            0x0A => 0x26, // 32.768 kHz, no update in progress
            0x0B => self.reg_b,
            0x0C => 0,    // no IRQ flags pending
            0x0D => 0x80, // valid RAM/CMOS
            _ => 0,
        }
    }
}

impl Default for Rtc {
    fn default() -> Self {
        Rtc::new()
    }
}

impl PioDevice for Rtc {
    fn pio_read(&mut self, port: u16, _size: u8) -> u32 {
        match port {
            CMOS_ADDR_PORT => self.idx as u32,
            CMOS_DATA_PORT => self.field(self.idx & 0x7F) as u32,
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, _size: u8, value: u32) {
        let v = value as u8;
        match port {
            CMOS_ADDR_PORT => self.idx = v & 0x7F,
            CMOS_DATA_PORT => {
                if self.idx == 0x0B {
                    self.reg_b = v;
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
    fn reads_wall_clock() {
        let mut r = Rtc::new();
        r.pio_write(CMOS_ADDR_PORT, 1, 0x00); // seconds
        let s = r.pio_read(CMOS_DATA_PORT, 1) as u8;
        let hi = s >> 4;
        let lo = s & 0xF;
        assert!(hi <= 5, "seconds tens: {hi}");
        assert!(lo <= 9);
    }

    #[test]
    fn century_register() {
        let mut r = Rtc::new();
        r.pio_write(CMOS_ADDR_PORT, 1, 0x32);
        let c = r.pio_read(CMOS_DATA_PORT, 1) as u8;
        assert_eq!(c, 0x20); // BCD 2000s
    }
}
