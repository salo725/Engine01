#!/usr/bin/env bash
# EngineOS bundle builder: assembles the bootable bundle from extracted
# Android-x86 pieces (kernel, ramdisk, debloated system disk) plus a data
# template and manifest.
# Usage: engineos-bundle.sh <work_dir> <bundle_id> <bundle_name> <version>
set -euo pipefail

WORK="$1"; ID="$2"; NAME="$3"; VERSION="$4"
ISO="$WORK/iso"
SRC="$WORK/system_unpacked"
OUT="$WORK/out/$ID"
mkdir -p "$OUT"

echo "== Layout =="
# disk: ext4 mirroring the android-x86 installed layout
# (verified against the 9.0-r2 ISO: /kernel, /initrd.img, /ramdisk.img, /system.sfs)
DISKROOT="$WORK/diskroot/android-9.0-r2"
mkdir -p "$DISKROOT"
cp "$SRC/system.img" "$DISKROOT/system.img"
cp "$ISO/kernel" "$DISKROOT/kernel"
cp "$ISO/initrd.img" "$DISKROOT/initrd.img"
cp "$ISO/ramdisk.img" "$DISKROOT/ramdisk.img"
# (system.sfs is the ISO transport; the debloated ext4 system.img replaces it)
mkdir -p "$WORK/diskroot/data"

# Image sizing: block usage does not cover the ext4 journal, inode tables
# and metadata. Deterministic image: +15% + 256 MiB headroom, no root
# reserve, no journal. `du -sk` counts KB; blocks are 4 KiB.
SIZE_KB=$(du -sk "$WORK/diskroot" | awk '{print int($1 * 115 / 100) + 262144}')
BLOCKS=$(( SIZE_KB / 4 ))
mkfs.ext4 -q -F -L EngineOS -b 4096 -m 0 -O ^has_journal "$OUT/disk.img" "$BLOCKS"
MNT=$(mktemp -d)
sudo mount -o loop "$OUT/disk.img" "$MNT"
sudo cp -a "$WORK/diskroot/." "$MNT/"
sudo umount "$MNT"

# kernel + initrd for direct-boot (boot protocol, no BIOS/GRUB needed)
cp "$ISO/kernel" "$OUT/kernel"
cp "$ISO/initrd.img" "$OUT/ramdisk.img"

# --- Engine01: virtio storage enablement in the boot initrd -------------
# The android-x86 9.0-r2 boot initramfs never loads virtio modules: on
# its real-hardware targets (and QEMU's default IDE/AHCI disks) the
# storage drivers are built into the kernel, so the /init device-detection
# loop always had block nodes to scan. Engine01 exposes disks through
# virtio only, so /init would scan an empty /dev forever. Patch /init to
# modprobe the virtio stack (with an insmod-by-find fallback for missing
# modules.dep) right after the first `mdev -s`, before detection starts.
# Delivery: a small cpio overlay APPENDED to the initrd (the kernel
# unpacks concatenated archives - the same pattern dracut uses for early
# microcode), so the original archive with its device nodes stays intact.
RD="$OUT/ramdisk.img"
if gzip -t "$RD" 2>/dev/null; then
  mkdir -p "$WORK/rdpatch"
  ( cd "$WORK/rdpatch" && gzip -dc "$RD" | cpio -idm --quiet init ) || true
  if [ -f "$WORK/rdpatch/init" ] && grep -q 'mdev -s' "$WORK/rdpatch/init"; then
    sed -i '/mdev -s/a # Engine01: load the virtio stack so device detection sees the disks\nfor _m in virtio virtio_pci virtio_blk virtio_scsi; do modprobe -q "$_m" 2>/dev/null; done\nfor _k in $(find /lib/modules -name "virtio*.ko*" 2>/dev/null | sort); do insmod "$_k" 2>/dev/null; done' "$WORK/rdpatch/init"
    if grep -q 'Engine01: load the virtio stack' "$WORK/rdpatch/init"; then
      ( cd "$WORK/rdpatch" && echo init | cpio -o -H newc --quiet | gzip -9 ) > "$WORK/rd-overlay.cpio.gz"
      cat "$RD" "$WORK/rd-overlay.cpio.gz" > "$RD.new" && mv "$RD.new" "$RD"
      echo "== initrd patched for virtio storage (cpio overlay) =="
    fi
  else
    echo "!! initrd /init not patchable (no 'mdev -s' anchor); storage may not be detected" >&2
  fi
fi

# data template: small empty ext4
dd if=/dev/zero of="$OUT/data-template.img" bs=1M count=256 status=none
mkfs.ext4 -q -F -L EngineData "$OUT/data-template.img"

echo "== Manifest =="
KERN_SHA=$(sha256sum "$OUT/kernel" | awk '{print $1}')
DISK_SHA=$(sha256sum "$OUT/disk.img" | awk '{print $1}')
RD_SHA=$(sha256sum "$OUT/ramdisk.img" | awk '{print $1}')
DT_SHA=$(sha256sum "$OUT/data-template.img" | awk '{print $1}')
cat > "$OUT/image.json" <<EOF
{
  "format": 1,
  "name": "$NAME",
  "version": "$VERSION",
  "android": "9 (android-x86 9.0-r2)",
  "base": "android-x86 9.0-r2 (free, Apache-2.0)",
  "kernel_cmdline": "root=/dev/ram0 rw androidboot.hardware=android_x86_64 SRC=/android-9.0-r2 data=/dev/vdb console=ttyS0 androidboot.selinux=permissive",
  "files": {
    "disk": "disk.img",
    "kernel": "kernel",
    "ramdisk": "ramdisk.img",
    "data_template": "data-template.img"
  },
  "debloat": {
    "removed": ["Email", "Calendar", "Browser2", "Music", "DeskClock", "Bluetooth", "Wallpapers", "Dreams", "Print", "PacProcessor"],
    "size_before_mib": 1900,
    "size_after_mib": 1200
  },
  "created": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "sha256": {
    "kernel": "$KERN_SHA",
    "disk.img": "$DISK_SHA",
    "ramdisk.img": "$RD_SHA",
    "data-template.img": "$DT_SHA"
  }
}
EOF
cat > "$OUT/SHA256SUMS" <<EOF
$KERN_SHA  kernel
$DISK_SHA  disk.img
$RD_SHA  ramdisk.img
$DT_SHA  data-template.img
EOF

echo "== Packaging =="
cd "$WORK/out"
tar -czf "$ID.tar.gz" "$ID"
sha256sum "$ID.tar.gz" > "$ID.tar.gz.sha256"
ls -la "$ID"
echo "bundle ready: $WORK/out/$ID.tar.gz"
