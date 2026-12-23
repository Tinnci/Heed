#!/usr/bin/env python3
"""Create lossless, unscaled A5 comparison sheets; this makes no visual verdict."""

import argparse
import hashlib
import json
import math
import re
from pathlib import Path

from control_geometry import compare
from PIL import Image, ImageDraw


def crop_bounds(rect, zoom, size):
    r = rect
    ring = (
        math.floor((r["left"] - 4) * zoom),
        math.floor((r["top"] - 4) * zoom),
        math.ceil((r["right"] + 4) * zoom - 0.001),
        math.ceil((r["bottom"] + 4) * zoom - 0.001),
    )
    assert 0 <= ring[0] < ring[2] <= size[0] and 0 <= ring[1] < ring[3] <= size[1], (
        "ring clipped",
        ring,
    )
    box = (
        max(0, math.floor((r["left"] - 8) * zoom)),
        max(0, math.floor((r["top"] - 8) * zoom)),
        min(size[0], math.ceil((r["right"] + 8) * zoom)),
        min(size[1], math.ceil((r["bottom"] + 8) * zoom)),
    )
    return box, ring


def create(evidence, output):
    reports = {
        name: json.loads((evidence / name / "report.json").read_text())
        for name in ["original", "final"]
    }
    compare(reports["original"], reports["final"])
    sources = json.loads((evidence / "screenshots.json").read_text())
    lookup = {(s["package"], Path(s["path"]).name): s for s in sources}
    assert len(sources) == len(lookup) == 64
    output.mkdir(parents=True, exist_ok=False)
    manifest = []
    for index, cell in enumerate(reports["original"]["cells"]):
        crops = []
        entries = []
        for row, state in enumerate(cell["states"]):
            for col, name in enumerate(["original", "final"]):
                other = reports[name]["cells"][index]
                assert other["id"] == cell["id"]
                sample = other["states"][row]
                assert (sample["selector"], sample["state"]) == (state["selector"], state["state"])
                source = lookup[name, sample["screenshot"]]
                path = Path(source["path"])
                assert hashlib.sha256(path.read_bytes()).hexdigest() == source["sha256"]
                im = Image.open(path).convert("RGB")
                assert im.size == (1100, 760)
                r = sample["computed"]["rect"]
                zoom = other["native"]["zoom"]
                expected = tuple(
                    map(
                        int,
                        re.fullmatch(
                            r"rgb\((\d+), (\d+), (\d+)\)", sample["computed"]["paint"]["background"]
                        ).groups(),
                    )
                )
                # Empty right padding, inside the control; detects stale opposite-theme frames.
                anchor = (
                    round((r["right"] - 5) * zoom),
                    round((r["top"] + r["height"] / 2) * zoom),
                )
                actual = im.getpixel(anchor)
                assert actual == expected, (
                    "stale theme/background",
                    cell["id"],
                    sample["selector"],
                    anchor,
                    actual,
                    expected,
                )
                # Require the full 4 CSS px outer ring; crop up to 8px context within the screenshot.
                box = (
                    math.floor((r["left"] - 8) * zoom),
                    math.floor((r["top"] - 8) * zoom),
                    math.ceil((r["right"] + 8) * zoom),
                    math.ceil((r["bottom"] + 8) * zoom),
                )
                requested = box
                box, ring = crop_bounds(r, zoom, im.size)
                crop = im.crop(box)
                crops.append((row, col, crop))
                entries.append(
                    dict(
                        package=name,
                        selector=sample["selector"],
                        state=sample["state"],
                        source=str(path),
                        source_sha256=source["sha256"],
                        crop_box=list(box),
                        requested_context_box=list(requested),
                        ring_box=list(ring),
                        background_anchor=list(anchor),
                        background_rgb=list(actual),
                        zoom=zoom,
                        gtk_scale=other["native"]["gtk_scale"],
                        rect=r,
                        scroll=sample["computed"]["scroll"],
                        viewport=sample["computed"]["viewport"],
                    )
                )
        width = max(c.width for _, _, c in crops)
        height = max(c.height for _, _, c in crops)
        sheet = Image.new("RGB", (2 * (width + 12), 4 * (height + 28) + 28), (190, 190, 190))
        draw = ImageDraw.Draw(sheet)
        draw.text(
            (4, 4), cell["id"] + " | original (left), final (right) | 1:1 pixels", fill="black"
        )
        for (row, col, crop), entry in zip(crops, entries):
            x = col * (width + 12) + 4
            y = 28 + row * (height + 28)
            draw.text((x, y), entry["selector"] + " " + entry["state"], fill="black")
            sheet.paste(crop, (x, y + 18))
            entry["sheet_box"] = [x, y + 18, x + crop.width, y + 18 + crop.height]
        target = output / (cell["id"] + ".png")
        sheet.save(target)
        manifest.append(
            dict(
                cell=cell["id"],
                sheet=str(target),
                sha256=hashlib.sha256(target.read_bytes()).hexdigest(),
                size=list(sheet.size),
                resampled=False,
                entries=entries,
            )
        )
    (output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    create(args.evidence, args.output)
