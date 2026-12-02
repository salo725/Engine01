//! VM configuration: what a machine is made of.

use std::path::{Path, PathBuf};

/// A raw disk image attached as a virtio-blk device.
#[derive(Debug, Clone)]
pub struct DiskConfig {
    /// Host path to the raw image.
    pub path: PathBuf,
    /// Read-only backing file (the EngineOS base image is never written).
    pub read_only: bool,
}

/// A TCP port forward from the host into the guest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PortForward {
    /// Listen address on the host, e.g. `127.0.0.1`.
    pub host_addr: String,
    /// Port on the host to listen on.
    pub host_port: u16,
    /// Port inside the guest.
    pub guest_port: u16,
}

/// Guest screen resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenConfig {
    pub width: u32,
    pub height: u32,
}

impl Default for ScreenConfig {
    fn default() -> Self {
        ScreenConfig {
            width: 1280,
            height: 720,
        }
    }
}

/// Transport for the enginehelper input route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum HelperTransport {
    /// No helper route: the caller owns input itself (the engine-ui
    /// runtime drives its own InputRouter).
    Off,
    /// A second 16550 UART (COM2, 0x2f8, IRQ 3, PNP0501 in the DSDT).
    /// Works with zero guest kernel-module dependencies - the 8250
    /// driver and the PNP0501 binding are built into every kernel
    /// (the android-x86 9.0-r2 image ships no virtio_net at all, so
    /// TCP through the mini-NAT has no path there).
    #[default]
    Serial,
    /// A TCP listener inside the Machine (port scan from 55551); the
    /// guest helper connects to 10.0.2.2 through the mini-NAT - needs
    /// guest networking.
    Tcp,
}

/// Virtual machine configuration.
#[derive(Debug, Clone)]
pub struct VmConfig {
    /// Virtual CPU count (1..=8).
    pub vcpu_count: u32,
    /// Guest RAM in MiB (512..=8192).
    pub mem_mb: u64,
    /// Path to the guest kernel (bzImage).
    pub kernel_path: PathBuf,
    /// Path to the initial ramdisk (optional).
    pub initrd_path: Option<PathBuf>,
    /// Kernel command line.
    pub cmdline: String,
    /// Disk images, in order (virtio-blk).
    pub disks: Vec<DiskConfig>,
    /// Enable the virtio-net NIC with in-process NAT.
    pub nic_enabled: bool,
    /// Guest-visible MAC address.
    pub mac: [u8; 6],
    /// Host-to-guest TCP forwards.
    pub port_forwards: Vec<PortForward>,
    /// Guest screen resolution (VBE linear framebuffer).
    pub screen: ScreenConfig,
    /// Enable the PS/2 keyboard/mouse controller.
    pub ps2_enabled: bool,
    /// The enginehelper input route's transport. Serial (a second
    /// UART the guest kernel discovers from the DSDT, no modules
    /// needed) is the default; the engine-ui runtime sets Off (it
    /// drives input itself) and the TCP variant exists for callers
    /// with working guest networking.
    pub helper_transport: HelperTransport,
}

impl Default for VmConfig {
    fn default() -> Self {
        VmConfig {
            vcpu_count: 2,
            mem_mb: 2048,
            kernel_path: PathBuf::new(),
            initrd_path: None,
            cmdline: String::new(),
            disks: Vec::new(),
            nic_enabled: true,
            mac: crate::consts::DEFAULT_GUEST_MAC,
            port_forwards: Vec::new(),
            screen: ScreenConfig::default(),
            ps2_enabled: true,
            helper_transport: HelperTransport::default(),
        }
    }
}

impl VmConfig {
    /// Sanity-check the configuration.
    pub fn validate(&self) -> crate::Result<()> {
        if self.vcpu_count == 0 || self.vcpu_count > 8 {
            return Err(crate::CoreError::ImageFormat(format!(
                "vcpu_count must be 1..=8, got {}",
                self.vcpu_count
            )));
        }
        if self.mem_mb < 512 || self.mem_mb > 8192 {
            return Err(crate::CoreError::ImageFormat(format!(
                "mem_mb must be 512..=8192, got {}",
                self.mem_mb
            )));
        }
        if self.disks.is_empty() {
            return Err(crate::CoreError::ImageFormat(
                "at least one disk image is required".into(),
            ));
        }
        if self.screen.width < 640 || self.screen.height < 480 {
            return Err(crate::CoreError::ImageFormat(format!(
                "screen resolution must be at least 640x480, got {}x{}",
                self.screen.width, self.screen.height
            )));
        }
        if !Path::new(&self.kernel_path).exists() {
            return Err(crate::CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("kernel not found: {}", self.kernel_path.display()),
            )));
        }
        for d in &self.disks {
            if !Path::new(&d.path).exists() {
                return Err(crate::CoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("disk not found: {}", d.path.display()),
                )));
            }
        }
        Ok(())
    }
}
