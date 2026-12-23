# Consistent database backup

In the desktop, choose **数据维护 → 创建数据库备份**. The running core creates
`backups/heed-UUID.db` beside its database and returns the completed path. Click
the path to select/copy it. This includes the current committed database state
without releasing the profile lock or reopening/recovering the source. Export,
retention and backup buttons are mutually exclusive in this page. Closing the
dialog does not cancel an issued backup; keep the app open until it finishes.

The additive `backup_database` RPC accepts no parameters; clients cannot select
its output path. It obtains a backup plan under a short database lock, then uses a separate read-only SQLite connection for VACUUM INTO. Other clients can read while copying; the normal GUI RPC connection remains serial. One backup is admitted per runtime. The SQLite VM checks a cooperative 60-second deadline every 1000 steps, with at most three seconds of busy waiting; this cannot forcibly interrupt stalled filesystem I/O. Progress/cancellation is not available. See [local-service limits](LOCAL_APPLICATION.md).

A UUID `.db.part` is written and synced before a no-overwrite hard link publishes
`.db`. Handled failures remove the partial; a crash may leave `.part` files, which
must not be used as completed backups. Filesystems without hard links fail safely.
Directory metadata is not fsynced; no power-loss durability guarantee is made.
A lost completion receipt can leave a valid `.db`; retry creates a separate backup.
There is no automatic rotation. Save another copy outside the profile/device if
you need protection against device loss.

For a CLI backup to a chosen destination, close Heed and any CLI/core process
using the source profile, then run:

```sh
python3 scripts/heed-cli.py --db /path/to/heed.db backup --output /backup/heed-2026-09-28.db
```

The destination parent directory must exist and the file must not exist (even an
empty existing file is rejected). The core acquires its normal source profile
lock and uses SQLite `VACUUM INTO` for a standalone snapshot including committed
WAL content. It flushes the destination file before reporting success. Unix files
are created with mode 0600. No IMAP/SMTP connections are made. The CLI does not
open SQLite directly. Opening the source uses normal core migration and interrupted
operation recovery, so this is a semantic backup, not a byte-for-byte copy of the
pre-open database.

The backup includes all database tables: cached message content and metadata,
search indexes, interaction history, pending Seen operations, and frozen SMTP
submission records. It does **not** include `imap.json`, system-keyring credentials,
or future attachments stored outside SQLite. Preserve the config separately and
use credential recovery on the destination system. Backups contain private mail;
store them with the same protection as the profile.

Only use output from a command that exited successfully. A handled failure removes
the newly reserved destination; a process/power interruption can leave an incomplete
file. Existing files are never removed or overwritten. There is no automatic backup
rotation or pruning.

## Verify or recover

First open a copy of the backup offline, using a core compatible with its schema:

```sh
python3 scripts/heed-cli.py --db /backup/heed-2026-09-28.db list
python3 scripts/heed-cli.py --db /backup/heed-2026-09-28.db operation YOUR_COMMAND_ID
```

For desktop recovery, close all profile processes and preserve the entire current
profile before making changes. Use a fresh profile directory with the backup named
`heed.db` and the corresponding separately saved `imap.json`. Do not mix a restored
database with an older profile's `-wal`/`-shm` files. Re-establish credentials as
needed. Inspect offline state before reconnecting: pending operations in a backup
may be older than today's server state. Do not run original and restored profiles
against the same account concurrently. There is no automatic restore/merge command.

## Evidence and limits

`python3 scripts/test-backup.py` runs the real core/CLI, verifies source locking,
missing-source handling, overwrite refusal (including existing empty files), file
permissions, SQLite integrity, cached body/search, event equality, pending Seen
identity/state and frozen submission equality after opening the backup. The SMTP
fixture is prepared locally and is never sent. A Rust test holds the source open
with uncheckpointed WAL content and verifies that it appears in the snapshot;
a transaction-induced backup failure tests partial-output cleanup.

The same script also creates two snapshots through the running core RPC while
the source profile remains locked, rejects caller-controlled destinations, checks
permissions/integrity and restores each snapshot to verify the same data. The
transaction-failure test covers cleanup of the managed backups directory too.

These tests use temporary synthetic profiles. They do not certify power-loss
recovery, Windows filesystem permissions, or a real-account restore.

For the same regression against a bundled release core, see
[Linux package validation](PACKAGE_VALIDATION.md). The standalone suite accepts
`--core /path/to/heed-core`; this override is forwarded to every child CLI.
