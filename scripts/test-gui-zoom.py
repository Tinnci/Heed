#!/usr/bin/env python3
"""Test actual preload isolation/rejection plus same-cell report validation."""

import json
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from gui_zoom import current_report, exercise, validate_cells


class ReportTests(unittest.TestCase):
    def test_missing_duplicate_and_unexpected_cells_fail(self):
        cells = [
            dict(id=f"720-z{z}-{theme}")
            for z in [100, 125, 150, 200]
            for theme in ["light", "dark"]
        ]
        validate_cells(cells, [720])
        for broken in [
            cells[:-1],
            cells + cells[:1],
            cells[:-1] + cells[:1],
            cells[:-1] + [dict(id="900-z200-dark")],
        ]:
            with self.assertRaises(AssertionError):
                validate_cells(broken, [720])

    def test_first_cell_and_partial_failure_are_persisted(self):
        with tempfile.TemporaryDirectory() as directory:
            artifacts = Path(directory)
            for partial in [False, True]:

                def fail(*args):
                    result = args[-1]
                    if partial:
                        result["cells"].append({"id": "720-z100-light"})
                        result["current"] = {
                            "cell": "720-z100-dark",
                            "phase": "native interactions",
                        }
                    raise TimeoutError("intentional test timeout")

                with patch("gui_zoom._exercise", side_effect=fail):
                    with self.assertRaises(TimeoutError):
                        exercise(*([None] * 14), artifacts, None, 1)
                result = json.loads((artifacts / "partial.json").read_text())
                self.assertFalse(result["passed"])
                self.assertEqual(result["error"], "intentional test timeout")
                self.assertEqual(len(result["cells"]), int(partial))
                self.assertEqual(
                    result["current"]["phase"],
                    "native interactions" if partial else "initialization",
                )

    def test_identity_dimensions_and_generation(self):
        expected = dict(
            pid=12,
            run="a" * 32,
            generation=3,
            zoom=2,
            gtk_scale=1,
            allocated_width=720,
            allocated_height=500,
            target="view",
        )
        report = dict(expected, text_only=False, count=1)
        viewport = dict(width=360, height=250)
        self.assertTrue(current_report(report, expected, viewport))
        for k, v in dict(
            pid=13,
            run="b" * 32,
            generation=2,
            zoom=1,
            gtk_scale=2,
            allocated_width=1100,
            allocated_height=760,
            target="other",
            count=2,
            text_only=True,
        ).items():
            self.assertFalse(current_report(dict(report, **{k: v}), expected, viewport), k)
        self.assertFalse(current_report(report, expected, dict(width=359, height=250)))
        with self.assertRaises(AssertionError):
            current_report({"error": "ambiguous-webviews"}, expected, viewport)

    def test_native_probe(self):
        with tempfile.TemporaryDirectory(prefix="heed-zoom-probe-test-") as directory:
            root = Path(directory)
            source = root / "window.c"
            app = root / "window"
            lib = root / "probe.so"
            source.write_text("""#include <webkit2/webkit2.h>
int main(int argc,char **argv){gtk_init(&argc,&argv);GtkWidget*w=gtk_window_new(GTK_WINDOW_TOPLEVEL),*box=gtk_box_new(GTK_ORIENTATION_VERTICAL,0);gtk_container_add(GTK_CONTAINER(w),box);for(int i=0;i<(argc>1?2:1);i++)gtk_box_pack_start(GTK_BOX(box),webkit_web_view_new(),TRUE,TRUE,0);gtk_widget_show_all(w);gtk_main();return 0;}""")
            flags = subprocess.check_output(
                ["pkg-config", "--cflags", "--libs", "webkit2gtk-4.1"], text=True
            ).split()
            subprocess.run(["cc", "-o", str(app), str(source), *flags], check=True)
            subprocess.run(
                [
                    "cc",
                    "-shared",
                    "-fPIC",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-o",
                    str(lib),
                    str(Path(__file__).with_name("gui_zoom_probe.c")),
                    *flags,
                ],
                check=True,
            )
            base = {k: v for k, v in os.environ.items() if not k.startswith("HEED_")}
            base.update(
                LD_PRELOAD=str(lib),
                HEED_GUI_ZOOM_EXE=str(app),
                HEED_GUI_ZOOM_REQUEST=str(root / "request"),
                HEED_GUI_ZOOM_REPORT=str(root / "report"),
                HEED_GUI_ZOOM_OWNER=str(root / "owner"),
                HEED_GUI_ZOOM_RUN="a" * 32,
            )
            processes = []

            def launch(env, args=()):
                p = subprocess.Popen(
                    [str(app), *args], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
                )
                processes.append(p)
                return p

            def until(check):
                for _ in range(100):
                    if check():
                        return
                    time.sleep(0.05)
                self.fail("native probe timeout")

            try:
                for env in [
                    {k: v for k, v in base.items() if k != "HEED_GUI_ZOOM_EXE"},
                    dict(base, HEED_GUI_ZOOM_EXE="/wrong"),
                ]:
                    p = launch(env)
                    time.sleep(0.3)
                    self.assertFalse((root / "owner").exists())
                    p.terminate()
                    p.wait()
                p = launch(base)
                until(lambda: (root / "owner").exists())
                self.assertEqual(int((root / "owner").read_text()), p.pid)
                q = launch(base)
                time.sleep(0.3)
                self.assertEqual(int((root / "owner").read_text()), p.pid)
                for text in [
                    f"{q.pid} 1 1",
                    f"{p.pid} 1 3",
                    f"{p.pid} 0 1",
                    f"{p.pid} 1 nan",
                    f"{p.pid} 1 1 junk",
                ]:
                    (root / "request").write_text(text)
                    time.sleep(0.2)
                    self.assertFalse((root / "report").exists(), text)
                (root / "request").write_text(f"{p.pid} 2 1.5")
                until(lambda: (root / "report").exists())
                data = json.loads((root / "report").read_text())
                self.assertEqual(
                    (data["pid"], data["generation"], data["zoom"], data["count"]),
                    (p.pid, 2, 1.5, 1),
                )
                p.terminate()
                p.wait()
                q.terminate()
                q.wait()
                (root / "owner").unlink()
                (root / "report").unlink()
                p = launch(base, ["two"])
                (root / "request").write_text(f"{p.pid} 3 2")
                until(lambda: (root / "report").exists())
                self.assertEqual(
                    json.loads((root / "report").read_text())["error"], "ambiguous-webviews"
                )
            finally:
                for p in processes:
                    if p.poll() is None:
                        p.terminate()
                        p.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
