#!/usr/bin/env python3
"""Run A1 on an existing Linux package: PACKAGE --zoom-audit after --artifacts NEW_DIR."""

import argparse
import importlib.util
import sys
from pathlib import Path

from control_geometry import exercise

if __name__ == "__main__":
    scope = argparse.ArgumentParser(add_help=False)
    scope.add_argument("--zoom-audit")
    scope.add_argument("--zoom-widths", type=int, nargs="+")
    scope.add_argument("--gtk-scale", type=int, default=1)
    args, _ = scope.parse_known_args()
    if args.zoom_audit != "after" and "--help" not in sys.argv:
        scope.error("this geometry matrix requires --zoom-audit after")
    if args.zoom_widths not in [None, [1100]] or args.gtk_scale != 1:
        scope.error("this geometry matrix uses 1100x760 at GTK scale 1")
    spec = importlib.util.spec_from_file_location(
        "control_state_gui_runner", Path(__file__).with_name("test-linux-gui.py")
    )
    runner = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(runner)
    runner.exercise_zoom = exercise
    runner.main()
