//! Application configuration: settings, instances and persistence.
//!
//! Stored as `~/.engine01/config.json` (portable across Windows/Linux;
//! `$HOME`/`%USERPROFILE%` respectively). Every field added after the
//! first release carries a serde default, so a config written by an
//! older build still loads instead of being reset.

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
    /// Draw the keymap controls over the guest screen while playing.
    #[serde(default = "default_true")]
    pub show_overlay: bool,
}

/// Audio settings (guest-side volume; see docs for the audio roadmap).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioCfg {
    /// Guest media volume 0..15.
    pub volume: u8,
    pub mute: bool,
}

/// General settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralCfg {
    /// Boot the active instance as soon as the window opens (the
    /// open-it-and-Android-boots behavior).
    #[serde(default = "default_true")]
    pub auto_start: bool,
    /// Pause the instance while the window has no focus (saves battery
    /// and CPU when the emulator sits in the background).
    #[serde(default)]
    pub pause_on_focus_loss: bool,
}

impl Default for GeneralCfg {
    fn default() -> Self {
        GeneralCfg {
            auto_start: true,
            pause_on_focus_loss: false,
        }
    }
}

/// Display settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayCfg {
    /// Guest screen redraw rate cap: 30 / 60 / 120 fps.
    #[serde(default = "default_fps")]
    pub fps: u32,
    /// Smooth (linear) scaling of the guest screen; off = sharp pixels.
    #[serde(default = "default_true")]
    pub smooth_scaling: bool,
    /// Show the frame rate in the status bar while an instance runs.
    #[serde(default)]
    pub show_fps: bool,
}

impl Default for DisplayCfg {
    fn default() -> Self {
        DisplayCfg {
            fps: 60,
            smooth_scaling: true,
            show_fps: false,
        }
    }
}

/// Default redraw rate.
pub const DEFAULT_FPS: u32 = 60;

fn default_fps() -> u32 {
    DEFAULT_FPS
}

/// Shortcut settings. Every value is a shortcut string: modifier tokens
/// (`Ctrl`, `Shift`, `Alt`) joined by `+` to one logical key name
/// (`KeyP`, `F11`, `Escape`, `ArrowUp`, `Backquote`, `MouseLeft`...).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutsCfg {
    pub fullscreen: String,
    pub pause: String,
    pub screenshot: String,
    pub open_settings: String,
    /// Open / close the key-mapping overlay editor.
    #[serde(default = "default_keymap")]
    pub keymap: String,
    /// Toggle mouse capture for looking around (the "cursor toggle").
    #[serde(default = "default_toggle_cursor")]
    pub toggle_cursor: String,
    #[serde(default = "default_shake")]
    pub shake: String,
    #[serde(default = "default_rotate")]
    pub rotate: String,
    #[serde(default = "default_back")]
    pub back: String,
    #[serde(default = "default_home")]
    pub home: String,
    #[serde(default = "default_recents")]
    pub recents: String,
    #[serde(default = "default_volume_up")]
    pub volume_up: String,
    #[serde(default = "default_volume_down")]
    pub volume_down: String,
    #[serde(default = "default_volume_mute")]
    pub volume_mute: String,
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

/// Resolutions the instance settings offer (landscape first, then a
/// portrait one for apps that expect a phone).
pub const RESOLUTIONS: [(u32, u32); 5] = [
    (960, 540),
    (1280, 720),
    (1600, 900),
    (1920, 1080),
    (720, 1280),
];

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

    /// `1280 x 720` style label.
    pub fn resolution(&self) -> String {
        format!("{} x {}", self.screen_w, self.screen_h)
    }

    /// Data disk of this instance (`<images>/../instances/<id>/data.img`).
    pub fn data_path(&self) -> PathBuf {
        instance_dir(&self.image_dir, &self.id).join("data.img")
    }

    /// Size of the data disk on the host, in bytes (0 when absent).
    pub fn data_bytes(&self) -> u64 {
        std::fs::metadata(self.data_path())
            .map(|m| m.len())
            .unwrap_or(0)
    }
}

