//! Application configuration: settings, instances and persistence.
//!
//! Stored as `~/.engine01/config.json` (portable across Windows/Linux;
//! `$HOME`/`%USERPROFILE%` respectively).

use engine_core::config::{DiskConfig, PortForward, ScreenConfig, VmConfig};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Network settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkCfg {
    /// In-process NAT enabled (no root needed).
    pub nat: bool,
    /// Host port forwarded to guest adbd.
    pub adb_host_port: u16,
    /// Upstream DNS server.
    pub dns: String,
    /// Extra host->guest port forwards.
    pub extra_forwards: Vec<ForwardEntry>,
}

/// One host->guest forward entry (editable in settings).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForwardEntry {
    pub host_port: u16,
    pub guest_port: u16,
}

/// Input settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputCfg {
    /// Send keyboard input to the VM while the guest screen is focused.
    pub capture_keyboard: bool,
    /// Virtual joystick deadzone (0.0..=0.6).
    pub deadzone: f32,
    /// Mouse-look sensitivity multiplier.
    pub sensitivity: f32,
}

/// Audio settings (guest-side volume; see docs for the audio roadmap).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioCfg {
    /// Guest media volume 0..15.
    pub volume: u8,
    pub mute: bool,
}

/// Shortcut settings (display-only reference).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutsCfg {
    pub fullscreen: String,
    pub pause: String,
    pub screenshot: String,
    pub open_settings: String,
}

/// One instance (an Android "device").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instance {
    pub id: String,
    pub name: String,
    /// EngineOS bundle directory.
    pub image_dir: String,
    /// Guest RAM (MiB).
    pub mem_mb: u64,
    /// Guest vCPUs.
    pub vcpus: u32,
    /// Screen resolution.
    pub screen_w: u32,
    pub screen_h: u32,
    /// Data disk size (MiB). The bundle ships a small template; first
    /// boot sparse-extends the copy to this size and the guest's
    /// first-boot script grows the fs onto it.
    #[serde(default = "default_data_mb")]
    pub data_mb: u64,
}

/// Default data disk size: 8 GiB (sparse on the host - only written
/// blocks occupy space).
pub const DEFAULT_DATA_MB: u64 = 8192;

fn default_data_mb() -> u64 {
    DEFAULT_DATA_MB
}

impl Instance {
    /// Create the standard first instance.
    pub fn default_first(image_dir: String) -> Instance {
        Instance {
            id: "main".into(),
            name: "Engine-1".into(),
            image_dir,
            mem_mb: 2048,
            vcpus: 2,
            screen_w: 1280,
            screen_h: 720,
            data_mb: DEFAULT_DATA_MB,
        }
    }
}

/// The whole application configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub instances: Vec<Instance>,
    pub last_instance: Option<String>,
    pub network: NetworkCfg,
    pub input: InputCfg,
    pub audio: AudioCfg,
    pub shortcuts: ShortcutsCfg,
    /// Paths of recently installed APKs (for the library before the guest
    /// is up).
    pub recent_apks: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            instances: Vec::new(),
            last_instance: None,
            network: NetworkCfg {
                nat: true,
                adb_host_port: 5555,
                dns: "1.1.1.1".into(),
                extra_forwards: vec![],
            },
            input: InputCfg {
                capture_keyboard: true,
                deadzone: 0.15,
                sensitivity: 1.0,
            },
            audio: AudioCfg {
                volume: 11,
                mute: false,
            },
            shortcuts: ShortcutsCfg {
                fullscreen: "F11".into(),
                pause: "Ctrl+P".into(),
                screenshot: "Ctrl+S".into(),
                open_settings: "Ctrl+,".into(),
            },
            recent_apks: Vec::new(),
        }
    }
}

/// Where the config lives.
pub fn config_path() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join(".engine01");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("config.json")
}

impl AppConfig {
    /// Load from disk (or defaults).
    pub fn load() -> AppConfig {
        Self::load_from(config_path())
    }

    /// Load from a specific path.
    pub fn load_from(p: PathBuf) -> AppConfig {
        match std::fs::read_to_string(&p) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => AppConfig::default(),
        }
    }

    /// Save to disk.
    pub fn save(&self) {
        let _ = std::fs::write(
            config_path(),
            serde_json::to_string_pretty(self).unwrap_or_default(),
        );
    }

    /// The active instance (first, or `last_instance` if present).
    pub fn active_instance(&self) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|i| Some(&i.id) == self.last_instance.as_ref())
            .or_else(|| self.instances.first())
    }

    /// Add the standard first instance if none exists.
    pub fn ensure_instance(&mut self, image_dir: String) {
        if self.instances.is_empty() {
            self.instances.push(Instance::default_first(image_dir));
            self.last_instance = Some("main".into());
        }
    }

    /// Build a VM configuration from an instance + settings.
    pub fn vm_config(&self, inst: &Instance) -> Result<VmConfig, String> {
        let image = engine_image::EngineImage::open(&PathBuf::from(&inst.image_dir))
            .map_err(|e| format!("EngineOS image: {e}"))?;
        let data_dir = PathBuf::from(&inst.image_dir)
            .parent()
            .map(|p| p.join("instances").join(&inst.id))
            .unwrap_or_else(|| PathBuf::from("instances").join(&inst.id));
        std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let data_path = data_dir.join("data.img");
        if !data_path.exists() {
            engine_image::bundle::instantiate_data_template(&image, &data_path, inst.data_mb)?;
        }
        let mut forwards = vec![PortForward {
            host_addr: "127.0.0.1".into(),
            host_port: self.network.adb_host_port,
            guest_port: 5555,
        }];
        for f in &self.network.extra_forwards {
            forwards.push(PortForward {
                host_addr: "127.0.0.1".into(),
                host_port: f.host_port,
                guest_port: f.guest_port,
            });
        }
        Ok(VmConfig {
            vcpu_count: inst.vcpus.clamp(1, 8),
            mem_mb: inst.mem_mb.clamp(512, 8192),
            kernel_path: image.paths.kernel,
            initrd_path: Some(image.paths.ramdisk),
            cmdline: engine_core::arch::boot::android_cmdline(
                "/android-9.0-r2",
                "/dev/vdb",
                true,
                false,
            ),
            disks: vec![
                DiskConfig {
                    path: image.paths.disk,
                    read_only: true,
                },
                DiskConfig {
                    path: data_path,
                    read_only: false,
                },
            ],
            nic_enabled: self.network.nat,
            mac: engine_core::consts::DEFAULT_GUEST_MAC,
            port_forwards: forwards,
            screen: ScreenConfig {
                width: inst.screen_w,
                height: inst.screen_h,
            },
            ps2_enabled: true,
            // the serial helper route (COM2 -> the guest's enginehelper ->
            // uinput): zero guest-kernel-module dependencies - the
            // android-x86 9.0-r2 image ships no virtio_net, so TCP through
            // the mini-NAT (and with it ADB) has no route there, while the
            // serial route is the CI-proven input path. The runtime's
            // InputRouter drives it through a machine sink.
            helper_transport: engine_core::config::HelperTransport::Serial,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut c = AppConfig::default();
        c.ensure_instance("/x".into());
        assert_eq!(c.instances.len(), 1);
        let s = serde_json::to_string(&c).unwrap();
        let c2: AppConfig = serde_json::from_str(&s).unwrap();
        assert_eq!(c2.instances[0].name, "Engine-1");
        assert!(c2.active_instance().is_some());
    }
}
