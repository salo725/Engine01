#!/usr/bin/env bash
# EngineOS debloat: strip non-gaming apps/services from an Android-x86
# ext4 system.img and apply gaming-oriented defaults.
# Usage: engineos-debloat.sh <system.img>
set -euo pipefail

IMG="$1"
ROOT="$(mktemp -d)/sys"
MNT="$(mktemp -d)"
trap 'sudo umount -l "$MNT" 2>/dev/null || true' EXIT

echo "== Mounting system.img for debloat =="
sudo mount -o loop,ro "$IMG" "$MNT"
sudo cp -a "$MNT" "$ROOT"
sudo umount "$MNT"

# Apps safe to remove for a gaming-focused image (kept: Settings, SystemUI,
# LatinIME, WebView, DocumentsUI, FusedLocation and other framework deps).
REMOVE_APPS=(
  BasicDreams Browser2 Calendar CalendarProvider CaptivePortalLogin
  DeskClock Email Exchange2 Galaxy4 GlobalTime HoloSpiralWallpaper
  LiveWallpapers MagicSmokeWallpapers Music NoiseField PhaseBeam PhotoTable
  PrintRecommendationService PacProcessor WallpaperBackup Bluetooth
  BluetoothMidiService
)
# The mounted system.img root IS the /system tree: build.prop, app/,
# priv-app/ live at the root of the mount.
test -f "$ROOT/build.prop" || { echo "unexpected system.img layout:"; ls "$ROOT"; exit 1; }

for app in "${REMOVE_APPS[@]}"; do
  for d in "$ROOT/app/$app" "$ROOT/priv-app/$app"; do
    if [ -d "$d" ]; then
      echo "  removing $(basename "$(dirname "$d")")/$app"
      sudo rm -rf "$d"
    fi
  done
done

# Gaming defaults: insecure adb (bridge + enginehelper need it), no boot
# animation (faster boot), smooth rendering, 240dpi.
BP="$ROOT/build.prop"
sudo cp "$BP" "$BP.bak"
sudo sed -i 's/^ro.adb.secure=.*/ro.adb.secure=0/' "$BP" || true
sudo sed -i 's/^ro.debuggable=.*/ro.debuggable=1/' "$BP" || true
grep -q '^ro.adb.secure=' "$BP" || echo "ro.adb.secure=0" | sudo tee -a "$BP" >/dev/null
grep -q '^ro.debuggable=' "$BP" || echo "ro.debuggable=1" | sudo tee -a "$BP" >/dev/null
echo "debug.sf.nobootanimation=1"   | sudo tee -a "$BP" >/dev/null
echo "persist.sys.dalvik.vm.lib.2=libart.so" | sudo tee -a "$BP" >/dev/null
echo "dalvik.vm.heapsize=256m"      | sudo tee -a "$BP" >/dev/null
echo "dalvik.vm.heapgrowthlimit=192m" | sudo tee -a "$BP" >/dev/null
echo "ro.config.low_ram=false"      | sudo tee -a "$BP" >/dev/null
echo "ro.sf.lcd_density=240"        | sudo tee -a "$BP" >/dev/null

echo "== Rebuilding system.img =="
sudo rm -f "$IMG"
# Sizing: `du` block usage does not cover the ext4 journal, inode tables,
# directories and metadata. Deterministic image: +15% + 256 MiB headroom,
# no root reserve (-m 0), no journal (the Android /system is mounted ro).
# Blocks are 4 KiB; `du -sk` counts KB.
SIZE_KB=$(sudo du -sk "$ROOT" | awk '{print int($1 * 115 / 100) + 262144}')
BLOCKS=$(( SIZE_KB / 4 ))
sudo mkfs.ext4 -q -F -L system -b 4096 -m 0 -O ^has_journal "$IMG" "$BLOCKS"
MNT2="$(mktemp -d)"
sudo mount -o loop "$IMG" "$MNT2"
sudo cp -a "$ROOT/." "$MNT2/"
sudo umount "$MNT2"
sudo e2fsck -fy "$IMG" || true

BEFORE=$(stat -c%s "$1")
echo "debloat done: $IMG ($BEFORE bytes)"
