#!/usr/bin/env bash
# EngineOS debloat: strip non-gaming apps/services from an Android-x86
# ext4 system.img and apply gaming-oriented defaults.
# Usage: engineos-debloat.sh <system.img> [enginehelper] [module-dir]
#   enginehelper: optional x86_64-android enginehelper binary, installed
#   to /system/bin and started at boot (the product's host->guest input
#   route: absolute touch/key events via uinput, connecting back through
#   the engine's mini-NAT).
#   module-dir: optional directory of extra kernel modules (extracted
#   from the ISO's initrd) installed to /system/lib/modules - the image's
#   own module set is missing virtio_net and uinput (run 46905621737).
set -euo pipefail

IMG="$1"
HELPER="${2:-}"
MODDIR="${3:-}"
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
# Boot straight to the launcher: the GMS setup wizard honors this and
# never claims HOME (belt-and-braces: the first-boot script below also
# disables it and pins the launcher).
echo "ro.setupwizard.mode=DISABLED" | sudo tee -a "$BP" >/dev/null

echo "== Installing the first-boot provisioning script =="
# Idempotent provisioning, run by init at sys.boot_completed on every
# boot: provision the device, kill the setup wizard, make the AOSP
# launcher the default home, go there, and keep the display awake.
# This is what the CI boot test typed by hand across runs 46673912275
# .. 46683902654; baked in, every boot lands on the home screen with
# no external interaction.
FIRSTBOOT="$(mktemp)"
RC="$(mktemp)"
cat >"$FIRSTBOOT" <<'EOF'
#!/system/bin/sh
# EngineOS first-boot provisioning: straight to the launcher.
settings put global device_provisioned 1
settings put secure user_setup_complete 1
pm disable-user --user 0 com.google.android.setupwizard 2>/dev/null
cmd package set-home-activity com.android.launcher3/com.android.launcher3.Launcher 2>/dev/null
am force-stop com.google.android.setupwizard 2>/dev/null
am start -a android.intent.action.MAIN -c android.intent.category.HOME
svc power stayon true
# PS/2 mouse + keyboard drivers: android-x86 builds psmouse as a module and
# Android has no modprobe helper, so the serio layer cannot load it when
# the engine's AUX port registers (run 46714708128: CONFIG_MOUSE_PS2=m).
# Kernel modules: android-x86 ships them in the versioned directory
# /system/lib/modules/4.19.110-android-x86_64-g066cc1d/kernel/... (run
# 46907988068: `ls /system/lib/modules` prints exactly that one entry -
# the first loops' flat paths never reached the tree, so virtio_net
# never loaded and eth0 never existed). Find-based loading is
# layout-proof:
#   psmouse/atkbd: the serio drivers for the engine's i8042 ports
#   uinput: the enginehelper input route's virtual devices (built-in on
#     this kernel - /dev/uinput exists - the find simply no-ops)
#   virtio_net: the engine's virtio-net NIC (CONFIG_VIRTIO_NET=m,
#     confirmed from /proc/config.gz in the same run)
for KO in psmouse atkbd uinput virtio_net; do
  MOD=$(find /system/lib/modules -name "$KO.ko" 2>/dev/null | head -1)
  [ -n "$MOD" ] && insmod "$MOD" 2>/dev/null
done
# Bind the drivers to the engine's i8042 ports (run 46733568798: both ports
# register - KBD type 06 = SERIO_8042_XL, AUX type 01 = SERIO_8042 - and
# both id-tables match, but the automatic bind at module load never happens
# on this Android kernel). The manual sysfs bind is the standard fallback.
for D in /sys/bus/serio/devices/serio*; do
  case "$(cat "$D/description" 2>/dev/null)" in
    "i8042 KBD port")
      echo "$(basename "$D")" > /sys/bus/serio/drivers/atkbd/bind 2>/dev/null ;;
    "i8042 AUX port")
      echo "$(basename "$D")" > /sys/bus/serio/drivers/psmouse/bind 2>/dev/null ;;
  esac
