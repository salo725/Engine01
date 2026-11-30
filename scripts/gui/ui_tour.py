#!/usr/bin/env python3
"""Guided UI tour: click nav buttons + interactive elements, capture and
verify screenshots of the Engine01 emulator UI running under Xvfb."""
import subprocess, time, sys, os
from PIL import Image

DISPLAY = ":99"
SIZE = "1280x800"
OUT = "/home/z/my-project/download"
LD = "/tmp/xkb/root/usr/lib/x86_64-linux-gnu"
XINJECT = "/home/z/my-project/scripts/xinject"

NAV = {
    "home": 143, "display": 199, "library": 257, "keymap": 328,
    "images": 427, "instances": 517, "settings": 580,
}
NAV_Y = 28


def shot(path):
    subprocess.run(["ffmpeg", "-y", "-f", "x11grab", "-video_size", SIZE,
                     "-i", DISPLAY, "-frames:v", "1", path],
                    check=True, capture_output=True)
    return path


def click(x, y, button=1):
    env = dict(os.environ, DISPLAY=DISPLAY, LD_LIBRARY_PATH=LD)
    subprocess.run([XINJECT, "click", str(x), str(y), str(button)],
                   check=True, env=env)
    time.sleep(0.4)


def key(ks):
    env = dict(os.environ, DISPLAY=DISPLAY, LD_LIBRARY_PATH=LD)
    subprocess.run([XINJECT, "key", hex(ks)], check=True, env=env)
    time.sleep(0.3)


def find_accent(path):
    im = Image.open(path).convert("RGB")
    w, h = im.size
    px = im.load()
    runs = []
    for y in range(14, 42):
        x = 0
        while x < w:
            r, g, b = px[x, y]
            if abs(r) < 12 and abs(g - 217) < 12 and abs(b - 255) < 12:
                x0 = x
                while x < w:
                    r, g, b = px[x, y]
                    if not (abs(r) < 12 and abs(g - 217) < 12 and abs(b - 255) < 12):
                        break
                    x += 1
                runs.append((x0, x - 1))
            else:
                x += 1
    if not runs:
        return None
    # the widest run in the top bar = the selected nav button
    runs.sort(key=lambda r: r[1] - r[0], reverse=True)
    return (runs[0][0] + runs[0][1]) // 2


def diff(a, b):
    ia, ib = Image.open(a).convert("L"), Image.open(b).convert("L")
    pa, pb = ia.load(), ib.load()
    w, h = ia.size
    n = sum(1 for y in range(0, h, 3) for x in range(0, w, 3)
            if abs(pa[x, y] - pb[x, y]) > 24)
    return n


def capture_and_verify_screen(name, expect_nav):
    p = f"/tmp/shot-{name}.png"
    click(NAV[expect_nav], NAV_Y)
    time.sleep(0.8)
    shot(p)
    acc = find_accent(p)
    ok = acc is not None and abs(acc - NAV[expect_nav]) < 45
    print(f"  {name}: nav accent at {acc} (expect ~{NAV[expect_nav]}) -> {'OK' if ok else 'FAIL'}")
    return p, ok


if __name__ == "__main__":
    results = {}
    order = ["home", "display", "library", "keymap", "images", "instances", "settings"]
    for name in order:
        p, ok = capture_and_verify_screen(name, name)
        results[name] = ok
    print("tour result:", "ALL OK" if all(results.values()) else results)
