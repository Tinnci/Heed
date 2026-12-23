# Architecture follow-up goals

2026-10-11. This is a bounded delivery ledger for the six follow-ups agreed after API vetting. The wider [intelligence roadmap](INTELLIGENCE_ROADMAP.md) remains a product programme: these changes do not implement email analysis, generation, OCR, Office extraction, model downloads, quotas or garbage collection.

Dependencies: F1 contracts and F3 ports establish the boundary; F2 control makes F4 extraction manageable; F5 exposes extraction coverage; F6 provides measurements for subsequent scale decisions. Each goal is complete only after its implementation, integration evidence and explicit limits are recorded here. Completion means verified on this Linux x86_64 workspace, not native release acceptance on every platform.

| Goal | Deliverable and acceptance | Status |
|---|---|---|
| F1 — One API owner | Every published method has input/output schemas in `shared/core-protocol.json`. Generate Agent schemas and TypeScript types; detect generated drift. CLI discovery lists RPC methods and `schema <method>` resolves them. Preserve the desktop allowlist and strict reply decoding. | Complete — verified locally |
| F2 — Independently serviceable control | Parent-authenticated loopback control bypasses the desktop's normal RPC mutex, including the Unix shared-owner proxy. Only cancellation and runtime diagnostics are permitted. Cancel queued/running derived jobs durably, clear leases, signal active workers, reject late publication, and require explicit retry. Test blocked stdio and running-worker cancellation. | Complete — verified locally |
| F3 — Content application ports | Content reads, complete derived transactions, retry and semantic snapshot/scan/hydration operations cross explicit ports. Storage adapters own locking and revision checks. Expensive workers run outside SQLite locks; compatibility entry points delegate to the port-based services. | Complete — verified locally |
| F4 — Traceable text-PDF slice | Reuse a pinned open-source parser inside the restricted worker. Extract per-page documents, search their chunks, and read a page through source/version locators. GUI exposes attachment states and paginated plain text. Test malformed attachments, confinement, search and stale versions. | Complete — verified locally |
| F5 — Truthful coverage | Manifest exposes extraction state, parser freshness and per-part counts; search/index coverage exposes parser freshness and explicitly unknown remote completeness. GUI displays the manifest status without interpreting a failed/unsupported attachment as absent evidence. | Complete — verified locally |
| F6 — Bounded diagnostics | Expose process histograms for RPC, worker startup/inference, parsing and content-store mutex wait/hold. Report profile logical storage, SQLite allocation and queue counts/oldest queued timestamps. Use fixed series/bucket bounds and retain no message content or identifiers in timing samples. | Complete — verified locally |

## Architecture and ownership

```mermaid
flowchart TD
    CLI[CLI: generated discovery] --> RPC[Core RPC contracts]
    GUI[GUI: generated types and selection controller] --> RPC
    GUI --> Control[Independent authenticated control]
    Control --> Runtime[Profile runtime and cancellation generation]
    RPC --> Services[Content and semantic application services]
    Runtime --> Services
    Services --> Ports[Complete transaction and snapshot ports]
    Ports --> SQLite[SQLite adapters and durable lease fences]
    Services --> Workers[Parser and embedding subprocesses]
    Workers --> Results[Derived documents, chunks and vectors]
    Results --> SQLite
```

Schema 12 adds nullable document page numbers. Parser version 2 deliberately invalidates old derived content identities; the existing parser-version queueing path rebuilds cached sources. Immutable raw MIME, pending remote receipts and mailbox identities are preserved. A source version fences reader continuations, while semantic scans additionally fence profile/content/model revisions.

Cancelled derived jobs use the existing `failed` state with stable `TASK_CANCELLED` code and a cleared lease. This avoids conflating cancellation with success or introducing a partially supported new job state. Existing explicit retry creates a fresh lease. A generation change stops active parser/model waits; source and lease checks still decide whether a result may publish. Remote cancellation remains separately named and retains its operation-receipt semantics.

The desktop listens on a random loopback port, accepts the sidecar's 32-character UUID token, and retains one authenticated connection. The listener is dropped after authentication. The connected channel accepts only `cancel_remote_work`, `cancel_index_jobs`, and `get_runtime_status`; normal mail APIs still use stdio. The Unix shared-owner proxy opens a separate owner connection for controls. Host requests have a five-second socket timeout and invalidate a broken control stream. There is no automatic mutation retry. Startup may briefly report that the control channel is not ready.

Content policy has complete operations rather than arbitrary database callbacks. The adapter owns SQL, locks and revision checks. Existing claim/model records still have their declarations in storage modules, and compatibility wrappers still accept `Database`; moving those declarations into standalone domain modules is an incremental cleanup, not a new abstraction required for this slice.

## Dependency decision and extraction limits

