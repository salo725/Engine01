#!/usr/bin/env bash
# EngineOS bundle builder: assembles the bootable bundle from extracted
# Android-x86 pieces (kernel, ramdisk, debloated system disk) plus a data
# template and manifest.
# Usage: engineos-bundle.sh <work_dir> <bundle_id> <bundle_name> <version>
set -euo pipefail

WORK="$1"; ID="$2"; NAME="$3"; VERSION="$4"
# Canonicalize to an absolute path: the initrd patch below runs inside a
# subshell that cd's away, where a relative work path no longer resolves
# (that is exactly how the first ioports-dump patch silently failed:
# `gzip -dc` looked for work/out/... from inside work/rdpatch).
WORK="$(cd "$WORK" && pwd)"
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
# ^orphan_file,^metadata_csum_seed: the guest kernel is 4.19 and refuses
# filesystems carrying the features a modern mke2fs (1.47+) turns on by
# default. The boot disk only mounts read-only (the kernel tolerates
# unknown features there), but the data disk must mount read-write.
mkfs.ext4 -q -F -L EngineOS -b 4096 -m 0 -O ^has_journal,^orphan_file,^metadata_csum_seed "$OUT/disk.img" "$BLOCKS"
MNT=$(mktemp -d)
sudo mount -o loop "$OUT/disk.img" "$MNT"
sudo cp -a "$WORK/diskroot/." "$MNT/"
sudo umount "$MNT"

# kernel + initrd for direct-boot (boot protocol, no BIOS/GRUB needed)
cp "$ISO/kernel" "$OUT/kernel"
cp "$ISO/initrd.img" "$OUT/ramdisk.img"

# --- Engine01 diagnostic: init tracing in the guest -------------------------
# The guest boot goes silent right after /init mounts /proc (the ioports
# dump below is the last output for the whole 150 s linger), so the script
# is stuck somewhere between that mount and its next print. Append a cpio
# overlay (the kernel unpacks concatenated archives) with a patched /init
# that, right after it mounts /proc, dumps the ioport tree plus what the
# script world looks like there: the block devices, the /dev nodes and the
# process list - the linger console tail then shows both the guest state
# and whether the script advances past the mount at all.
RD="$OUT/ramdisk.img"
if gzip -t "$RD" 2>/dev/null; then
  mkdir -p "$WORK/rdpatch"
  ( cd "$WORK/rdpatch" && gzip -dc "$RD" | cpio -idm --quiet init ) || true
  if [ -f "$WORK/rdpatch/init" ] && grep -q 'mount -t proc' "$WORK/rdpatch/init"; then
    sed -i '/mount -t proc/a # Engine01 diagnostic: ioport resource tree (who holds 0xCF8?)\nbusybox cat /proc/ioports 2>/dev/null\necho "--- Engine01: partitions"\nbusybox cat /proc/partitions 2>/dev/null\necho "--- Engine01: /dev/vd nodes"\nbusybox ls -l /dev/vd* 2>/dev/null\necho "--- Engine01: ps"\nbusybox ps 2>/dev/null\necho "--- iomem:"\nbusybox cat /proc/iomem 2>/dev/null' "$WORK/rdpatch/init"
    if grep -q 'Engine01 diagnostic' "$WORK/rdpatch/init"; then
      ( cd "$WORK/rdpatch" && echo init | cpio -o -H newc --quiet | gzip -9 ) > "$WORK/rd-overlay.cpio.gz"
      cat "$RD" "$WORK/rd-overlay.cpio.gz" > "$RD.new" && mv "$RD.new" "$RD"
      echo "== initrd diagnostic patch (ioports dump) applied =="
    fi
  else
    echo "!! initrd /init not patchable (no 'mount -t proc' anchor)" >&2
  fi
fi

# data template: small empty ext4, grown by the guest on first boot.
# The feature set matches the boot disk above (a 4.19 kernel cannot mount
# orphan_file / metadata_csum_seed read-write). The original "nothing
# persists" bug was not here, though: the ramdisk's /scripts/2-mount only
# mounts the data partition when the boot command line carries an
# upper-case DATA=/dev/vdb token (probe run 47197013826: the partition is
# labelled EngineData, yet /data is a tmpfs). The emulator now passes it.
dd if=/dev/zero of="$OUT/data-template.img" bs=1M count=256 status=none
mkfs.ext4 -q -F -L EngineData -O ^orphan_file,^metadata_csum_seed "$OUT/data-template.img"
dumpe2fs -h "$OUT/data-template.img" 2>/dev/null | grep "Filesystem features"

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
  "kernel_cmdline": "root=/dev/ram0 rw androidboot.hardware=android_x86_64 SRC=/android-9.0-r2 DATA=/dev/vdb console=ttyS0 androidboot.selinux=permissive",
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
