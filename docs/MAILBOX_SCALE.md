# Synthetic mailbox scale baseline

Recorded measurements below belong to their named September 2026 builds. Reproduction instructions remain useful; current acceptance is tracked in [verification](CORE_REFACTOR_PROGRESS.md).

This measures the existing release core through Dovecot IMAP and framed RPC.
It is a header-sync and local-query benchmark, not real-account acceptance or a
GUI benchmark. The priority probe checks the implementation in the recorded build.

## Reproduce

Use Linux, Python 3 standard library, and the repository's existing Dovecot 2.4
test instance on `127.0.0.1:3144`. If it is not running, start it separately with
`bash scripts/run-dovecot.sh`; do not reconfigure an instance already in use.
The server must advertise UIDPLUS, MULTIAPPEND and LITERAL+.
The tool uses only the fixed synthetic account and its own random mailbox. It
creates a private profile under `.cache/`, never a user profile. Leave adequate
space for the server Maildir, database, WAL and reports (the recorded host had
892 GiB free before the full run). Do not run Python with `-O`: assertions are
part of the benchmark's correctness gates and optimized mode is rejected.

From the repository root:

```sh
cargo build --release --locked -p heed-core
python3 scripts/test-mailbox-benchmark.py --artifacts /tmp/heed-scale-v3-faults-66dd497
python3 scripts/benchmark-mailbox.py --messages 2050 --artifacts /tmp/heed-scale-v3-final-smoke-66dd497
python3 scripts/benchmark-mailbox.py --messages 100000 --artifacts /tmp/heed-scale-v3-100k-66dd497
```

Every artifact directory must be new; choose fresh names when reproducing.
Do not run the small and large benchmarks concurrently. The recorded core was
built from `66dd497c3a8f3fd1d93284b88c898e280fe3a5ee`, SHA-256
`4d66529318eb89b00aad9d1bedffd286938ae55e4e8eba1dde346525046739ab`.
Only the standalone harness, evidence and documentation changed in this work.
The report records the exact invocation, tool hash, source status, protocol and
schema, server capabilities, process IDs and machine information.

## What is measured and checked

- Data preparation APPENDs N deterministic 209-byte RFC822 messages, with 100
  senders/topics, a unique subject token per message, and a 35-byte plain-text
  body. INTERNALDATE is `1700000000 + index // 10` seconds. Repeated timestamps
  deliberately cross list page boundaries. APPENDUID receipts, UIDVALIDITY,
  UIDNEXT and the server's complete UID set establish identity; the tool does
  not assume UIDs start at 1 or are contiguous. Preparation is timed separately.
  MULTIAPPEND sends up to 100 messages per command (`--batch-size`, range 1–100),
  checking the bounded UID set in the receipt. It uses imaplib's private command
  helper because the standard library has no public MULTIAPPEND method; tags and
  reply parsing remain owned by imaplib. This setup path requires those server
  capabilities; the product still exercises its ordinary no-extension sync path.
- Initial synchronization starts a fresh core and includes spawn/handshake,
  schema creation, UID SEARCH ALL, header FETCH, parsing, FTS and durable page
  commits. `online_startup` separately records spawn/hello; it overlaps initial
  sync because the worker starts immediately. It is not an additive phase.
  The tool requires N inserts, N active identities, zero cached bodies, the
  server's UIDVALIDITY and no incomplete scan. Sampled committed counts must
  never decrease. When an intermediate state is observed, it also times a list
  RPC while synchronization is in progress.
- Completion uses a short, read-only SQLite transaction containing the status,
  last report, generation and durable sync-status event count/sequence. A new
  round must have exactly the begin/finish event pair and a newer generation,
  be idle with no unfinished range, and agree with the RPC report. This rejects
  old idle status and the gap between recent and historical ranges. It does not
  rely on queued acknowledgements or second-resolution timestamps.
- Baseline and final lists follow opaque cursors through every page (limit 100),
  checking strict `(internal_date, id)` descending order, repeated timestamps,
  no duplicate/missing identities and identity preservation after changes. Each
  UID's subject, sender and timestamp must also match its original APPEND receipt. Each
  page's latency, position and size is retained. Full traversal cost is separate
  from the cost of a single page.
- Header search covers a unique subject, a missing term, and the common term
  `Scale`. The latter matches the whole corpus but returns the newest 100;
  there is no search pagination API. Exact returned identities and order are
  checked. Each query has one first observation and 20 subsequent samples.
  “First” does not imply cold filesystem caches. No headers-only measurement
  represents a full body index.
