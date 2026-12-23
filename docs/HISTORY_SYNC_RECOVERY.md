# Historical interval interruption replay

Recorded measurements below belong to their named September 2026 builds. Reproduction instructions remain useful; current acceptance is tracked in [verification](CORE_REFACTOR_PROGRESS.md).

This closes the historical-cursor failure gap left by the recent-page replay and
the successful 100,000-message rotations. It uses the actual debug core and
synthetic loopback IMAP on GreenMail and Dovecot. No product algorithm, schema,
scoring, SMTP or UI behavior changes.

## Reproduce

Use the existing test instances; the replay never starts/stops or reconfigures
them. Each scenario creates and deletes only its own mailbox and disk profile.

```sh
cargo build --locked -p heed-core
python3 scripts/test-history-harness.py --artifacts /tmp/heed-history-harness-archive-7fb971a
python3 scripts/test-history-sync.py --port 3143 --artifacts /tmp/heed-history-reviewed-7fb971a/history-3143
python3 scripts/test-history-sync.py --port 3144 --artifacts /tmp/heed-history-reviewed-7fb971a/history-3144
```

Artifact directories must be new; use fresh names on reruns. A core path can be
supplied with `--core`. All fixtures are synthetic, using the fixed local test
account; passwords and bodies are not included in state/trace evidence.

## Fault boundary and assertions

Each drop/hold scenario independently APPENDs 3,205 short messages. It checks every
APPENDUID receipt and the server's complete UID set, UIDVALIDITY and UIDNEXT;
it requires the exact layout 1..3205, UIDNEXT 3206. It fails if that layout is not
observed. An initial scan and a normal incremental round advance the historical
cursor from 1 to 1001, without directly writing SQLite.

The server then marks UIDs 1001 and 1901 Seen, and deletes UIDs 1002, 2102 and
2206. These deliberately span the target history interval (1001..2000), the next
history interval (2001..2205), and the recent interval (2206..3205).

The proxy forwards all ten recent header FETCHes. Only a header FETCH wholly
inside 1001..2000 consumes the configured skip count. It forwards the first such
page, whose exact 100 UIDs are `{1001} + 1003..1101`, then intercepts the second
page starting at 1102 **before** forwarding it upstream. UID ranges/lists use
strict numeric syntax; wildcard, partial overlap and non-header requests cannot
accidentally select the historical fault. Without a range, existing proxy
selection behavior is retained. Traces include the UID set, eligibility,
forward/interruption decision, fault and monotonic time.

For drop, the new attempt must enter `error/imap_sync_failed`. For hold, core must
still be running and the connection must still be held when SIGKILL is sent;
its exit code must be -9. A cached-body RPC works before stopping the writer.
Immediately before stopping, both cases require less than five seconds since
fault interception, below the proxy's 15-second hold timeout and the worker's
10-second error retry. The exact attempt
count and snapshot are checked before and after stopping, so a hidden retry
invalidates the replay instead of silently repairing its evidence.

After the writer stops, read-only queries prove exactly the first 100 historical
rows committed in generation 5, with cursor 1001 and incomplete scan retained.
UID 1001 is Seen; 1901 is still unread. The completed recent range has already
removed 2206; the incomplete target range retains 1002; the future range retains
2102. All 3,204 active IDs and flags are retained in `durable-facts.json`.
An offline core restart must preserve those identities/flags, the same generation,
cursor and incomplete marker. The cached body of pending deletion 1002 remains
readable through RPC. A killed attempt becomes `interrupted`; an earlier error
remains error, and neither is treated as successful synchronization.

Online recovery uses a **new generation**, rescanning recent then the same
historical interval; it does not resume a page offset or an obsolete scan token.
Completion must have a new begin/finish event pair in one read snapshot and match
the RPC report. The target interval then advances to 2001 with report 0 inserts /
1 update / 1 deletion. The next history interval removes 2102 and wraps to 1,
reporting 0/0/1; a further round is 0/0/0. The final 3,202 UIDs and exact Seen set
match the server, with all retained local IDs unchanged. A separately cached
retained message (1901) remains readable with the same ID after another offline
restart. Final SQLite integrity must be `ok`.

## Tool checks and compatibility

Seven tests in `test-history-harness.py` exercise the same proxy, snapshot and
completion functions used by this replay: strict range/header/skip/default
selection; rejection of old idle, interval gaps and extra attempts; a concurrent
WAL commit between snapshot queries; initialization failure; first-hello
cancellation of an actual core; independent cleanup failure/recovery; and atomic
publication failure. The startup test's IMAP preparation is a stub, explicitly
separate from the actual-server matrix. The deliberately retained cleanup-failure
profile is removed by its test and the recovery is recorded.

