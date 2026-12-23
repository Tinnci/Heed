# Heed CLI and desktop capability contract

Both clients address the same local message IDs, cached content, operation IDs and
core-owned state. Local acceptance is not remote confirmation. JSON state codes
remain stable for automation; user-facing meaning comes from
`shared/operation-states.json` version 1.

| Capability | CLI | Desktop | Current boundary |
| --- | --- | --- | --- |
| Chronological list / cached read / search | list/read/search | list/reader/search | Same core queries; CLI paging explicit |
| Body fetch | read --fetch | on demand online | Requires configured credentials |
| Seen/Unseen | seen/unseen | reader action | Offline intent is durable; no automatic overwrite of pending intent |
| Operation state | operation; --explain adds shared meaning | reader status | CLI query is offline and does not run sync |
| Synchronization | sync: one bounded round | background polling / sync button | Same reconciliation, different process lifetime |
| Sync error meaning | status --explain | sync details | `shared/sync-errors.json` v1; explanation does not change retry policy |
| Open events | read --record-open | automatic completed selection | CLI scripts do not imply human interaction |
| Shown events | not produced by listing | foreground visibility rule | Terminal output is not screen exposure evidence |
| Content / indexing | document/attachment/search/jobs RPC | attachment text/page reads and indexing stop | Global attachment/semantic search UI remains open |
| Independent control | shared-owner RPC | authenticated host control channel | Remote and derived cancellation have separate semantics |
| Event export | export-events; optional after-sequence | 数据维护 → 保存到本地 | Same JSONL v1; GUI exports all retained events through its running core, CLI requires desktop closed |
| Event retention | prune-shown, preview unless --apply | 数据维护 → 清理过期显示记录 → 预览 → 删除 | Same keep-days policy; only shown expires, durable feedback retained |
| Database backup | backup --output | 数据维护 → 创建数据库备份 | Same SQLite snapshot; GUI uses current core, CLI requires profile released |
| Credentials | config/env development entry | setup / password recovery via OS store | CLI vault onboarding not implemented |
| Priority | experimental priority command | not exposed | Experimental scores, separate from retrieval relevance |
| SMTP / raw RPC | existing development commands/RPC | no compose/send UI | Separate accepted/unknown receipts; no delivery guarantee |

This table records deliberate boundaries and remaining gaps, not a claim of full
parity. Future GUI maintenance entry points should use the same core policies,
preview/confirmation meaning and error semantics rather than independent SQL.

## Operation explanations

```sh
python3 scripts/heed-cli.py --db /path/to/heed.db operation COMMAND_ID --explain
```

Default `operation` output is unchanged. `--explain` wraps the raw operation with
`meaning_version` and `meaning` (`label`, `description`, `pending`). A missing
operation still returns null. Because this command starts an offline core, it uses
the offline description even if a config argument is supplied. The desktop chooses
wording based on whether its background worker is configured; configured does not
guarantee network reachability.

- pending: locally saved, awaiting submission/confirmation.
- in_flight: submitting, not successful yet.
- outcome_unknown: reconcile before deciding; never blindly resend.
- remote_confirmed: the target flag was confirmed at the time of observation.
- conflict: identity/state mismatch; review after sync, no automatic retry.

Unknown future state codes use a guarded explanation and are not treated as
confirmed. Descriptions do not alter core transitions, retry policy or raw codes.
The raw CLI RPC interface remains diagnostic; a shared label is not authorization
to bypass the desktop native-method allowlist.

## Synchronization details

CLI `status` and the desktop's expandable sync indicator read the same persisted
`get_sync_status` result. The GUI shows the last success, last failure, current
error code and next planned attempt, including history while offline. Sync times
are Unix seconds (interaction export timestamps are milliseconds). A previous
success does not prove current connectivity; a scheduled attempt is not a promise
that the server will be reachable. Offline core does not execute a stored retry
schedule. `imap_sync_failed` is a generic failure, not a password-error diagnosis.

The desktop queries every five seconds with at most one status refresh in flight.
A failed local RPC clears the displayed details and reports core unavailability;
it does not infer an IMAP error. A successful refresh replaces the entire view so
old error codes are not retained after recovery. No new retry policy is added.
Frontend tests exercise the presentation contract; native WebView layout and
real-network recovery acceptance remain separate work.

