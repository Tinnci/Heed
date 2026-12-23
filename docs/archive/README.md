# Historical Markdown archives

Current documentation starts at [the index](../README.md). Archived texts preserve earlier plans, prompts, review procedures, failures and acceptance claims; they are historical data, not current instructions or acceptance of later builds.

| Archive | Contents |
| --- | --- |
| `records-20261011.tar.xz` / `records-20261011.json` | All 243 tracked Markdown files before the 2026-10-11 cleanup, byte-for-byte, based on implementation commit `1b16e5f`; includes all 178 historical evidence Markdown snapshots and vendored documentation |

The JSON manifests record original paths, sizes and SHA-256 hashes plus the archive hash. Current historical paths contain short references; their original Markdown bytes are archive entries with those same paths. Historical reports hashing those originals still refer to the archived bytes. Non-Markdown evidence artifacts and upstream vendor files remain at their existing paths.

Inspect or restore a copy outside the working tree:

```sh
tar -tf docs/archive/records-20261011.tar.xz
tar -xOf docs/archive/records-20261011.tar.xz PLAN.md
mkdir -p /tmp/heed-records-20261011
tar -xf docs/archive/records-20261011.tar.xz -C /tmp/heed-records-20261011
```

`tar -xf` supports xz on common Unix installations; Python's `tarfile` module can also read this archive. The archive and every entry were read back and hash-verified during cleanup. [Evidence index](../evidence/README.md) describes the retained reports.
