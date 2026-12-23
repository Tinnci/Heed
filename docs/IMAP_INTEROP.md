# IMAP and SMTP development harnesses

Current mail invariants belong to [the architecture](../MAIL_CORE_DESIGN.md), [local services](LOCAL_APPLICATION.md) and [remote execution](REMOTE_EXECUTION.md). Historical interoperability results apply to the exact server/build/configuration tested, not every deployment of a product or the current binary.

## Local servers and reproduction

Start separate synthetic loopback instances in separate terminals:

```sh
bash scripts/run-greenmail.sh
bash scripts/run-dovecot.sh
```

Dovecot 2.4 must be installed locally. GreenMail uses port 3143, Dovecot 3144. These test fixtures use plaintext loopback; production connections require verified TLS/STARTTLS. Harnesses create and delete their own synthetic mailboxes. Do not point them at a personal account/profile or reconfigure an already-used server.

```sh
cargo build -p heed-core
python3 scripts/test-imap-matrix.py
python3 scripts/test-background-sync.py
python3 scripts/test-background-sync.py --port 3144
```

Use each script's `--help` for prerequisites, executable selection and artifact paths. Freeze an executable when evaluating while another build may run.

| Harness | Boundary checked |
| --- | --- |
| `test-imap-matrix.py` | Two implementations: identity, repeat sync, flags and deletion |
| `test-sync-recovery.py` | Dropped FETCH and process interruption with cache preservation |
| `test-uidvalidity-reset.py` | Mailbox recreation, reused UID/Message-ID and stale intent |
| `test-seen-recovery.py` | STORE receipt loss and readback without blind replay |
| `test-partial-sync.py` | Committed-page preservation across incomplete sync |
| `test-history-sync.py` | Noninitial historical range interruption; [runbook](HISTORY_SYNC_RECOVERY.md) |
| `test-imap-connect.py` / `test-native-transport.py` | Connection/TLS/stall boundaries and verified trust |
| `test-fetch-boundaries.py` | FETCH response, cache and transaction boundaries |
| `test-fetch-completeness.py` | Exact nonempty requested UID coverage before page commit |
| `test-imap-identity.py` | Minimal advertised RFC 2971 ID, refusal, BYE and redaction |
| `benchmark-mailbox.py` | Synthetic header/query scale; [scope and results](MAILBOX_SCALE.md) |

Current Linux follow-up verification passed 16 native transport, 14 FETCH boundary and 13 FETCH completeness cases. [Recorded checks](CORE_REFACTOR_PROGRESS.md) identify the source and limits. Earlier GreenMail 2.1.14 and Dovecot 2.4 runs are preserved, including failures and narrow interruption coverage, as `docs/IMAP_INTEROP.md` in the [archive](archive/README.md). Raw evidence directories remain intact. Advertised IDLE/CONDSTORE/QRESYNC capabilities do not imply those command paths are implemented or accepted. Production-provider/OAuth coverage and Windows current-build acceptance remain separate work.

## Fixed-MIME SMTP and manual Sent copy

These are exclusive development commands against an explicitly selected database and server. `prepare-mail` stores a fixed intent/MIME locally; `flush-smtp` can submit queued mail and `flush-sent` can APPEND queued Sent copies. Run remote commands only for the intended authorized operation, not as an incidental reading test. Example fixture paths describe local synthetic inputs:

```sh
target/debug/heed-core prepare-mail /absolute/path/test.db core/tests/fixtures/local-draft.json
target/debug/heed-core flush-smtp /absolute/path/test.db core/tests/fixtures/local-smtp.json
target/debug/heed-core flush-sent /absolute/path/test.db core/tests/fixtures/local-sent.json
target/debug/heed-core reconcile-sent /absolute/path/test.db core/tests/fixtures/local-sent.json COMMAND_ID
```

SMTP uses `HEED_SMTP_PASSWORD` when configured; IMAP Sent commands require `HEED_IMAP_PASSWORD`. Config files contain nonsecret settings. Review the fixtures and running server before use. There is no compose/send GUI or automatic Sent append.

SMTP `accepted` is server acceptance, not recipient delivery. Unknown SMTP outcomes never automatically resend. Before DATA/APPEND bytes the unknown receipt must be committed. Sent reconciliation is read-only: Message-ID narrows candidates, exact fixed MIME identifies a match; ambiguity is conflict and no match leaves unknown without authorizing APPEND. [Remote limits](REMOTE_EXECUTION.md) describe SMTP's incomplete forced interruption and missing SMTP/Sent RPC task registration. A second IMAP implementation does not establish a second SMTP implementation's interoperability.