Only successful checks **and** cleanup publish `report.json`. Failures have a
separate record and nonzero exit. Profiles are created inside the guarded lifetime;
core ownership precedes the first hello. Cleanup independently attempts core,
proxy, thread, mailbox, profile and manifest handling. CREATE intent is recorded;
an unknown receipt grants no deletion rights. SIGKILL of the test harness itself
cannot execute Python cleanup; its exact resource manifest supports manual review.
Never delete all matching mailbox names to recover an interrupted test.

RPC uses the unchanged CLI's 30-second watchdog; IMAP client calls use 10-second
socket timeouts. Preparation is limited to 180 seconds per scenario, completed
sync waits to 20 seconds, and proxy interception to 15 seconds. These are test
budgets, not production latency promises. Normal polling is set to 3,600 seconds;
the pre-stop time bound and unchanged post-stop snapshot separately detect
interference from error retry.

The shared proxy's consumers were checked. Original sync recovery, recent-page
recovery, Seen receipt loss and connected-read-stall scripts are rerun on both
servers. `gui_online.py` uses the same default `drop_persistent` path; the matching
logic has no range by default, and its repeated-drop selection is checked by the
helper tests. No GUI/packaging change is involved, so the full GUI suite is not
claimed as rerun.

## Results and evidence

All four scenarios passed on 2026-09-29, using GreenMail 2.1.14 and Dovecot
2.4.1-4 (7d8c0e5759). Each case used its own 3,205-message mailbox and profile.
Times include preparation and observation; they are not performance benchmarks.

| Server / port | Fault | Preparation (s) | Entire case (s) | Fault to pre-stop check (s) | SIGKILL exit |
| --- | --- | ---: | ---: | ---: | ---: |
| GreenMail / 3143 | drop | 143.556 | 166.874 | 0.023109 | — |
| GreenMail / 3143 | hold | 141.991 | 165.300 | 0.001614 | -9 |
| Dovecot / 3144 | drop | 16.512 | 18.999 | 0.022667 | — |
| Dovecot / 3144 | hold | 16.085 | 18.543 | 0.001327 | -9 |

The raw field `fault_to_stop_seconds` is sampled just before the final snapshot
check and stop call, not after process exit. The snapshot is checked again after
exit; all four retained the same attempt, generation, cursor and flags evidence.
Both held connections were still held at SIGKILL, and both processes exited -9.

Each replay preserved 100 committed historical rows at generation 5 / cursor
1001. Recovery, the following interval and the final unchanged round ended at
generations 7/9/11 and cursors 2001/1/1001, with reports 0/1/1, 0/0/1 and 0/0/0.
All 3,202 final identities and the exact Seen set matched the server; cached
reading survived the specified offline restarts. All four cleanups succeeded.
An additional read-only postcheck found the exact mailboxes and recorded core
PIDs absent. Existing IMAP servers were left running.

The four compatibility scripts listed above passed on **both** servers (eight
commands). Seven helper tests passed, including a final run with retained output.
The work-item baseline also passed `cargo test --workspace` (39 passed, two
isolated native-credential tests ignored), `npm test` (60 passed), `npm run build`
and `cargo build --locked -p heed-core`. No product code changed during this item.

Versioned evidence is in [evidence/history-sync/2026-09-29](evidence/history-sync/2026-09-29/README.md):

- [GreenMail report](evidence/history-sync/2026-09-29/3143-report.json) and
  [Dovecot report](evidence/history-sync/2026-09-29/3144-report.json) record source
  HEAD, dirty status, exact command, server version and executable/script hashes.
- Per-port command records retain exit codes and durations; the raw archive holds
  full states, FETCH traces, persisted identities/flags, cleanup manifests and
  logs. [SHA256SUMS](evidence/history-sync/2026-09-29/SHA256SUMS) verifies the files.
- Earlier failed/interrupted attempts are kept separately from final acceptance.
  The first drop runs rejected an old persisted error before the new worker began;
  the runner now rejects only an error from a new attempt. Both failed runs cleaned
  up. One later GreenMail runner disappeared during preparation; its exact mailbox
  and profile were manually removed and recorded, with no recovery result claimed.
  An intermediate Dovecot pass predates the final assertions and is not acceptance.

Final source HEAD was `7fb971ab80c0794e19502b75514dab18d472a8c0` plus these test
changes. The tested debug core SHA-256 is
`e8cb7219434e824ef999a73c31f436a5229191b848aacd430c5d9b05c21fa98a`;
history script `bf6d7e869c89cb1acc7cabdd19948607a93bf92fe0d8e2e7138a116209b9374a`;
shared proxy `adcd179322039f23b761b26e1ae538212b5077841133abbc4bd6b2c2603ab297`.

This covers interruption before the second historical header FETCH, at a
noninitial cursor. It does not simulate interruption inside the final SQLite
transaction, every response anomaly, epoch changes during FETCH, Windows
sleep/wake, production-provider behavior or real account use. The recorded benchmark does not certify current source or daily-use acceptance.
