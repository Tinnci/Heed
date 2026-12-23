#!/usr/bin/env python3
"""Contrast-policy negative cases; actual CSS parsing is exercised in packaged GUI."""

import copy
import unittest
from unittest.mock import patch

from component_contrast import contrast


class FocusContrastTests(unittest.TestCase):
    def setUp(self):
        self.data = dict(
            fg=[0, 0, 0],
            bg=[255, 255, 255],
            parent=[255, 255, 255],
            outline=[0, 0, 0],
            outlineStyle="solid",
            outlineWidth=2,
            outlineOffset=2,
            focused=True,
            active=True,
            focusShadow=None,
        )

    def inspect(self, data):
        with patch("component_contrast.time.sleep"):
            return contrast(lambda _: copy.deepcopy(data), "#search-input", focus=True)

    def test_existing_outline_remains_valid(self):
        self.assertEqual(self.inspect(self.data)["focusRenderer"], "outline")

    def test_transparent_outline_without_shadow_is_rejected(self):
        self.data["outline"] = self.data["parent"]
        with self.assertRaises(AssertionError):
            self.inspect(self.data)

    def test_opaque_shadow_requires_contrast_to_parent_and_gap(self):
        self.data["focusShadow"] = dict(color=[0, 0, 0], gap=[255, 255, 255], alpha=255, width=2)
        self.assertEqual(self.inspect(self.data)["focusRenderer"], "local-shadow")
        for color, gap in [([255, 255, 255], [0, 0, 0]), ([0, 0, 0], [0, 0, 0])]:
            broken = copy.deepcopy(self.data)
            broken["focusShadow"].update(color=color, gap=gap)
            with self.assertRaises(AssertionError):
                self.inspect(broken)

    def test_unfocused_or_translucent_shadow_cannot_pass(self):
        self.data["focusShadow"] = dict(color=[0, 0, 0], gap=[255, 255, 255], alpha=255, width=2)
        for field in ["active", "focused"]:
            with self.assertRaises(AssertionError):
                self.inspect(dict(self.data, **{field: False}))
        self.data["focusShadow"]["alpha"] = 128
        with self.assertRaises(AssertionError):
            self.inspect(self.data)


if __name__ == "__main__":
    unittest.main()
