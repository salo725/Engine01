#!/usr/bin/env python3
"""Locate the active (accent-filled) nav button in an Engine01 screenshot.
The selected nav button is filled with ACCENT cyan (0,217,255); scan the top
bar row for runs of that color and report x ranges + center."""
import sys
from PIL import Image

ACCENT = (0, 217, 255)

def accent_runs(path, y0=10, y1=44):
    im = Image.open(path).convert("RGB")
    w, h = im.size
    px = im.load()
    runs = []
    # scan multiple rows; a run appearing consistently across rows is the button
    for y in range(y0, min(y1, h)):
        x = 0
        while x < w:
            r, g, b = px[x, y]
            if abs(r - ACCENT[0]) < 12 and abs(g - ACCENT[1]) < 12 and abs(b - ACCENT[2]) < 12:
                x0 = x
                while x < w:
                    r, g, b = px[x, y]
                    if not (abs(r - ACCENT[0]) < 12 and abs(g - ACCENT[1]) < 12 and abs(b - ACCENT[2]) < 12):
                        break
                    x += 1
                runs.append((y, x0, x - 1, (x0 + x - 1) // 2))
            else:
                x += 1
    return runs

if __name__ == "__main__":
    path = sys.argv[1]
    runs = accent_runs(path)
    if not runs:
        print("NO_ACCENT_BUTTON")
    else:
        # merge runs from different rows into columns
        cols = {}
        for y, x0, x1, cx in runs:
            key = (x0 // 40, x1 // 40)
            cols.setdefault(key, []).append((x0, x1))
        for key, v in cols.items():
            x0 = min(a for a, _ in v)
            x1 = max(b for _, b in v)
            print(f"accent x={x0}..{x1} center={(x0 + x1) // 2}")
