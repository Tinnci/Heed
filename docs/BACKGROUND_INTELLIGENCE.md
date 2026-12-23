# Background intelligence architecture and delivery

2026-10-11. Heed remains a modular Rust/SQLite application with one owner per profile, shared CLI/desktop APIs and separate parsing/inference subprocesses. The initial schema 13 delivery added durable automatic-indexing admission control. Subsequent increments add fair single-worker admission, deterministic multi-passage evidence, a desktop search/control flow and bounded unreachable-derived cleanup; see the [execution ledger](INTELLIGENCE_ROADMAP.md#execution-ledger--2026-10-11) for current scope and open acceptance.

## Completed goals in this delivery

| Goal | Deliverable | Acceptance |
| --- | --- | --- |
| Establish ownership | Layer and artifact contracts below; existing [G00–G09 roadmap](INTELLIGENCE_ROADMAP.md) remains the expansive implementation plan | Every proposed service has a bounded responsibility; future work is distinguished from current code |
| Add a durable runtime control | Profile-wide pause/resume for automatic parse and embedding claims | Pause persists through restart, preserves queue/attempts and rejects subsequent automatic claims; admitted work may finish |
| Preserve foreground and recovery behavior | Explicit builds, reads and cancellation retain their own semantics | Real parser, migration, interrupted-lease recovery, both job classes and serialized admission tests |
| Vet client contracts | Two complete RPC schemas, generated TypeScript/Agent contracts, CLI commands and independent desktop control routing | Real CLI/core schema evaluation, blocked-stdio control tests and workspace/frontend checks |

The machine-readable [delivery report](evidence/background-intelligence/2026-10-11/summary.json) records commands, outcomes, source hashes and limits. Historical reports continue to describe their original builds.

## Layer responsibilities

| Layer | Owns | Dependency rule |
| --- | --- | --- |
| Mail | Remote identity, synchronization, local intent, source acquisition and uncertain receipts | Independent of models and generated conclusions |
| Content | Source associations, documents, extraction coverage and locators | Depends on complete storage operations and extractor adapters |
| Retrieval | Scoped lexical/semantic candidates, ranking and bounded evidence hydration | No generation, sending authority or automatic model download |
| Experimental analysis | Task-specific evidence selection, structured claims, citations and validation | Uses retrieval/content ports; cannot mutate mail facts |
| Background coordination | Admission, resource pools, deadlines, leases, progress and recovery | Does not decide remote-operation replay or interpret document formats |
| Infrastructure | SQLite, IMAP/SMTP, parser and inference implementations | Implements narrow ports; no network or inference within DB transactions |
| Clients | Presentation, explicit commands, capability handling and source navigation | Same application behavior for CLI and GUI |

Module boundaries precede crate splits. Separate processes provide expensive-work and permission boundaries; independent network services are unnecessary for the current desktop product. Reuse established parsers and inference engines behind adapters. Heed owns provenance, scheduling policy, result validation and mail correctness.

## Runtime contract implemented now

`set_background_indexing` takes exactly `{"mode":"paused"}` or `{"mode":"running"}`. `get_background_indexing` takes an empty object. Both return:

```json
{"mode":"paused","automatic_processing":true,"pause_behavior":"finish_current","explicit_runs_allowed":true}
```

`mode` is durable profile policy. `automatic_processing` reports whether this runtime was opened with an automatic content worker; it does not mean a job is running. A default exclusive stdio owner reports false even if policy is running. Unix shared-owner mode currently provides the automatic worker; default activation and Windows owner IPC remain open.

Pause is an admission barrier, not a cancellation or a completed-drain acknowledgement. Policy writes and background lease checks use the same database mutex. After pause returns, no new automatic parse, embedding or analysis claim is admitted. A previously leased job can start/finish its bounded computation and publish if its existing source/model/lease fences still pass. An early worker check also skips periodic enqueue scans while paused. Resume is observed on the existing one-second scheduling tick; it does not create another worker or replay cancelled jobs.

Explicit `run_index_jobs`, body fetching/ingestion and semantic queries remain available subject to their existing worker-slot and resource limits. Pause does not terminate or unload a model process, impose a total CPU limit, or stop IMAP sync/Seen execution. `cancel_index_jobs` remains the distinct profile-wide operation that fails queued/running jobs, invalidates leases and interrupts controlled worker waits. Cancelled work needs explicit retry, including after resume.

```sh
# These commands require an existing profile. --shared-core attaches to the Unix owner.
python3 scripts/heed-cli.py --shared-core --db /path/to/mail.db index background paused
python3 scripts/heed-cli.py --shared-core --db /path/to/mail.db index background-status
python3 scripts/heed-cli.py --shared-core --db /path/to/mail.db index background running
# An explicit bounded batch is allowed even while automatic work is paused.
python3 scripts/heed-cli.py --shared-core --db /path/to/mail.db index build --limit 1
```

The desktop host routes these methods over the independent authenticated control connection. Generated types and capability discovery expose them, and the desktop Tools panel now provides explicit pause/resume and refresh controls. The CLI also supports them without `--shared-core`, persisting policy for a later owner. Schema 12 → 13 creates one checked singleton policy row, initially running, without rewriting mail or job records. Older binaries reject schema 13; rollback requires an appropriate pre-upgrade backup.

## Target evidence and analysis contracts

These contracts guide the implementation. Multi-passage evidence is available now; generated analysis remains subject to its implementation and quality gates.

| Record | Required identity and contents |
| --- | --- |
| Document | Source/hash and association revision, extractor identity, text, coordinate space, extraction gaps/truncation |
| Evidence packet | Bounded ordered passages, entry/source/part/document locators, selection policy, scope/revisions, omitted-content reasons and coverage |
| Analysis specification | Operation, output schema, evidence packet identity, model assets, prompt/policy versions, effective inference settings and privacy scope |
| Analysis attempt | Job/lease identity, timestamps, budget, outcome, validation failures and cancellation/recovery state |
| Analysis artifact | Structured claims, evidence references, explicit fact/inference/conflict/unknown distinctions and freshness |

Do not use RFC Message-ID as a global mail key or identical bytes as authorization to merge mailbox identities. Content deduplication stays profile-local. Future artifact identities must include every result-affecting input; generative retries may still produce different outputs, so attempt identity remains separate.

Publish analysis artifacts in one fenced transaction; dependent-task enqueue remains future work. Validate current source associations, configuration/policy generations and lease before publication. Parser upgrades invalidate dependent content products; model upgrades invalidate corresponding vectors/analyses; prompt changes invalidate affected analyses. User intent and remote receipts are never rebuildable indexes.

The evidence selector should preserve newly authored text versus quotes/signatures, attachment introduction, pages/headings/tables and document versions. Redundant quotations may be downranked while preserving their original coordinates. Retrieval should combine exact identifiers with semantic relevance, select complementary passages and expose missing coverage. Current retrieval returns one best chunk per message and has no calibrated abstention threshold.

## Cited summaries and email Q&A in schema 15

`AnalysisStore` persists caller request IDs, exact evidence, model/task identity, bounded jobs and immutable cited outputs. Replaying the same request returns its original receipt; different input with the same ID conflicts. Source, parser, profile, model and lease fences prevent stale publication. Current result reads withhold stale evidence/output. Cancellation invalidates the durable lease before signalling an active worker. Recovery permits at most three interrupted attempts; malformed output fails once. Analysis never writes Seen, submissions or remote-operation intents.

The optional CPU backend uses a pinned llama.cpp completion executable and Qwen3-0.6B Q8 model. The explicit installer downloads the pinned model and writes a local manifest; the core never downloads. Configuration and each execution verify assets outside the database mutex. Linux execution requires working bubblewrap namespaces, verified file-descriptor mounts, a cleared environment, an isolated network and no profile filesystem mount. Other platforms fail closed. The local build digest proves integrity against the configured manifest, not vendor authenticity or reproducible-build acceptance. See [candidate identities](../eval/intelligence/model-candidates.json) and [real isolated smoke](../eval/intelligence/model-smoke.json).

```sh
# Build the pinned CPU engine as described in model-smoke.json, then explicitly install:
python3 scripts/install-analysis-model.py --engine /path/to/llama-completion --destination /path/to/analysis-assets
python3 scripts/heed-cli.py --db /path/to/mail.db analysis model /path/to/analysis-assets
python3 scripts/heed-cli.py --db /path/to/mail.db analysis status
python3 scripts/heed-cli.py --db /path/to/mail.db analysis request REQUEST_UUID ENTRY_ID --attachment-ids ATTACHMENT_ID
python3 scripts/heed-cli.py --db /path/to/mail.db analysis run
python3 scripts/heed-cli.py --db /path/to/mail.db analysis job JOB_UUID
python3 scripts/heed-cli.py --db /path/to/mail.db analysis result JOB_UUID
python3 scripts/heed-cli.py --shared-core --db /path/to/mail.db analysis cancel JOB_UUID
```

`analysis run` processes at most one queued profile job. Long-lived stdio/desktop owners and the Unix owner process explicit queued requests in the background, alternating opportunities with content work; configuring a model never creates summary requests for new mail. Durable pause controls automatic claims, while explicit runs remain permitted. CLI/desktop status and cancellation retain their independent control routing.

Generation is experimental. Its default evidence budget is 16 passages and at most 24,000 Unicode characters. The backend splits evidence into UTF-8-safe context-sized batches and combines cited claims without a generative reduction; omissions remain part of the stored packet. Model input uses a conservative byte ceiling rather than a real tokenizer, and oversized explicit selections fail visibly. Role delimiters are neutralized in the model view while canonical evidence remains unchanged. These restrictions and citation membership checks do not establish factual support or resistance to semantic prompt injection. Empty claims mean no generated supported statement, not a calibrated answer to an arbitrary question. Tasks are versioned single-email summary and scoped email question answering. Questions are persisted with the exact selected evidence and share cancellation, replay and source/model fences.

Schema 13 → 14 adds analysis configuration/jobs/artifacts without rewriting mail, sources, pending operations or pause policy. Older binaries reject schema 14; use a pre-upgrade backup for rollback. Retained analysis jobs protect their source projections from cleanup in every state. Full analysis retention/quota policy and disk-full/restore qualification remain open.

Schema 15 adds `analysis ask REQUEST_UUID ENTRY_ID QUESTION`, `answer_message`, and `message insights ENTRY_ID` / `get_message_insights`. The reader provides question input, automatic job refresh, grouped date/amount/contact/link/action candidates, and navigation to original source spans. Insight extraction requires no model and never creates tasks or opens links. Existing model assets remain compatible; old summary-v1 jobs become obsolete and their outputs remain stored but stale.

## Evidence and cleanup commands

`evidence get ENTRY_ID` selects cached body text and only explicitly supplied `--attachment-ids`. `--no-include-body` permits attachment-only packets. Packets contain stable passage IDs, hashes, original Unicode spans, source/parser versions, omission reasons and unknown remote completeness. Selection is deterministic round-robin, with at most 16 passages, eight documents and 24,000 characters; final source revalidation rejects changes during hydration. Quote/signature annotations are heuristics, not authorship classification or a complete structural parser.

`storage preview` scans at most 100 source IDs and returns a continuation cursor, logical row/byte counts and a preview token. `storage apply TOKEN` rechecks the exact plan in a bounded transaction. All entry references, queued/running work and retained analyses are roots; raw MIME, attachment blobs, mail, receipts, user feedback and models remain. Whole source groups larger than the requested row budget are skipped. A two-second cooperative SQLite execution budget rolls back interrupted cleanup; this excludes the connection's existing lock-wait ceiling. Cleanup removes logical projections without VACUUM, secure-erasure or disk-shrink claims.

## Feature-first delivery — schema 16

The active implementation order is maintained in [PLAN](../PLAN.md#active-feature-first-goal). Broad smoke runs, benchmarks and release qualification are deferred while the remaining feature stack is implemented.

Cached DOCX/XLSX/PPTX attachments now produce searchable text with section labels inside the existing confined parsing worker. Use the existing content-processing command and attachment selection to expose those documents to evidence, insights and explicit summary/Q&A requests. This extracts text and cached spreadsheet values, not rendering, formula calculation, charts, images or presentation notes; OCR remains pending.

Conversation membership is available through `conversation list ACCOUNT_ID` and `conversation get ENTRY_ID`, plus the reader's local-conversation control. It uses reply headers rather than subject similarity and reports missing/truncated/ambiguous header coverage. Scope is bounded to 2,000 local entries and 8 MiB of snapshot data; narrow to a mailbox when the scope exceeds the budget. Conversation generation remains pending.

Explicit multi-email evidence is available through:

```sh
python3 scripts/heed-cli.py --db PROFILE.db evidence scope ACCOUNT_ID '{"entry_id":"ENTRY_A"}' '{"entry_id":"ENTRY_B","include_body":true,"attachment_ids":["ATTACHMENT_ID"]}'
```

`--max-passages`, `--max-documents` and `--max-chars` apply globally. Each selection reserves a fair share; unused reservations are not redistributed. Original per-email packets, passage IDs, locators and omissions are retained, with entry/source attribution in the flattened view. All selected sources are revalidated before returning. This command reads evidence and does not generate an answer.

Tools now accepts the directory of an explicitly installed local analysis runtime, verifies it before configuration, and shows current model identity and budgets. Installation remains explicit; configuring a model does not create analysis requests.

## Ordered next milestones and release gates

| Milestone | Concrete result | Acceptance before release |
| --- | --- | --- |
| Resource-aware scheduling | Distinct extraction/embedding/analysis pools; interactive priority plus guaranteed backfill progress; bounded queue admission | Continuous foreground load cannot starve backfill; backlog cannot exhaust memory; cancellation/shutdown reap workers; battery/thermal policy is platform-tested |
| Multi-passage evidence | Body/attachment selection with explicit text/token/document budgets and version-bound citations | Fixtures needing several passages; duplicate-quote, contradictory-version, unsupported/encrypted/truncated and source-change cases; no cross-account/profile leakage |
| One bounded analysis capability | Select either evidence-backed conversation summary or commitment extraction through a separate Analysis service | Strict schema/locator validation; factual support and missing-fact judgments; explicit unknowns; no mail tools or credentials in model workers |
| Model lifecycle and permissions | Capability-specific backend adapters, verified assets, staged activation/rollback and platform confinement | Wrong assets fail before use; active jobs cannot publish against replaced policy/models; cold-start/timeout/OOM/permission failures recover with ordinary reads available |
| Storage and scale | Derived-data quotas/GC, retention and measured index migration; ANN only if exact search exceeds an agreed corpus target | Pending remote operations/raw references/feedback survive; large-corpus RSS, queue age, query latency, disk/WAL/model/temp usage and ANN recall measured |

Each milestone should become a bounded implementation goal when started. Its unfinished requirements are not silently covered by this admission-control delivery. Architecture alone cannot establish analysis quality.

## Evaluation design

Keep independent held-out datasets separated by conversation and attachment lineage to reduce leakage from quoted text and document revisions. Include Chinese/English and mixed-language mail, exact identifiers, attachments essential to the answer, contradictions, unrelated queries, and intentionally unreadable content. Use synthetic fixtures and explicitly consented examples; telemetry must not record private text or high-cardinality mail identifiers.

Measure extraction fidelity and location correctness separately from retrieval Recall@k/nDCG/MRR and generated-claim support, citation accuracy, missed commitments and appropriate abstention. Report coverage alongside quality: complete scanning of existing vectors is not complete mailbox analysis. Establish task-specific release thresholds before evaluating a new model, and compare to the current lexical/hybrid baseline on the same frozen corpus.

Run lifecycle evaluations for initial sync bursts, repeated restarts, model changes, cancellation/pause during work, disk-full, memory pressure, source replacement/deletion and long backfills. Record build/model/dataset/hardware identities and distributions rather than treating unit tests as latency or model-quality evidence. Local processing remains default; remote processing needs explicit scoped consent. Email and attachments remain untrusted data; prompt filtering does not confer action authority.