- Repeated incrementals cover a complete historical cursor rotation. Each
  unchanged round must have zero inserts/updates/deactivations, with the complete
  identity mapping stable after the rotation. Unchanged rounds still refetch
  headers and write scan generations. The tool records recent/history ranges
  inferred from the current algorithm, persisted cursors and every round's report.
- A second rotation appends five messages and changes Seen/deletes one message
  each in early, middle, later history and the recent range. At least one change
  is beyond the next historical interval. Totals must be exactly 5/4/4; final
  RPC pages and server UID/Seen sets agree, deleted entries and their unique
  search terms disappear, and a subsequent round reports zero changes.
- After the header baseline, one retained message's body-only term must be
  absent. `fetch_body`, local read and search then succeed; exactly one body is
  cached. The online core stops and a core without IMAP configuration starts
  on the same profile. The list, body, search and identity must survive offline.
- The existing `list_priority` is called for the first time only after the
  baseline phases, followed immediately by reuse at the same source revision.
  It records costs, mode, versions and reasons; reason points must sum to the
  score. A fallback is reported as fallback and checked against the time list.
  No weights, default sort, events or scoring algorithms are changed, and these
  synthetic messages cannot establish ranking usefulness.

All query latencies include Python framing/JSON and core response transfer.
Sync timing includes up to a polling interval plus query/scheduling overhead at
the endpoint: initial observations every 500 ms, subsequent rounds every 50 ms.
SQLite observation duration is recorded; short read transactions never span a
phase, and no direct writes, checkpoints or VACUUM are used. Counts scan the
active set and add overhead; this run does not estimate observer-free throughput.
Samples may skip many 100-message commits and are not per-batch trace events.

Memory logs sample only each core PID's RSS/VmHWM every 50 ms. Python, Dovecot and
filesystem cache memory are excluded. HWM is cumulative per process; short
phases can have no sample, and sampled peaks are not exact continuous maxima.
DB/WAL/SHM sizes are logical file lengths (`st_size`), not physical allocated
blocks, sampled about every 500 ms and at phase boundaries. Closed
profiles can retain WAL/SHM; all three sizes and their sum are reported, without
claiming a checkpoint or compact database. Final integrity checking is read-only.

## Failure and cleanup behavior

The shared CLI client's 30-second RPC watchdog is unchanged. IMAP socket
inactivity is limited to 30 seconds, SQLite busy waits to 5 seconds, individual
preparation/sync/pagination phases to 1,800 seconds and the overall measurement
to 3,600 seconds (overridable). The overall signal deadline covers other phases;
cleanup runs afterward using bounded socket/process waits. These are test budgets,
not product SLAs. Automatic polling is set to 3,600 seconds so explicit
`sync_now` calls drive measured rotations without ordinary timer overlap.

`resources.json` records the exact mailbox/profile/PIDs. The tool stops its core,
tries mailbox deletion and profile removal independently, and leaves a failure
report if any phase or cleanup fails. It never stops the existing servers or
removes another mailbox. A cleanup failure retains the exact unresolved resource
in the manifest for manual recovery. SIGKILL or host failure cannot run Python
cleanup; inspect ownership before acting on such a manifest. CREATE intent is
persisted before sending the command. A lost receipt records `creation_state=unknown`;
cleanup checks only that exact mailbox. If it exists, ownership remains unresolved,
no deletion is attempted and cleanup is reported incomplete. An explicit CREATE
rejection never grants ownership. Core ownership is retained before its constructor
performs the first hello, so cancellation there can reclaim the actual child.

Raw stages, observations, RPC/page/search timings, memory and storage are saved
as JSON Lines. A complete `report.json` is atomically published only after all
checks and cleanup pass. Failures use `failure.json`; a `.tmp` file is never a
success marker. Filesystem failure can itself prevent writing evidence, so an
absent success report is not success. Cleanup and no-false-success tests include
preparation interruption, killed core, monitor failure, rejected cleanup and
report publication failure. A separate sentinel mailbox must survive the fault
replays. The cleanup-failure replay explicitly deletes its one retained mailbox
and records that recovery in `fault-results.json`.

## Recorded results

Completed on **2026-09-29 Asia/Shanghai** (the report stores UTC, starting
2026-09-28 16:15:55). The final 2,050-message smoke, seven harness regression tests
and full 100,000-message run passed. The core used protocol 1/schema 7; the harness
SHA-256 was `57abd6e66e7bc933fc0cca98f2e892152d074c0ea8fb3189327e693761da77bf`.
The host had 12 logical CPUs, 24,609,408 KiB total RAM and 23,464,932 KiB available
at startup; both profile and server storage were ext4.

