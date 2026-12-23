"""Filesystem/process checks for synthetic profile GUI acceptance on Linux."""

import hashlib
from pathlib import Path


def snapshot(root):
    return {
        str(p.relative_to(root)): "directory"
        if p.is_dir()
        else hashlib.sha256(p.read_bytes()).hexdigest()
        for p in root.rglob("*")
    }


def inspect_core_profile(app, core, profile, executable_pids):
    desktops, cores = executable_pids(app), executable_pids(core)
    if len(desktops) != 1 or len(cores) != 1:
        raise RuntimeError("waiting for one actual desktop and core")
    pid = next(iter(cores))
    database = (profile / "heed.db").resolve(strict=True)
    matches = []
    for fd in (Path("/proc") / str(pid) / "fd").iterdir():
        try:
            if fd.resolve(strict=True) == database:
                matches.append(fd.name)
        except OSError:
            pass
    if not matches:
        raise RuntimeError("actual core must hold the selected database before it is stopped")
    return {"desktop_pid": next(iter(desktops)), "core_pid": pid, "selected_database_open": True}
