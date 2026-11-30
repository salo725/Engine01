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

- All Rust crates compile; 49 unit tests pass across the engine layers.
- Linux/KVM is the production backend (CI validates a real kernel boot on
  GitHub's KVM-enabled runners); Windows/WHPX is a preview backend.
- The full Android boot path + GUI live session run where KVM/Hyper-V is
  available (the sandbox used for development has no nested virtualization,
  so engine boot validation happens in CI).

License: MIT. Android-x86 base: Apache-2.0.