| Observation | 2,050-message smoke | 100,000-message baseline |
| --- | ---: | ---: |
| Preparation (separate from sync) | 2.611 s | 170.826 s / 20,900,000 RFC822 bytes |
| Spawn through initial sync idle | 0.543 s | 7.248 s |
| Startup/hello (included above) | See raw report | 0.031 s |
| Full baseline list traversal | See raw report | 3.041 s / 1,000 pages |
| Baseline page median / p95 | See raw report | 2.845 / 4.949 ms |
| First / last baseline page | See raw report | 0.656 / 5.355 ms |
| First 10 / last 10 pages, median | See raw report | 0.494 / 5.351 ms |
| Unique / common / missing search, subsequent median | See raw report | 0.189 / 71.721 / 0.181 ms |
| Unchanged full history rotation | 2 rounds / 0.157 s | 99 rounds / 25.544 s |
| Changed full history rotation | 2 rounds | 100 rounds / 25.784 s |
| Existing priority first build / reuse | 11.147 / 1.772 ms | 923.046 / 142.410 ms |
| Online core observed HWM | 11,720 KiB | 47,188 KiB |

Percentiles use nearest rank. The common term matches all 100,000 baseline
headers; its 100 returned rows are the exact newest matching identities. First
observations were 0.538 / 71.185 / 0.492 ms (unique/common/missing), followed by
20 recorded measurements each. The synchronized corpus had zero cached bodies.
At 3,700 committed messages the list RPC returned successfully in 1.135 ms during
initial sync. The small smoke finished too quickly to observe that intermediate
state; it is not claimed as separate evidence for this behavior.

Rotation seconds above are the sum of each `sync_now` request through verified
completion, including its polling/observation overhead. They exclude between-round
baseline snapshots and remote mutation setup. Stage wall times were 28.036 s
(unchanged) and 29.973 s (changed, including the post-change no-op). Each historical
interval was covered through its persisted cursor; 99 intervals sufficed before
insertion, then 100 after UIDNEXT grew to 100006. The first changed round found
5 inserts, 2 flag changes and 2 deletions; the full rotation found **5/4/4**.
The next round was **0/0/0**. Final pagination found 100,001 active messages in
3.110 s with retained identities intact and 1,000 tied timestamp page boundaries.
This accelerated service time is not a daily discovery bound. At the product's
current default 60-second poll interval, a full rotation at this UID scale means
roughly 99–100 poll intervals (99–100 minutes before adding work duration); that
is an estimate, not measured production latency.

One retained body's fetch/read/search took 150.564 / 0.264 / 0.257 ms. After an
offline restart, list/read/search took 0.631 / 0.201 / 0.286 ms, with the same
cached body and identity. Exactly one body was cached. Integrity was `ok`.
Priority returned `mode=priority`, feature/model 1 and source revision 100013;
all returned reasons summed to the score. Its first probe had the highest sampled
RSS (47,188 KiB); the pre-priority phases peaked at 12,152 KiB. The 142 ms reuse
cost remains material compared with time-list queries; this is existing behavior,
not evidence of useful prioritization or a reason to unfreeze scoring features.

| Storage boundary | Database bytes | WAL bytes | SHM bytes | Total bytes |
| --- | ---: | ---: | ---: | ---: |
| Headers synchronized | 50,237,440 | 8,132,912 | 32,768 | 58,403,120 |
| One body cached, before priority | 50,253,824 | 8,132,912 | 32,768 | 58,419,504 |
| Priority built, online core running | 83,320,832 | 36,915,232 | 98,304 | 120,334,368 |
| Online core stopped | 83,320,832 | 36,915,232 | 0 | 120,236,064 |
| Offline core stopped | 83,320,832 | 0 | 0 | 83,320,832 |

No manual checkpoint was requested. Profile/mailbox cleanup succeeded, and a
subsequent IMAP LIST found no scale or sentinel mailboxes. Both pre-existing test
servers were left running. Overall formal run time, including preparation and
cleanup, was 246.532 s.

The measurements identify candidates for later investigation: page cost increases
with depth, common-term searches cost more than selective searches, priority
build/reuse has a separate memory/storage/query cost, and old remote changes can
wait many polls. These do not establish an SLA failure or a specific query-plan
cause. No product algorithm, schema, window size or persistence semantics changed.

## Historical evidence

Earlier run details, failures and build-specific acceptance are preserved in the [Markdown archive](archive/README.md) under `docs/MAILBOX_SCALE.md`. Those results do not certify the current source. See [current verification](CORE_REFACTOR_PROGRESS.md) for the implementation baseline and remaining platform/scale limits.