Use MIT-licensed `pdf-extract` 0.12.1 with locked `lopdf` 0.42.0 for text extraction. Its [documented memory/page API](https://docs.rs/pdf-extract/0.12.1/pdf_extract/) supplies page text without temporary files. `lopdf` 0.42.0 meets the patched version requirement for [RUSTSEC-2026-0187](https://rustsec.org/advisories/RUSTSEC-2026-0187.html). This is targeted vetting of the introduced dependency, not a claim that a full dependency audit or parser security audit has passed.

PDF extraction is enabled only in a Linux x86_64 worker after successful descriptor closure, `no_new_privs` and seccomp installation. The syscall allowlist permits computation and inherited standard pipes; it excludes filesystem opens, network/process creation, execution, cross-process signalling and namespace operations. Failure to install confinement fails the worker. Other platforms retain their prior MIME functionality and report PDF `unavailable`; equivalent native sandbox acceptance is future work.

PDF input is at most 8 MiB and 100 pages. The existing worker bounds remain 15 seconds wall time, 10 seconds CPU, 512 MiB address space, 25 MiB MIME input and 64 MiB serialized output. Derived text retains the existing per-document/global character and chunk limits, with at most 512 documents. Over-limit input is reported; encrypted, malformed, empty/image-only, unavailable and truncated extraction states remain distinguishable. No OCR, active PDF rendering, scripts, remote fetching or filename-based filesystem writes are introduced. A whole-worker crash retains cached raw MIME and records a retryable-by-explicit-action job failure; it cannot guarantee preservation of sibling extraction from that failed attempt.

The GUI reads extracted attachment text on explicit action, never executes HTML/PDF content and never implicitly fetches remote data or marks Seen. It displays page/source/character coordinates and rejects late responses across selection changes. CLI content search provides source-bound page locators; `createContentController.openHit` accepts the same typed locators for future search UI integration. A global GUI attachment search screen is outside this slice.

## Measurement interpretation

Timings are process-local, reset on restart, capped at 16 series and eight non-cumulative duration buckets. They measure observed durations, not calibrated latency targets or percentiles. Store timings cover the content/semantic adapter, not every database operation. Logical storage categories overlap intentionally where chunks duplicate document text; SQLite allocation includes indexes and unused pages. WAL, backups, external models and temporary files are explicitly excluded. Counts and oldest queued timestamps are profile-local observations, not remote mailbox completeness or a capacity benchmark. Large-corpus latency gates, RSS/peak-memory sampling, model cold-start benchmarks and native WebView acceptance remain in the wider roadmap.

## Verification

The [current evidence summary](evidence/architecture-followups/2026-10-11/summary.json) records successful checks, source hashes and log hashes. The [90-check API report](evidence/api-vetting/2026-10-11/summary.json) covers all 33 core methods, 14 Agent commands and 29 desktop-allowed methods, with no missing published schemas. The historical 2026-10-10 report is preserved.

- `cargo test --workspace`: passed; 116 core and 20 host tests, three opt-in tests ignored. The subsequently added runtime cancellation case also passes in the final nine-test follow-up target.
- `cargo test --workspace --all-features`: passed; 117 core and 20 host tests, five opt-in tests ignored. The final follow-up target passes all ten tests with embeddings enabled, including the additional runtime cancellation case.
- Two explicit real offline model tests passed with the locally installed pinned E5 model; no model download or remote inference was used.
- Native socket/TLS runner: 16 cases passed. FETCH boundary runner: 14 cases passed. FETCH completeness runner: 13 cases passed. All used synthetic loopback peers.
- Frontend: 179 tests passed; TypeScript/Vite build passed. The dependency `use client` bundler warnings remain.
- Clippy completed with six pre-existing diagnostics; formatting, generated-contract drift and whitespace checks passed.

Reproduce the main checks:

```sh
python3 scripts/generate-api.py --check
cargo test --workspace
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features
cd desktop && npm test && npm run build
```

Run Cargo checks sequentially when they share a target directory, and use a frozen executable for external evaluations. An intermediate run encountered an older schema-7 executable at the shared output path; it was excluded from acceptance, rebuilt and replaced by the current passing runs. Evidence hashes identify the executable actually evaluated.

Inspect and use the new contract surface:

```sh
python3 scripts/heed-cli.py commands
python3 scripts/heed-cli.py schema get_runtime_status
python3 scripts/heed-cli.py --db /path/to/mail.db rpc get_runtime_status
# Attach to a shared owner when cancelling its jobs from another client:
python3 scripts/heed-cli.py --shared-core --db /path/to/mail.db rpc cancel_index_jobs
```

In the GUI, open a cached message and choose **查看本地附件文本**, then select a page/document and continue through its character chunks. **停止全部本地索引任务** cancels profile-wide derived indexing work. Windows/macOS native GUI behaviour and confinement remain unaccepted; Linux integration checks do not substitute for native WebView, keyboard or accessibility acceptance.