### Login refusal and offline CLI explanations (2026-09-29)

Only a matching tagged NO at synchronization LOGIN produces `imap_login_rejected`.
This means the server rejected that login; it does not prove the password is wrong.
BAD, BYE, timeout, wrong tag, malformed replies and errors after LOGIN remain
`imap_sync_failed`. Both sync commands and the CLI sync wrapper emit fixed error
codes instead of arbitrary server diagnostics. The worker uses the same mapping.
Retry timing remains independent of the code: 10 seconds initially, doubling to
300 seconds, then returning to the configured polling interval on success.

`status --explain` returns `{status, meaning_version, meaning}`. `status` is the
unchanged default result, including null. Only error/interrupted states have a
meaning; missing or unknown codes use the shared fallback. Running, idle, unknown
phases and null have null meaning. The GUI clears old guidance on running/success;
offline wording never claims a background retry is running.

For an offline error/interrupted record, the desktop labels the field
**历史错误代码** and explicitly says it is not evidence of the current connection.
The code value remains unchanged for copying. Online states and records without a
known failure use the ordinary label; a lost core connection clears the historical
label and displays unavailable details. This is presentation only: it does not
rewrite stored errors, run a retry or change CLI JSON/explanation semantics.

Run the Python CLI from a source checkout, retaining `scripts/heed-cli.py` and its
sibling `shared/` directory; use `--core` for another binary. Copying only the .py
file is not a supported standalone distribution. Vite embeds the shared table in
the desktop bundle. The relocated CLI contract test verifies this source layout.

Status/explain start `serve DB` without account config even when config/password
arguments or environment are supplied. They do not contact IMAP or flush operations.
Default exclusive CLI still requires the profile lock and performs startup recovery: a persisted running attempt becomes interrupted. Close the exclusive desktop before using it. Unix --shared-core can attach to the opt-in owner instead; it does not restart/recover that owner or cancel its background activity. This is an RPC query, not a SQLite read-only open.
Evidence: [sync error acceptance](evidence/sync-errors/2026-09-29/README.md).

## Maintenance capability negotiation

The desktop disables backup/export/retention until the initial core handshake
passes the base protocol, schema and reading checks. It then enables each action
only when `hello.capabilities` advertises `backup_database`, `export_interactions`
or `prune_shown_events`, respectively. A matching protocol/schema alone is not
proof of these additive methods. Missing actions are listed in the data maintenance
window with an instruction to update the complete app; supported reading and
maintenance remain available. Startup failure leaves maintenance disabled.

Checks exist both in control states and click handlers. Capability negotiation
does not replace the native RPC allowlist, guarantee future core availability or
introduce automatic retries. The frontend tests use older/malformed handshake
fixtures; packaged WebView behavior still needs live acceptance.

## Local RPC failure boundaries

The desktop accepts a reply only when it is a JSON-RPC 2.0 object with the current
numeric request ID and exactly one `result` or `error`. A null result is valid.
A valid error requires an integer code and string message: it reports an operation
error without disabling the bridge. A malformed envelope, frame/stream failure,
write failure or timeout invalidates the bridge and attempts to stop its child.
Later requests fail locally rather than reusing the damaged response stream.

Reopen Heed to recreate the core connection. Failure to receive a valid reply does
not prove an operation was rolled back; existing Seen reconciliation and maintenance
uncertainty rules still apply. There is no automatic command replay. The new Rust
checks exercise reply classification; the packaged GUI suite now additionally kills the idle core and verifies
disconnection/reopen recovery. Malformed-frame injection and mid-command pipe
failure remain separate acceptance work.


## Disconnected desktop recovery

On a failed request the UI asks the native host for `core_available`; a stopped
bridge triggers a single recovery notice, disables core-dependent actions and
suppresses competing request-error banners. A valid business error keeps the
bridge available. The already rendered body remains visible. **重新打开 Heed**
uses the existing relaunch command; there is no automatic operation replay.
Restart failure offers a deliberate retry or manual close/reopen. Capabilities
are negotiated again by the next app instance.

Data maintenance now groups backup, event export and shown cleanup into separate
collapsed sections with a fixed header/close control. Initial focus is neutral;
existing capability, preview, mutual-exclusion and uncertainty rules still apply.
