#!/usr/bin/env python3
"""Explicitly download a pinned public E5 model; mail content is never transmitted.

The output is a separate local asset directory, not a profile database. Runtime inference
loads only these files; fastembed's online model hub feature is disabled in Heed.
"""

import argparse
import hashlib
import json
import os
import shutil
import tempfile
import urllib.request
from pathlib import Path

REPO = "intfloat/multilingual-e5-small"
REVISION = "614241f622f53c4eeff9890bdc4f31cfecc418b3"
FILES = {
    "model.onnx": (
        470268510,
        "sha256",
        "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665",
    ),
    "tokenizer.json": (
        17082730,
        "sha256",
        "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
    ),
    "config.json": (653, "git_sha1", "698e598c24523f3857295b11abec0703d19ea180"),
    "special_tokens_map.json": (167, "git_sha1", "e0b1d18ecd0ae4ff1d47bd297d910c0cf83e504b"),
    "tokenizer_config.json": (443, "git_sha1", "059214673d9d6d2ee319411e2ffec8c024b816d5"),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, required=True)
    args = parser.parse_args()
    destination = args.destination.absolute()
    if destination.exists():
        parser.error("destination already exists; select an unused directory")
    destination.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=".heed-model-", dir=destination.parent))
    os.chmod(staging, 0o700)
    try:
        hashes = {}
        for name, (expected_size, algorithm, expected_hash) in FILES.items():
            url = f"https://huggingface.co/{REPO}/resolve/{REVISION}/onnx/{name}"
            sha256 = hashlib.sha256()
            git_hash = hashlib.sha1(f"blob {expected_size}\0".encode())
            count = 0
            print(f"Downloading pinned {name}: {expected_size} bytes", flush=True)
            with (
                urllib.request.urlopen(url, timeout=30) as response,
                staging.joinpath(name).open("xb") as output,
            ):
                while chunk := response.read(1024 * 1024):
                    count += len(chunk)
                    if count > expected_size:
                        raise ValueError(f"{name} exceeds pinned size")
                    sha256.update(chunk)
                    git_hash.update(chunk)
                    output.write(chunk)
                    if count // (32 * 1024 * 1024) != (count - len(chunk)) // (32 * 1024 * 1024):
                        print(f"{name}: {count}/{expected_size} bytes", flush=True)
                output.flush()
                os.fsync(output.fileno())
            actual = sha256.hexdigest() if algorithm == "sha256" else git_hash.hexdigest()
            if count != expected_size or actual != expected_hash:
                raise ValueError(f"{name} does not match pinned content")
            hashes[name] = dict(sha256=sha256.hexdigest(), bytes=count)
        identity = dict(
            model_name=REPO,
            revision=REVISION,
            dimension=384,
            pooling="mean",
            normalization="l2",
            preprocessing="e5-prefix-window-v1",
            max_tokens=512,
            overlap_chars=64,
            files=hashes,
        )
        model_id = hashlib.sha256(
            json.dumps(identity, sort_keys=True, separators=(",", ":")).encode()
        ).hexdigest()
        manifest = dict(
            schema_version=1,
            model_id=model_id,
            identity=identity,
            source=f"https://huggingface.co/{REPO}/tree/{REVISION}",
            license="MIT",
        )
        staging.joinpath("manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        # This model's MIT attribution is retained with the externally downloaded assets.
        staging.joinpath("SOURCE.txt").write_text(
            f"{REPO}\nRevision: {REVISION}\nSource: {manifest['source']}\nLicense: MIT (model card)\n"
        )
        staging.rename(destination)
        print(
            json.dumps(
                dict(
                    directory=str(destination),
                    model_id=model_id,
                    bytes=sum(v["bytes"] for v in hashes.values()),
                )
            )
        )
    finally:
        if staging.exists():
            shutil.rmtree(staging)


if __name__ == "__main__":
    main()
