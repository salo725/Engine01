#!/bin/sh
# EngineOS launcher: start the bundled Android emulator.
#
# The first launch extracts the bundled EngineOS image (images/*.tar.gz),
# creates the default instance, and boots straight into Android - just
# keep the window open. Later launches show the instance manager.
#
# Requirements: a 64-bit Linux system with KVM (the virtualization layer
# the emulator drives). If the launcher reports a KVM permission error,
# add yourself to the kvm group (then re-login):
#   sudo usermod -aG kvm "$USER"
set -e
cd "$(dirname "$0")"

if [ ! -w /dev/kvm ] && [ ! -r /dev/kvm ]; then
    echo "EngineOS: no usable /dev/kvm." >&2
    if [ -e /dev/kvm ]; then
        echo "  It exists but this user cannot access it. Try: sudo usermod -aG kvm \"\$USER\", then re-login." >&2
    else
        echo "  KVM is not enabled in firmware/OS (enable VT-x/AMD-V in the BIOS, or load kvm)." >&2
    fi
    echo "  The emulator needs KVM to run Android at full speed." >&2
    exit 1
fi

exec ./EngineOS "$@"