/// The instance's private directory next to the imported images.
pub fn instance_dir(image_dir: &str, id: &str) -> PathBuf {
    PathBuf::from(image_dir)
        .parent()
        .map(|p| p.join("instances").join(id))
        .unwrap_or_else(|| PathBuf::from("instances").join(id))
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
    #[serde(default)]
    pub general: GeneralCfg,
    #[serde(default)]
    pub display: DisplayCfg,
    /// Id of the keymap profile that was active last time (a JSON file
    /// under `~/.engine01/keymaps/`).
    #[serde(default)]
    pub active_keymap: Option<String>,
    /// Paths of recently installed APKs (for the library before the guest
    /// is up).
    pub recent_apks: Vec<String>,
}

fn default_true() -> bool {
    true
}

fn default_keymap() -> String {
    "Ctrl+KeyK".into()
}
fn default_toggle_cursor() -> String {
    "Backquote".into()
}
fn default_shake() -> String {
    "F9".into()
}
fn default_rotate() -> String {
    "F10".into()
}
fn default_back() -> String {
    "Escape".into()
}
fn default_home() -> String {
    "Ctrl+KeyH".into()
}
fn default_recents() -> String {
    "Ctrl+KeyR".into()
}
fn default_volume_up() -> String {
    "Ctrl+ArrowUp".into()
}
fn default_volume_down() -> String {
    "Ctrl+ArrowDown".into()
}
fn default_volume_mute() -> String {
    "Ctrl+KeyM".into()
}

impl Default for ShortcutsCfg {
    fn default() -> Self {
        ShortcutsCfg {
            fullscreen: "F11".into(),
            pause: "Ctrl+KeyP".into(),
            screenshot: "Ctrl+KeyS".into(),
            open_settings: "Ctrl+Comma".into(),
            keymap: default_keymap(),
            toggle_cursor: default_toggle_cursor(),
            shake: default_shake(),
            rotate: default_rotate(),
            back: default_back(),
            home: default_home(),
            recents: default_recents(),
            volume_up: default_volume_up(),
            volume_down: default_volume_down(),
            volume_mute: default_volume_mute(),
        }
    }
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
                show_overlay: true,
            },
            audio: AudioCfg {
                volume: 11,
                mute: false,
            },
            shortcuts: ShortcutsCfg::default(),
            general: GeneralCfg::default(),
            display: DisplayCfg::default(),
            active_keymap: None,
            recent_apks: Vec::new(),
        }
    }
}

/// The application's settings directory: `~/.engine01/`.
pub fn app_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join(".engine01");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where the config lives.
pub fn config_path() -> PathBuf {
    app_dir().join("config.json")
}

/// Where saved keymap profiles live.
pub fn keymaps_dir() -> PathBuf {
    let dir = app_dir().join("keymaps");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where screenshots of the guest screen are saved.
pub fn screenshots_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join("Pictures").join("Engine01");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where the log file lives.
pub fn log_path() -> PathBuf {
    app_dir().join("engine01.log")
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
        let data_dir = instance_dir(&inst.image_dir, &inst.id);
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
        assert_eq!(c2.display.fps, 60);
    }

    /// A config written by the first release (no general / display /
    /// keymap shortcut fields) must load with the new defaults instead of
    /// being thrown away.
    #[test]
    fn version_1_config_still_loads() {
        let old = r#"{
            "instances": [],
            "last_instance": null,
            "network": {"nat": true, "adb_host_port": 5555, "dns": "1.1.1.1", "extra_forwards": []},
            "input": {"capture_keyboard": true, "deadzone": 0.15, "sensitivity": 1.0},
            "audio": {"volume": 11, "mute": false},
            "shortcuts": {"fullscreen": "F11", "pause": "Ctrl+P", "screenshot": "Ctrl+S", "open_settings": "Ctrl+,"},
            "recent_apks": []
        }"#;
        let c: AppConfig = serde_json::from_str(old).unwrap();
        assert!(c.general.auto_start);
        assert!(c.input.show_overlay);
        assert_eq!(c.shortcuts.shake, "F9");
        assert_eq!(c.shortcuts.toggle_cursor, "Backquote");
        assert_eq!(c.display.fps, DEFAULT_FPS);
    }

    #[test]
    fn instance_paths_stay_next_to_the_images() {
        let i = Instance::default_first("/images/engineos".into());
        assert_eq!(
            i.data_path(),
            PathBuf::from("/images/instances/main/data.img")
        );
    }
}
