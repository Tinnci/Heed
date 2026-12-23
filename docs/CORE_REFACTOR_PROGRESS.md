# Core status and verification

Updated 2026-10-11: mail foundation `1b16e5f`, current storage schema 13; parser version 2. Module ownership is defined in [mail core architecture](../MAIL_CORE_DESIGN.md), not repeated as a migration history here.

## Implemented

Shared read/local/Sync/Seen/SMTP/Sent services; profile ownership and durable uncertainty fences; bounded IMAP operations; Unix opt-in shared owner; complete API schemas and generated clients; versioned MIME/documents/chunks/vectors; isolated workers; independent desktop cancellation; Linux x86_64 text-PDF extraction; coverage and bounded runtime diagnostics.

## Recorded local checks

| Run | Evidence / result |
| --- | --- |
| Rust workspace, default | 116 core + 20 host passed; three opt-in tests ignored |
| Rust workspace, all features | 117 core + 20 host passed; five opt-in tests ignored |
| Final follow-up target | Nine default / ten embeddings-enabled tests passed, including the runtime cancellation case added after the full workspace runs |
| Frontend | 179 tests; TypeScript/Vite build passed |
| Published API boundary | [90 checks](evidence/api-vetting/2026-10-11/summary.json); 33 methods, 14 Agent commands, 29 desktop-allowed methods; no missing schemas |
| Optional real model | Two pinned offline E5 tests passed |
| Synthetic transport | 16 native Linux TLS/socket, 14 FETCH boundary and 13 completeness cases passed |
| Static checks | Formatting, generated drift and whitespace passed; Clippy completed with six pre-existing diagnostics; dependency bundler warnings remain |

[Delivery evidence](evidence/architecture-followups/2026-10-11/summary.json) binds these runs to source/binary/log hashes. Cached logs and executables are local artifacts, not portable evidence files. The historical 2026-10-10 API report remains separate.

## Not established

Native acceptance of the current Windows/macOS GUI, equivalent worker confinement on those platforms, full dependency/security audit, calibrated retrieval quality, large-corpus latency/memory targets or complete release readiness. The historical WebKit matrix retained four baseline focus/scroll failures. The [plan](../PLAN.md) and [roadmap](INTELLIGENCE_ROADMAP.md) identify remaining work.

Durable automatic-indexing admission pause/resume and its current validation are recorded in [background intelligence](BACKGROUND_INTELLIGENCE.md). The historical counts below belong to the earlier mail-foundation build.
