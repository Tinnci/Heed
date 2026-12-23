# Local interaction event export v1

The desktop records explicit opens (`opened`) and visible-row exposures (`shown`)
under the rule below. Existing core support for `priority_up` and `priority_down`
is unchanged. The CLI records opens only with `read --record-open`; CLI listing
and export do not create exposure events. These signals do not instrument every
user action, and synthetic test events are not real usage evidence.

## Export

In the desktop, choose **数据维护 → 保存到本地**. The host streams all retained
events into a new `events-*.jsonl` under the app profile's `exports/` directory,
and shows the completed path and record count. Click the path to select/copy it.
The core keeps its profile lock; reading and background sync can continue.
Export itself does not contact IMAP or generate interaction events. Closing the
dialog does not cancel the export; reopen it to see progress or the result.

Each attempt uses a unique, exclusively created `.jsonl.part` (Unix mode 0600).
After flushing and syncing file contents, the host publishes the final file with
a no-overwrite hard link, then removes the partial. Handled errors/cancellation
clean up the partial; a process crash can leave one. Only `.jsonl` is a completed
export. Filesystems without hard-link support return an error. Directory metadata
is not fsynced, so this is not a guarantee against power-loss directory rollback.
A lost completion receipt can leave a valid final file; retry creates another
export, without overwriting the first. Empty history creates an empty file.

The GUI currently offers full export only; use CLI for incremental cursors or a
custom destination. Close the desktop/core holding the profile lock before using
the CLI:

```sh
python3 scripts/heed-cli.py --db /path/to/mail.db export-events > events.jsonl
python3 scripts/heed-cli.py --db /path/to/mail.db export-events --after-sequence 500 > events-after-500.jsonl
```

The command stays offline and streams one compact JSON object per line to stdout
(regardless of `--pretty`). An empty export produces no lines. Treat a nonzero
exit code as an incomplete export; only advance a backup cursor after successful
completion. The cursor is the last exported sequence and applies to this profile
only. Redirect to a new file when preserving an earlier backup.

Example line:

```json
{"format_version":1,"sequence":501,"occurred_at":1790582400000,"entry_id":"local-entry-uuid","kind":"opened"}
```

`occurred_at` uses Unix epoch milliseconds for events recorded through RPC.
The exporter preserves stored values without normalizing older synthetic fixtures.
`entry_id` is a local message identity, not IMAP UID or Message-ID. It remains
attached to the old identity after mailbox recreation. It can be correlated with
the original profile and is not an anonymization guarantee.

Only these five fields are exported. No subject, body, sender/recipient address,
search text, account credentials, IMAP server config, or raw MIME is joined into
this event stream. Export is useful for event backup/replay; it does not restore
message content, profile configuration, or pending operations.

## Check a trial export without exposing message identifiers

Use Python 3.14+ on one completed UTF-8 export, while the desktop can stay open:

```sh
python3 scripts/summarize-events.py /path/to/events.jsonl --utc-offset +08:00
```

This standalone tool reads only that file; it does not open SQLite, launch core,
connect to the mailbox or change retention. It validates all five v1 fields,
integer sequence/timestamps, known event kinds and strictly increasing sequences.
Gaps from retention and incremental exports starting above 1 are valid. Duplicate
JSON keys, extra fields, blank/malformed records and lines larger than 16 KiB fail
with a nonzero exit and no summary on stdout, even after a valid prefix. Errors
name the line and reason without echoing input contents. CRLF and a final record
without a newline are accepted. Empty files produce zero counts, not trial evidence.

The v1 summary contains the exact source SHA-256, counts by kind/date, sequence
range, dates with opened events and timestamp regression count. It omits input
paths, entry IDs and individual event timestamps. Default grouping is UTC; the
explicit fixed offset supports local-day review without a platform timezone
database. Use `--utc-offset=-05:00` for a negative offset. This is a fixed offset,
not daylight-saving-aware grouping. Clock regressions are reported without
rejecting otherwise valid records; dates derive from stored timestamps.

Use the latest full export for cumulative totals from one profile. Do not concatenate
overlapping full exports; repeated/decreasing sequences are rejected. The tool cannot
identify a profile, prove a file is complete, distinguish synthetic events from real
ones, or detect missing complete lines. `provenance` is always `not_determined`.
Different profiles/partial files must not be combined just because their sequences
happen to increase. Aggregated dates and counts still reveal activity and a hash
can link identical exports, so review before sharing. Follow [SELF_USE](SELF_USE.md)

Verification: `python3 scripts/test-event-summary.py` checks malformed input,
overlapping exports, field/type restrictions, calendar offsets, empty data and
no content in reports/errors. `python3 scripts/test-event-export.py` additionally
summarizes the real core/CLI's 505-event export and its retained 504-event result.
Both are synthetic tests, not real usage.

## RPC and consistency

The additive `export_interactions` capability uses the existing v1 RPC and schema
v7. Parameters are `after_sequence` (exclusive, default 0), `through_sequence`
(optional), and `limit` (default 50, valid 1–500). The result contains `items`,
`through_sequence`, and `next_after_sequence` (null on the final page).

On the first page, omit `through_sequence` to capture the maximum stored sequence.
Use the returned value on every later page with `next_after_sequence`. This bounds
the export even if new events are appended during traversal. Each page is bounded;
both clients stream pages without holding the full history in memory. Negative cursors
and invalid limits are rejected. The core remains the only database owner.

## Retention and remaining work

The desktop **数据维护** window includes **清理过期显示记录**. Choose retention
in days (default 90, range 1–3650), then **预览**. Only after a successful,
nonempty preview does **删除过期显示记录** become available. Changing days or
closing the window invalidates the preview. The UI states that deletion is
irreversible and suggests exporting first; it does not require an export or
remove existing export files. Export and retention requests are mutually
exclusive in this desktop page, preventing cleanup during its own export.

