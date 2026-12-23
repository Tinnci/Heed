# Mail core architecture

Updated 2026-12-22; mail foundation `1b16e5f`, current storage schema 17 and parser version 3. Heed is a modular monolith: one owner per profile, a versioned local API and isolated derived-work subprocesses. Rust and SQLite remain the current implementation choices; there is no requirement for a distributed service, plugin framework or additional JavaScript runtime.

```mermaid
flowchart LR
    Clients[CLI / desktop host] --> Runtime[CoreRuntime and RPC contracts]
    Runtime --> Mail[Read / Local / Sync / Seen / SMTP / Sent services]
    Runtime --> Content[Content / retrieval services]
    Mail --> Ports[Complete-query and atomic-transaction ports]
    Content --> Ports
    Ports --> DB[SQLite profile]
    Mail --> Network[IMAP / SMTP adapters]
    Content --> Workers[Parser / embedding workers]
```

## Ownership and invariants

| Responsibility | Current owner / invariant |
| --- | --- |
| Remote identity | Account + mailbox + UIDVALIDITY + UID; local entry ID addresses a mailbox copy. RFC Message-ID is an optional correlation hint, never a global key. |
| Synchronization | Network fetch outside database locks; facts and progress commit together. A FETCH page must cover requested UIDs exactly once. Only complete observations confirm deletion or advance the relevant interval. |
| Local intent | Command ID, identity validation, durable intent and change log share a transaction. Replayed IDs return the original receipt; changed payloads conflict. |
| Seen execution | Persistent FIFO per entry; unrelated entries can progress. `in_flight` precedes STORE. Unknown results are read back, not blindly written again. |
| SMTP | Envelope, MIME bytes and Message-ID freeze before submission. DATA uncertainty remains unknown; accepted does not mean delivered. |
| Sent copy | Explicit `manual_append` is separate from SMTP. Unknown APPEND is reconciled by Message-ID and exact MIME; no match does not authorize another APPEND. |
| Content | Immutable raw MIME and source versions; parser/model identities and leases fence derived publication. Derived retries never retry remote writes. |
| Clients | Coarse application calls, bounded frames, stable errors and capability negotiation. Desktop has an explicit allowlist and independent control connection. |

Shared store adapters own SQL, locks and revision checks. Application services receive complete operations rather than callbacks exposing an arbitrary `Database`. Compatibility wrappers and some domain record declarations remain in storage modules. Network I/O, parsing, inference and long backups execute outside the main SQLite mutex. Priority rebuilding still has a long-lock limitation.

## Implemented boundaries

- `runtime.rs`: profile lifetime, worker slots and scheduling; explicit parser executable for library callers.
- `application.rs` / `local_application.rs`: validated cached reads, local intent, events and maintenance.
- Sync/Seen/SMTP/Sent services and ports: independent remote failure/receipt semantics.
- `content_ports.rs`: content reads, derived transactions, retry and semantic snapshot/scan/hydration.
- `content_service.rs` / `semantic_service.rs`: bounded orchestration and retrieval policy.
- `content_store.rs` / `semantic_store.rs`: SQLite adapters, durable jobs and version fences.
- `parse_worker.rs` / `embedding.rs`: subprocess lifecycle; Linux parser confinement is distinct from embedding resource limits.
- `shared/core-protocol.json`: API schemas, capabilities and Agent projections; generated client artifacts have drift checks.

## Current limits and future design

The default desktop uses exclusive stdio. Unix shared-owner mode is opt-in; configuration lifecycle, Windows IPC and default activation are unfinished. Current account/mailbox support is narrower than a full multi-account mail client. OAuth, MOVE/archive, QRESYNC/CONDSTORE, IDLE, server-managed Sent and thread intelligence are future capabilities, not assumptions about existing code.

[Remote execution](docs/REMOTE_EXECUTION.md), [content](docs/CONTENT_PIPELINE.md), [local services](docs/LOCAL_APPLICATION.md) and the [intelligence roadmap](docs/INTELLIGENCE_ROADMAP.md) describe budgets and extension points. SQLite schema 17 rejects newer unsupported databases; rollback uses an appropriate pre-upgrade backup. Raw content and unresolved operations are not disposable derived indexes.

Protocol references: [IMAP](https://www.rfc-editor.org/rfc/rfc3501.html), [MOVE](https://www.rfc-editor.org/rfc/rfc6851.html), [UIDPLUS](https://www.rfc-editor.org/rfc/rfc4315.html), [SMTP](https://www.rfc-editor.org/rfc/rfc5321.html), [submission TLS](https://www.rfc-editor.org/rfc/rfc8314.html). These describe protocol semantics, not implemented feature coverage.

Automatic indexing has a durable admission pause distinct from cancellation; explicit indexing and mail operations remain available. See [background intelligence](docs/BACKGROUND_INTELLIGENCE.md) for current controls, analysis artifact contracts and staged acceptance gates.
