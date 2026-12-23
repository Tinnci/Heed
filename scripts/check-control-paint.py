#!/usr/bin/env python3
"""Check the blank search-field interior in fixed gui_zoom overview screenshots.

Requires ImageMagick. This narrow pixel regression detects the diagonal border
artifact; it does not certify fonts, corner strokes, other controls or all UI.
"""

import argparse
import hashlib
import json
import math
import struct
import subprocess
from collections import Counter
from pathlib import Path


def inspect(directory, screenshots=None):
    report = json.loads((directory / "report.json").read_text())
    assert report["packaged_gui"] and report["cells"], "requires a packaged zoom report"
    results = []
    for cell in report["cells"]:
        native = cell["native"]
        scale = native["zoom"] * native["gtk_scale"]
        rect = next(
            c["rect"] for c in cell["overview"]["controls"] if c["selector"] == "#search-input"
        )
        # The fixed empty query has a four-character placeholder at the left.
        # Stay beyond its glyphs, inside the straight part of the rounded field.
        left = math.ceil((rect["left"] + max(100, rect["width"] * 0.4)) * scale)
        right = math.floor((rect["right"] - 12) * scale)
        top = math.ceil((rect["top"] + 7) * scale)
        bottom = math.floor((rect["bottom"] - 7) * scale)
        path = (screenshots or directory) / (cell["id"] + ".png")
        raw = path.read_bytes()
        assert raw[:8] == b"\x89PNG\r\n\x1a\n", path
        width, height = struct.unpack(">II", raw[16:24])
        assert [width, height] == cell["screenshot_pixels"], path
        assert 0 <= left < right <= width and 0 <= top < bottom <= height, (path, rect)
        pixels = subprocess.check_output(
            [
                "magick",
                str(path),
                "-crop",
                f"{right - left}x{bottom - top}+{left}+{top}",
                "+repage",
                "-alpha",
                "off",
                "-depth",
                "8",
                "rgb:-",
            ],
            timeout=10,
        )
        assert len(pixels) == (right - left) * (bottom - top) * 3, path
        colors = Counter(zip(pixels[::3], pixels[1::3], pixels[2::3]))
        background = colors.most_common(1)[0][0]
        unexpected = sum(
            count
            for color, count in colors.items()
            if max(abs(a - b) for a, b in zip(color, background)) > 2
        )
        results.append(
            {
                "cell": cell["id"],
                "screenshot_sha256": hashlib.sha256(raw).hexdigest(),
                "crop": [left, top, right, bottom],
                "background_rgb": background,
                "unexpected_pixels": unexpected,
                "passed": unexpected == 0,
            }
        )
    return {
        "package_sha256": report["sha256"],
        "scope": "blank search interior only",
        "passed": all(r["passed"] for r in results),
        "cells": results,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument(
        "--screenshots", type=Path, help="separately archived original PNG directory"
    )
    args = parser.parse_args()
    result = inspect(args.directory, args.screenshots)
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(
        f"{sum(r['passed'] for r in result['cells'])}/{len(result['cells'])} blank interiors clean"
    )
    raise SystemExit(0 if result["passed"] else 1)
