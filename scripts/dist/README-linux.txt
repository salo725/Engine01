EngineOS - the Android gaming emulator
======================================

What this is
------------
A complete, self-contained Android emulator: this folder contains the
emulator itself (EngineOS), the headless runner (engine-cli), and the
bundled Android system image (images/EngineOS-....tar.gz). Nothing else
is needed - no separate Android SDK, no image downloads.

First launch
------------
Run ./EngineOS.sh (or the EngineOS binary directly). The first launch:

  1. extracts the bundled Android image (a one-time step; a spinner
     shows the progress),
  2. creates the default instance (2 vCPUs, 2 GiB RAM, 1280x720, an
     8 GiB data disk that only occupies the space actually written),
  3. boots it - Android appears in the window.

Android 9 boots in well under two minutes with KVM. Later launches open
the instance manager; press Start on your instance to boot it again.

The window
----------
  - Home: instance status and quick links (get images, map keys,
    install games).
  - Display: the live Android screen. Click it to capture the keyboard;
    press the listed shortcut to release.
  - Library: install APKs from your disk.
  - Key Mapping: map keyboard/mouse/gamepad controls onto touch points
    in the game (a Free Fire template is preloaded).
  - Images: the installed Android image, its manifest, import of other
    image bundles.
  - Instances: per-instance settings - CPU, RAM, resolution, and the
    data disk size (applies at the next first boot of that instance's
    data disk).
  - Settings: performance, network (the mini-NAT, ADB port), input.

Requirements
------------
  64-bit Linux with KVM. If the launcher reports a permission error:
      sudo usermod -aG kvm "$USER"
  then log out and back in.

Headless / scripting
--------------------
engine-cli runs the same machine without the window:
      ./engine-cli import --archive images/EngineOS-9.0-r2-gaming.tar.gz
      ./engine-cli run --kernel <bundle>/kernel --initrd <bundle>/ramdisk.img \
          --disk <bundle>/disk.img --disk <your data.img> --serial-stdout
  ('engine-cli import' prints the exact paths.)

Where things live
-----------------
The installed image and per-instance data disks are under
~/.engine01/ - deleting that directory resets everything.

This build is produced and boot-tested automatically by the project's CI
on every change (the Android system boots to its home screen in the
pipeline before this bundle is published).
