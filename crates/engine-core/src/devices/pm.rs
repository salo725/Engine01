//! ACPI power-management device: PM1a event/control block, PM timer and
//! the SMI command port that switches the machine into ACPI mode.
//!
//! The guest writes `SLP_TYP | SLP_EN` to PM1a_CNT to power off; the
//! machine watches for that and shuts the VM down cleanly. The PM timer
//! runs at 3.579545 MHz and gives the kernel a stable, TSC-independent
//! clocksource.

use crate::consts::{PM1A_CNT_PORT, PM_TIMER_PORT, SMI_CMD_PORT};
use crate::devices::PioDevice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// `SLP_EN` bit in the PM1a control register.
const SLP_EN: u16 = 1 << 13;

/// `SCI_EN` bit in the PM1a control register. Hardware-owned: set when the
/// machine enters ACPI mode (ACPI_ENABLE written to the SMI command port),
/// cleared on ACPI_DISABLE. The OS never writes it directly - the kernel's
/// `acpi_enable()` polls it after the SMI write and aborts ACPI mode with
/// "Hardware did not enter ACPI mode" when it never sets.
const SCI_EN: u16 = 1;

/// ACPI PM registers.
pub struct AcpiPm {
    /// Whether the guest switched the machine to ACPI mode.
    pub acpi_enabled: Arc<AtomicBool>,
    /// Whether the guest requested power-off.
    pub poweroff: Arc<AtomicBool>,
    start: Instant,
    pm1a_cnt: u16,
}

impl AcpiPm {
    /// New PM block.
    pub fn new() -> AcpiPm {
        AcpiPm {
            acpi_enabled: Arc::new(AtomicBool::new(false)),
            poweroff: Arc::new(AtomicBool::new(false)),
            start: Instant::now(),
            pm1a_cnt: 0,
        }
    }

    fn pm_timer(&self) -> u32 {
        let ns = self.start.elapsed().as_nanos() as u64;
        // 3.579545 MHz, 24-bit wrap (FADT v1 semantics)
        ((ns * 3_579_545 / 1_000_000_000) & 0xFF_FFFF) as u32
    }
}

impl Default for AcpiPm {
    fn default() -> Self {
        AcpiPm::new()
    }
}

impl PioDevice for AcpiPm {
    fn pio_read(&mut self, port: u16, size: u8) -> u32 {
        match port {
            PM_TIMER_PORT if size >= 4 => self.pm_timer(),
            PM_TIMER_PORT => self.pm_timer() & 0xFF,
            PM1A_CNT_PORT => self.pm1a_cnt as u32,
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, _size: u8, value: u32) {
        match port {
            SMI_CMD_PORT => {
                // 0xA0 = ACPI_ENABLE, 0xA1 = ACPI_DISABLE
                if value == 0xA0 {
                    self.acpi_enabled.store(true, Ordering::Relaxed);
                    self.pm1a_cnt |= SCI_EN;
                } else if value == 0xA1 {
                    self.acpi_enabled.store(false, Ordering::Relaxed);
                    self.pm1a_cnt &= !SCI_EN;
                }
            }
            PM1A_CNT_PORT => {
                let v = value as u16;
                if v & SLP_EN != 0 {
                    self.poweroff.store(true, Ordering::Relaxed);
                }
                // SCI_EN is hardware-owned and survives OS control writes
                self.pm1a_cnt = (self.pm1a_cnt & SCI_EN) | (v & !SCI_EN);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pm_timer_runs() {
        let pm = AcpiPm::new();
        let a = pm.pm_timer();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = pm.pm_timer();
        assert!(b != a, "PM timer did not advance");
    }

    #[test]
    fn sleep_en_triggers_poweroff() {
        let mut pm = AcpiPm::new();
        pm.pio_write(PM1A_CNT_PORT, 2, (1 << 13) as u32);
        assert!(pm.poweroff.load(Ordering::Relaxed));
    }

    #[test]
    fn acpi_enable_sets_sci_en() {
        // the kernel writes ACPI_ENABLE to the SMI command port and then
        // polls PM1a_CNT bit 0; without it ACPI mode never comes up
        let mut pm = AcpiPm::new();
        assert_eq!(pm.pio_read(PM1A_CNT_PORT, 2) & 1, 0, "SCI_EN starts clear");
        pm.pio_write(SMI_CMD_PORT, 1, 0xA0);
        assert_eq!(
            pm.pio_read(PM1A_CNT_PORT, 2) & 1,
            1,
            "ACPI_ENABLE sets SCI_EN"
        );
        // and it survives an OS control write (e.g. SLP_TYP for suspend)
        pm.pio_write(PM1A_CNT_PORT, 2, 0x1C00);
        assert_eq!(
            pm.pio_read(PM1A_CNT_PORT, 2) & 1,
            1,
            "SCI_EN is hardware-owned"
        );
        pm.pio_write(SMI_CMD_PORT, 1, 0xA1);
        assert_eq!(
            pm.pio_read(PM1A_CNT_PORT, 2) & 1,
            0,
            "ACPI_DISABLE clears SCI_EN"
        );
    }
}
