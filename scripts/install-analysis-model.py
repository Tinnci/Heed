#!/usr/bin/env python3
"""Explicitly install the pinned development analysis candidate; core never downloads.

Build llama-completion from ENGINE_REVISION using CPU/static flags. Pass the
resulting executable with --engine. This installer verifies --version, copies
and hashes it, then downloads only the pinned official Qwen GGUF. A local build
hash is integrity metadata, not a vendor signature or reproducible-build proof.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

ENGINE_REVISION = "23b0202a189c44a54625aadcb37a946dd1d6278d"
MODEL_REVISION = "23749fefcc72300e3a2ad315e1317431b06b590a"
MODEL_SHA256 = "9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031"
MODEL_SIZE = 639446688
MODEL_URL = (
    f"https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/{MODEL_REVISION}/Qwen3-0.6B-Q8_0.gguf"
)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        while block := f.read(1024 * 1024):
            h.update(block)
    return h.hexdigest()


def install(engine, destination):
    engine = engine.resolve(strict=True)
    if engine.stat().st_size > 128 * 1024 * 1024:
        raise ValueError("engine exceeds 128 MiB")
    # Caller explicitly supplies a trusted locally built executable. No shell.
    info = subprocess.run(
        [str(engine), "--version"], capture_output=True, timeout=10, check=True, env={"LANG": "C"}
    )
    if ENGINE_REVISION[:7].encode() not in info.stdout + info.stderr:
        raise ValueError("engine --version does not identify the pinned revision")
    if destination.exists():
        raise ValueError("destination already exists; choose a new version directory")
    destination.parent.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix=".analysis-install-", dir=destination.parent))
    try:
        os.chmod(work, 0o700)
        shutil.copyfile(engine, work / "engine")
        os.chmod(work / "engine", 0o500)
        model = work / "model.gguf"
        h = hashlib.sha256()
        size = 0
        started = time.monotonic()
        with urllib.request.urlopen(MODEL_URL, timeout=30) as response, model.open("xb") as output:
            while block := response.read(1024 * 1024):
                size += len(block)
                if size > MODEL_SIZE or time.monotonic() - started > 600:
                    raise ValueError("model download exceeds size or 600 second deadline")
                h.update(block)
                output.write(block)
        if size != MODEL_SIZE or h.hexdigest() != MODEL_SHA256:
            raise ValueError("official model size/hash mismatch")
        os.chmod(model, 0o400)
        manifest = {
            "version": 1,
            "engine_revision": ENGINE_REVISION,
            "engine_sha256": digest(work / "engine"),
            "model_revision": MODEL_REVISION,
            "model_sha256": MODEL_SHA256,
            "template": "qwen3-chatml-no-think-v1",
            "context_tokens": 4096,
            "output_tokens": 512,
            "threads": 2,
            "deadline_seconds": 120,
            "max_output_bytes": 65536,
            "memory_bytes": 3 * 1024 * 1024 * 1024,
        }
        (work / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        os.chmod(work / "manifest.json", 0o400)
        work.rename(destination)
        print(
            json.dumps(
                {
                    "installed": str(destination.resolve()),
                    "manifest": manifest,
                    "qualification": "development candidate; quality not evaluated",
                },
                indent=2,
            )
        )
    finally:
        if work.exists():
            shutil.rmtree(work)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, required=True)
    parser.add_argument("--destination", type=Path, required=True)
    args = parser.parse_args()
    install(args.engine, args.destination)
