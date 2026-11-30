# Engine01 — Android Gaming Engine

A 2026-ready Android emulator for PC, **written entirely in Rust**: a
from-scratch virtualization engine (no QEMU, no emulator stack underneath),
a professional desktop UI, a low-latency input bridge and a gaming-optimized
Android system image (**EngineOS**) built from a 100% free pre-built base —
no 300 GB AOSP build required.

**Repository**: https://github.com/salo725/Engine01

## Highlights

- **engine-core** — a compact KVM hypervisor (WHPX preview on Windows):
  bzImage boot protocol loader, ACPI tables, PCI bus, legacy virtio (block +
  network), PS/2, 16550A serial, RTC, VBE linear framebuffer, and an
  **in-process mini-NAT** (DHCP/ARP/ICMP/DNS/TCP proxy + host port
  forwarding) — guest networking with zero privileges.
- **engine-bridge** — an ADB client, APK install, app control, volume,
  screencap, plus the **enginehelper** uinput channel for game-grade
  touch/key latency.
- **engine-keymap** — per-game keyboard mapping (Free Fire, PUBG Mobile,
  PUBG Flash 2026 templates included), virtual joystick, auto-fire,
  mouse-look aim.
- **engine-image** — EngineOS bundle manager: download with mirror
  fallback, verify (SHA-256), extract, import; includes a pure-Rust ISO 9660
  reader.
- **enginehelper** — Android-side binary (NDK-built) that injects input
  through uinput: one socket write per event, no shell spawns.
- **engine-ui** — the desktop app: home dashboard, embedded guest display
  with overlay, keymap editor, APK library, image manager, instances,
  settings (RAM/CPU, network, input, audio, shortcuts).

## Building

```sh
cargo build --release --workspace --features engine-core/kvm     # Linux
cargo build --release --workspace --features engine-core/whpx     # Windows (preview)
```

CI (GitHub Actions) builds both platforms on every push with cargo caching,
runs the full test suite, and attaches release artifacts on tags. The
EngineOS image workflow builds the debloated gaming image from the free
Android-x86 9.0-r2 base.

## EngineOS image

The CI pipeline downloads the free Android-x86 ISO, removes non-gaming
apps, applies gaming defaults (fast boot, 240 dpi, insecure adb for the
bridge) and repackages a ready-to-boot bundle: `kernel` + `ramdisk.img` +
`disk.img` (read-only system) + `data-template.img` (per-instance data).

## Status

- All Rust crates compile clean (clippy `-D warnings`, both backends); the
  full test suite passes on every push.
- Linux/KVM is the production backend; CI boots a real Linux kernel through
  the engine on GitHub's KVM-enabled runners. Windows/WHPX is a preview
  backend (compile-validated via MSVC cross-check + CI build).
- The UI was verified end-to-end under Xvfb: every screen navigates by real
  clicks, interactive flows (settings sections, APK browser, keymap editor
  controls and templates, instance creation) were tested and screenshots are
  in [docs/screenshots](docs/screenshots/) - see
  [docs/GUI-TESTING.md](docs/GUI-TESTING.md).

## Screenshots

| Home | Keymap editor (Free Fire) |
|---|---|
| ![](docs/screenshots/screenshot-01-home.png) | ![](docs/screenshots/screenshot-04-keymap-freefire.png) |

| PUBG Flash 2026 template | Instance view |
|---|---|
| ![](docs/screenshots/screenshot-05-keymap-pubg-flash.png) | ![](docs/screenshots/screenshot-08-instance-view.png) |

License: MIT. Android-x86 base: Apache-2.0.
