#!/usr/bin/env python3
"""Reject stale screenshot evidence and incomplete focus-ring crops."""

import json
import tempfile
import unittest
from pathlib import Path

from PIL import Image
from script_modules import load_script

review = load_script("review_sheets", Path(__file__).with_name("control-review-sheets.py"))
ROOT = Path(__file__).resolve().parents[1]


class ReviewTests(unittest.TestCase):
    def test_full_ring_at_viewport_edge_and_float_rounding(self):
        rect = {"left": 16, "top": 724, "right": 89, "bottom": 756}
        box, ring = review.crop_bounds(rect, 1, (1100, 760))
        self.assertEqual(box, (8, 716, 97, 760))
        self.assertEqual(ring, (12, 720, 93, 760))
        rect["bottom"] += 0.00002
        self.assertEqual(review.crop_bounds(rect, 1, (1100, 760))[1][-1], 760)

    def test_real_clipping_is_rejected_on_each_edge(self):
        for field, value in [("left", 3), ("top", 3), ("right", 1097), ("bottom", 757)]:
            rect = {"left": 16, "top": 724, "right": 89, "bottom": 756}
            rect[field] = value
            with self.assertRaisesRegex(AssertionError, "ring clipped"):
                review.crop_bounds(rect, 1, (1100, 760))

    def test_reviewed_sheets_preserve_every_source_pixel(self):
        manifest = json.loads(
            (ROOT / "docs/evidence/control-review/2026-09-30/crop-manifest.json").read_text()
        )
        self.assertEqual(len(manifest), 8)
        count = 0
        for record in manifest:
            sheet = Image.open(record["sheet"]).convert("RGB")
            for item in record["entries"]:
                source = Image.open(item["source"]).convert("RGB").crop(item["crop_box"])
                self.assertEqual(sheet.crop(item["sheet_box"]).tobytes(), source.tobytes())
                count += 1
        self.assertEqual(count, 64)

    def test_historical_stale_theme_frame_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(AssertionError, "stale theme/background"):
                review.create(
                    ROOT / "docs/evidence/control-geometry/2026-09-30", Path(temp) / "sheets"
                )


if __name__ == "__main__":
    unittest.main()
