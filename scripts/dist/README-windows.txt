EngineOS - the Android gaming emulator (Windows build)
======================================================

What this is
------------
The Windows build of the EngineOS Android emulator: EngineOS.exe (the
emulator window), engine-cli.exe (the headless runner), and the bundled
Android system image (images\EngineOS-....tar.gz).

How to run
----------
Double-click EngineOS.exe. On the first launch it extracts the bundled
Android image, creates the default instance, and boots into Android.
Later launches open the instance manager; press Start on your instance.

Requirements - IMPORTANT, read this first
-----------------------------------------
This build drives the Windows Hypervisor Platform (WHPX). Enable it in
an elevated PowerShell (then reboot):

      dism /online /enable-feature /all /featurename:HypervisorPlatform
      dism /online /enable-feature /all /featurename:VirtualMachinePlatform

Alternatively: Turn Windows features on or off > tick "Windows Hypervisor
Platform". Hyper-V (on Pro) works as well.

Status of this build
--------------------
The engine compiles, its full test suite runs natively on Windows in
this project's CI, and the Windows binaries build on every change. The
Android guest boot on WHPX is the one part not yet verified on real
hardware - it is the active work item. If the instance does not reach
the Android home screen on your machine, use the Linux build in the
meantime and report what the window's status line shows.

The window
----------
  - Home: instance status and quick links.
  - Display: the live Android screen. Click it to capture the keyboard.
  - Library: install APKs from your disk.
  - Key Mapping: map keyboard/mouse/gamepad controls onto touch points
    (a Free Fire template is preloaded).
  - Images / Instances / Settings: the Android image, per-instance CPU,
    RAM, resolution and data-disk size, and network settings.

Headless / scripting
--------------------
engine-cli.exe runs the same machine without the window:
      engine-cli.exe import --archive images\EngineOS-9.0-r2-gaming.tar.gz
  ('engine-cli import' prints the exact paths for the run command.)

Where things live
------------------
The installed image and per-instance data disks are under
%USERPROFILE%\.engine01\ - deleting that directory resets everything.