Both clients call the same core policy. Apply recomputes the cutoff at execution
time, so the deleted count can differ from the preview. A lost apply receipt is
reported as possibly already applied, clears the preview and never automatically
retries. Preview again to inspect what remains. Closing the dialog does not cancel
an already issued RPC; reopening requires a fresh preview after it finishes.
There is no periodic cleanup setting.

Current policy: `opened`, `priority_up` and `priority_down` remain durable and
are not pruned. `shown` observations have an explicit maintenance command with a
default 90-day retention window; no automatic background deletion is enabled.

```sh
python3 scripts/heed-cli.py --db /path/to/mail.db prune-shown
python3 scripts/heed-cli.py --db /path/to/mail.db prune-shown --keep-days 90 --apply
```

Close the desktop/core owning the profile before running the CLI. The first
command previews only. `--apply` deletes eligible rows; export or back up the
profile first if you need old exposure history. `--keep-days` accepts 1–3650.
Results include `kind`, `keep_days`, `before_ms`, `dry_run`, `eligible` and `deleted`.
The core computes the cutoff from its current clock; rows strictly earlier than
that cutoff expire, while boundary and future-dated rows remain. A later apply
recomputes the cutoff, so its count can differ from an earlier preview.

The additive `prune_shown_events` RPC defaults to `{keep_days:90,dry_run:true}`.
Counting and optional deletion occur in one transaction; a nonempty deletion
emits `interaction_events_pruned` in the change stream. No sequence numbers are
reused or renumbered. Exports after pruning naturally contain gaps; concurrent
pruning can remove rows from an in-progress export, so export before cleanup.
This is logical deletion, not secure disk erasure or automatic SQLite compaction.
There is no event-import/undo command; preserve a full profile backup for recovery.

This intentionally leaves durable opens/feedback and pending operations alone,
keeps existing scoring behavior unchanged, and does not provide a global history
size bound. Scheduled pruning remains future work; desktop maintenance is explicit only.

Verification: `cargo test --workspace` covers bounded snapshot traversal with a
concurrent append, obsolete identities, empty export and invalid cursors/limits.
`python3 scripts/test-event-export.py` runs the real core/CLI offline, checks 505
records across pages, incremental export, stable repeated output, and the exact
field allowlist. Native host tests additionally verify 501-row paging, fixed
upper bounds, JSONL field restrictions, empty/repeated exports, partial cleanup
on RPC/protocol failure, Unix permissions and refusal to overwrite files. Host
tests inject RPC pages; frontend retention tests cover preview/apply ordering,
invalid/stale previews, duplicate clicks and lost receipts. Linux packaged
WebView full export, preservation across reopen/core recovery, and retention
preview/apply have passed; see [PACKAGE_VALIDATION](PACKAGE_VALIDATION.md).
The `--event-retention` GUI scenario checks changed-day/closed-preview invalidation,
two actual expired-shown deletions, old opened/feedback/recent shown preservation,
unchanged cached mail/pending Seen/previous exports, and persistence through reopen
and core recovery. Windows evidence remains unverified; the real-account trial is recorded below;
the GUI test does not inject a lost apply receipt or a crash during deletion.
The acceptance fixtures above are synthetic.

## Desktop selection consistency

The reader checks a per-selection request sequence after each asynchronous
message/body/operation lookup. `opened` means an explicit open flow reached its
committed body/operation view, including the existing offline uncached placeholder;
it does not mean reading to the end, dwell time, or evidence of ranking benefit.
Rendering, metadata expansion, theme changes and Seen refreshes do not emit it.
If a newer selection has started, the old result
cannot overwrite the reader or initiate a new opened event. Requests already sent
to core are not cancelled: body caching may still complete and previously sent
events remain valid historical records. Core loss and pagehide invalidate the
whole continuation chain as well, including Seen reconciliation and polling;
already accepted Seen/outbox work is not rolled back. An event-save error is reported separately
from successful reading. `cd desktop && npm test` (Node 24) verifies delayed reply
ordering, stale failures, message disappearance and offline/log-error separation;
these tests do not replace packaged WebView acceptance.

## Desktop shown-event rule

A row qualifies when at least 50% intersects the viewport (including ancestor
scroll clipping) continuously for 500 ms, while the document is visible and the
window has focus. IntersectionObserver supplies geometry; visibility/focus events
reset pending dwell. Backgrounding, leaving the viewport, removing a row, or
rebuilding the list cancels its pending timer. Foregrounding starts fresh
observations. The rule is a conservative exposure approximation, not eye tracking
or proof of reading; arbitrary window occlusion is not detected.

Each local message ID gets at most one RPC attempt per desktop page session,
across searches, pagination, selection redraws and sync refreshes. Restarting the
desktop starts a new session. Failed/unknown receipts are not retried within that
session because the event RPC has no idempotency key; a single warning indicates
that some observations could not be confirmed. Reading remains available. This
can undercount short exposures and redraw-interrupted dwell, by design.

Only `{entry_id, kind: "shown"}` is sent through existing core RPC, which supplies
the timestamp and sequence. No subject, sender, query text or screen geometry is
stored. Existing scoring code is unchanged. The tracker tests use controlled
observer callbacks and clocks; packaged WebView/Windows visibility behavior still
requires live acceptance.

## Historical evidence

Earlier run details, failures and build-specific acceptance are preserved in the [Markdown archive](archive/README.md) under `docs/EVENT_LOG.md`. Those results do not certify the current source. See [current verification](CORE_REFACTOR_PROGRESS.md) for the implementation baseline and remaining platform/scale limits.