done
# The data disk grows to whatever size the host instantiated it at (the
# bundle ships a small 256 MiB template; the host's first-boot copy is
# sparse-extended to the configured size). resize2fs is idempotent and
# near-instant when the fs already matches the device, so run it every
# boot - the data disk survives host-side size changes self-healing.
# /dev/vdb is the second virtio disk (the writable data disk; /dev/vda
# is the read-only system). Guarded: if the image lacks resize2fs (or
# the data device is absent) the boot continues with the template size.
if [ -x /system/bin/resize2fs ] && [ -b /dev/block/vdb ]; then
  /system/bin/resize2fs /dev/block/vdb 2>/dev/null \
    || /system/bin/resize2fs /dev/vdb 2>/dev/null \
    || log -t EngineOS "data fs resize skipped"
  log -t EngineOS "data fs grown to $(blockdev --getsize64 /dev/block/vdb 2>/dev/null || echo ?)"
else
  log -t EngineOS "resize2fs/vdb not present - data fs kept at template size"
fi
# Networking: the engine's NAT is a FIXED 10.0.2.0/24 network (guest
# 10.0.2.15, gateway 10.0.2.2, DNS 10.0.2.3, all served in-process by
# the NAT module itself). android-x86's userspace never brought eth0 up
# on its own within minutes (run 46903569479), so configure it
# statically right here - deterministic, no DHCP dependency at all.
ifconfig eth0 10.0.2.15 netmask 255.255.255.0 up 2>/dev/null
route add default gw 10.0.2.2 2>/dev/null || ip route add default via 10.0.2.2 2>/dev/null
# The enginehelper input route (the product's host->guest input path):
# /dev/ttyS1 is the engine's second UART (COM2: 0x2f8, IRQ 3, declared
# as a PNP0501 device in the engine's DSDT, so the kernel's built-in
# 8250/PNP layer enumerates it - no kernel modules involved, which
# matters because the android-x86 9.0-r2 image ships no virtio_net and
# the TCP transport through the mini-NAT has no route). The helper
# opens the tty raw and turns 16-byte host events into uinput
# touch/key events. Detached so it survives this script; its output
# lands on the serial console as evidence. Events sent before it opens
# queue inside the engine's UART device - nothing is lost.
if [ -x /system/bin/enginehelper ]; then
  (setsid /system/bin/enginehelper /dev/ttyS1 >/dev/ttyS0 2>&1 &)
fi
log -t EngineOS "first-boot provisioning done"
EOF
cat >"$RC" <<'EOF'
# EngineOS: provision the device straight to the launcher on every boot.
# /system/etc/init/*.rc files are imported by init automatically (the
# same mechanism loads surfaceflinger.rc).
on property:sys.boot_completed=1
    exec_background - root root -- /system/bin/sh /system/etc/engineos-firstboot.sh
EOF
sudo install -m 0755 "$FIRSTBOOT" "$ROOT/etc/engineos-firstboot.sh"
sudo install -m 0644 "$RC" "$ROOT/etc/init/engineos-provision.rc"
if [ -n "$HELPER" ]; then
  echo "== Installing enginehelper (input route) =="
  sudo install -m 0755 "$HELPER" "$ROOT/bin/enginehelper"
  # The uinput touchscreen's Input Device Configuration: without it,
  # Android treats an EXTERNAL touch device as a pointer-capture
  # surface (run 46929731657: dumpsys input shows the touchscreen with
  # sources=0x00002002 = SOURCE_MOUSE - the framework synthesized a
  # pointer sprite instead of dispatching touches, exactly like the
  # PS/2 route's quirk). touch.deviceType = touchScreen makes the
  # injected absolute taps real touches. The .idc name is the device
  # name with spaces folded to underscores; the InputReader reads it
  # when the helper's device appears.
  sudo mkdir -p "$ROOT/usr/idc"
  cat >"$TMPDIR/Engine01_Touchscreen.idc" <<'EOF'
# Engine01 helper touchscreen: a direct touchscreen, not a pointer
touch.deviceType = touchScreen
EOF
  sudo install -m 0644 "$TMPDIR/Engine01_Touchscreen.idc" \
    "$ROOT/usr/idc/Engine01_Touchscreen.idc"
fi
if [ -n "$MODDIR" ] && [ -d "$MODDIR" ]; then
  echo "== Installing extra kernel modules (virtio_net/uinput from the initrd) =="
  sudo mkdir -p "$ROOT/lib/modules"
  for KO in "$MODDIR"/*.ko; do
    [ -f "$KO" ] || continue
    sudo install -m 0644 "$KO" "$ROOT/lib/modules/$(basename "$KO")"
    echo "  module: $(basename "$KO")"
  done
fi
rm -f "$FIRSTBOOT" "$RC"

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
