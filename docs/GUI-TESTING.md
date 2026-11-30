# GUI Testing under Xvfb (headless)

The Engine01 UI can be driven and verified completely headless:

```sh
# 1. runtime deps for headless X11 (no root needed: apt-get download + dpkg -x)
mkdir -p /tmp/xkb && cd /tmp/xkb
apt-get download libxkbcommon-x11-0 libxcb-xkb1 libxtst6 && dpkg -x *.deb root
export LD_LIBRARY_PATH=/tmp/xkb/root/usr/lib/x86_64-linux-gnu

# 2. virtual display + app
Xvfb :99 -screen 0 1280x800x24 &
DISPLAY=:99 ENGINE01_SCALE=1.0 ./target/release/engine01 &

# 3. screenshots (ffmpeg) + real input injection (XTEST)
gcc scripts/gui/xinject.c -o scripts/gui/xinject -lX11 -ldl
ffmpeg -f x11grab -video_size 1280x800 -i :99 -frames:v 1 home.png
LD_LIBRARY_PATH=$LD_LIBRARY_PATH scripts/gui/xinject click 328 28   # click "Key Mapping"

# 4. automated tour + verification
python3 scripts/gui/ui_tour.py
```

`xinject` uses XTEST (`libXtst` via `dlopen`, no compile-time dependency) - winit
filters synthetic `XSendEvent` input, so XTEST is required. `ui_tour.py`
clicks through every screen and verifies the active nav button by locating
the accent-filled button in screenshots; `find_accent.py` is the pixel
scanner used for the verification feedback loop.

Screenshots of every screen are in [docs/screenshots](screenshots/).
