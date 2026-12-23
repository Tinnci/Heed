# Email and content-intelligence architecture and goals

Updated 2026-10-11: mail foundation `1b16e5f`, Rust 1.99.0, schema 15, parser 2. This roadmap distinguishes delivered increments from remaining product acceptance criteria. [Six delivered follow-ups](ARCHITECTURE_FOLLOWUPS.md) implement bounded portions of the goals below; [current verification](CORE_REFACTOR_PROGRESS.md) owns test results.

## Product outcome

Heed maintains a trustworthy local view of email and makes its bodies and attachments understandable, searchable and actionable under user control. Reading, synchronization and operation receipts remain usable when intelligence is unavailable. The first intelligence release should let a user select a cached email, inspect extraction coverage, find supporting passages, and request a summary grounded in its body and supported attachments.

Intelligence includes extraction, retrieval and analysis, which are separately useful capabilities. An embedding is not a summary; retrieval similarity is not a probability; generated analysis is not a mailbox fact or action authorization. Thread summaries, commitments, document comparison and question answering extend this foundation after the first release is evaluated.

## Current baseline and remaining work

| Area | Implemented | Still open |
| --- | --- | --- |
| Mail | CoreRuntime, Sync/Seen/SMTP/Sent services/ports, durable uncertainty | SMTP forced interruption, SMTP/Sent RPC cancellation registration, platform acceptance |
| Content | Versioned MIME/documents/chunks, content/derived/retry/semantic ports, confined Linux x86_64 text-PDF, page/source locators | Office/OCR, equivalent other-platform confinement, some storage-owned domain types |
| Runtime | Durable parse/embedding/experimental analysis jobs, automatic pause/resume, fair single-worker admission, lease/publication fences, independent authenticated desktop control | Memory/power-aware admission, whole-runtime contention and other-platform isolation qualification |
| Retrieval | Fixed offline E5, exact cosine/hybrid, scoped revision-bound results, deterministic multi-passage evidence | Larger independent evaluation, calibrated abstention, tokenizer-aware and query-conditioned evidence selection |
| Clients | Shared complete schemas/generated clients, attachment text/page reads, global content search and background controls | Generated analysis UI, scope filters and native accessibility qualification |
| Storage | SQLite migration/backup, logical usage/queue diagnostics, bounded unreachable-derived cleanup | Quotas, result retention, WAL/model/temp accounting and large-corpus latency/RSS |

The [background-intelligence delivery](BACKGROUND_INTELLIGENCE.md) records the completed admission-control slice and concrete evidence/analysis contracts. Detailed limits belong to [content](CONTENT_PIPELINE.md), [retrieval](LOCAL_SEMANTIC_SEARCH.md), [runtime](REMOTE_EXECUTION.md) and [follow-ups](ARCHITECTURE_FOLLOWUPS.md).

## Target module ownership

Remain a modular monolith: one profile owner, a versioned application API and isolated workers. Module boundaries precede crate splits. No async rewrite, distributed queue, vector database or service deployment is required by this roadmap.

```mermaid
flowchart TB
  Clients[GUI / CLI / Agent clients] --> API[Versioned use-case API]
  API --> Mail[Mail services]
  API --> Content[Content services]
  API --> Retrieval[Retrieval service]
  API --> Analysis[Analysis service]
  Analysis --> Retrieval
  Mail --> Network[IMAP / SMTP adapters]
  Mail --> Store[Storage ports]
  Content --> Store
  Retrieval --> Store
  Analysis --> Store
  Content --> Jobs[Durable derived-work scheduler]
  Analysis --> Jobs
  Jobs --> Extract[Restricted extraction workers]
  Jobs --> Models[Local inference workers]
  Jobs -. Explicit configured policy .-> Remote[Optional remote inference adapter]
  Store --> SQLite[(SQLite facts / jobs / projections)]
  Runtime[CoreRuntime: lifecycle and composition] --> Jobs
  Runtime --> Mail
```

| Boundary | Owns | Must not own |
| --- | --- | --- |
| Mail | Account/mailbox identity, sync, original content acquisition, user intent and remote receipts | Parser/model SDKs or analysis scheduling policy |
| Content | Source revisions, extractor selection, extraction coverage, documents/chunks, provenance | Mail transport, model-specific inference or arbitrary SQL callbacks |
| Retrieval | Scoped lexical/vector candidates, ranking, evidence hydration and completeness | Generation, action execution or automatic model downloads |
| Analysis | Input selection, task policy, evidence budgets, output validation and result lifecycle | Raw protocol connections, unscoped database access or sending authority |
| Job scheduler | Bounded admission, leases, progress, deadlines, cancellation, fairness and recovery | SMTP/APPEND replay policy or format-specific parsing |
| Worker adapters | Format parsing or model execution under explicit resource/capability limits | Database handles, credential stores, profile-wide access or side-effect tools |
| Storage adapters | Complete reads, claims and atomic fenced publication | Network calls, extraction or inference inside transactions |
| Clients | Presentation, selection, permission choices and source navigation | Duplicated extraction, ranking, recovery or analysis rules |

`CoreRuntime` composes these parts and owns their lifetime. Avoid turning it into a universal job engine or model manager. Keep extraction and inference resource classes distinct. A persistent embedding worker already exists; retain or change its lifetime based on measurements rather than assuming all workers are one-shot.

## Data, contracts and invariants

1. Preserve original mail identity: account/mailbox/UIDVALIDITY/UID. Message-ID and identical content do not merge mailbox entries or grants of access.
2. Keep raw bytes, user intent and remote receipts separate from rebuildable extracted text, vectors and analysis. Rebuilding an index cannot execute remote mail operations.
3. Bind every derivative to source hash/revision, extractor and chunking identities, plus model identity and task configuration where applicable. Exact replay of an input does not guarantee identical generative output; record each attempt and the effective inference settings.
4. Keep artifact identity separate from source association. Identical bytes may be deduplicated inside one profile, while entry associations, scopes and policy checks remain distinct. No cross-profile cache of private text or outputs.
5. Publish only after checking current source association, extractor/model identity, lease and cancellation/policy generation in one transaction. A stale or cancelled worker may finish computation but cannot make its result current.
6. Represent extraction coverage explicitly: body/attachment selection, extracted/unsupported/encrypted/failed/skipped/truncated portions, and unknown page coverage. Missing or unsupported content is not empty content.
7. A locator contains entry/source revision, part/attachment, document/chunk and extractor identity. Text spans use Unicode codepoint offsets; page, sheet/cell, slide and OCR bounding boxes use explicit coordinate spaces. Never invent page coordinates for formats that lack them.
8. Validate worker input/output size, schema, finite numeric values and locators in the owner. Worker-declared provenance is not trusted without checking it against the input manifest.
9. Generated claims carry evidence references and distinguish quoted facts, model inference, conflicts and unknowns. Citation existence can be checked mechanically; whether evidence supports a claim needs quality evaluation too.
10. External provider use has a separate policy generation and data scope. No mail body or attachment leaves the machine by default. Stored analysis is private mail-derived data, including caches and backups.
11. Mail and document text are untrusted input, including instructions embedded in attachments. Extraction/generation workers have no mail-action tools. Suggestions become separate explicit user commands if accepted.
12. Ordinary cached reads, lexical search and receipts require neither a model nor an inference worker. Unsupported capabilities return explicit status, not fabricated successful analysis.

Proposed service ports should expose use cases: `ContentStore`, `DerivedJobStore`, `Extractor`, `EmbeddingBackend`, `RetrievalStore`, `AnalysisStore` and `AnalysisBackend`. These names are provisional; introduce each when its milestone needs it, with complete operations and shared contract tests. Do not create one giant AI trait, or force embeddings and generative models to share incompatible inputs.

A proposed analysis request contains task/version, bounded entry/source selection, attachment selection, backend/model policy and caller command identity. Its stored input manifest fixes exact evidence hashes and revisions; its result contains result/attempt IDs, status, coverage, claims/evidence, configuration identity and timestamps. Adding a thread requires a versioned membership manifest; Message-ID alone does not establish membership.

## Execution and recovery contract

Retain existing task tables until a migration has a clear benefit. Common scheduler behavior can sit over separate parse/embedding/analysis adapters; a single table is not the architecture goal.

Existing parse/embedding lifecycle is queued → running → succeeded, failed or obsolete. Cancellation is durably represented as failed/TASK_CANCELLED with cleared leases, independent worker signalling and publication fencing. Future analysis may introduce a distinct cancelled state or request/acknowledgement metadata through a compatible contract; no such generalized lifecycle is implemented yet.

Claims use expiring leases and unique attempt tokens. Cancellation/reconfiguration invalidates publication eligibility durably before signalling workers. A restart cannot resurrect cancelled work. A crash retries bounded, local derivation only; deterministic format/model errors require explicit retry or changed inputs. Worker reservation precedes claiming a job. Terminal progress is durable, monotonic within an attempt, and bounded in size.

Local queued jobs may coalesce only on identical source, scope, task configuration and policy. Multiple callers can share an artifact, but cancelling one request must not implicitly cancel another; specify request-versus-job ownership before enabling coalescing. Keep user-requested retrieval ahead of background indexing, enforce queue/memory/concurrency limits, and provide bounded aging so background work progresses.

Remote inference is local-data read-only but can incur cost and disclose data. It is not equivalent to a pure local job. Persist dispatch/attempt identity and provider idempotency support; a lost acknowledgement may leave billing or provider completion unknown. Do not automatically redispatch uncertain requests without a documented provider-specific policy. Cancellation cannot retract bytes already uploaded or guarantee provider-side cancellation.

### Initial budget policy

Existing limits remain the baseline: 25 MiB MIME, 32 MiB cumulative decoded MIME, 512 parts, depth 16, 1 Mi characters/document, 8 Mi characters/source, 10,000 chunks, 4 MiB RPC frames; MIME child 15 seconds/64 MiB IPC, Unix 512 MiB address space/10 CPU seconds; embedding startup 45 seconds/request 15 seconds and Unix 4 GiB address space. These are current implementation values, not suitable defaults for every future engine.

Before enabling each new extractor or model, define and test its attachment-byte, archive-expansion, page/image, text/token, memory, CPU, wall-time, IPC, queue and concurrency limits. Defaults and hard ceilings must be published in the capability response and recorded in evidence. Expensive operations use jobs; they do not extend an interactive RPC indefinitely. Hardware-specific analysis/model budgets remain unselected until the G00 measurements. Worker limits alone are not a filesystem/network sandbox.

## Goal ledger and dependency order

All G00–G09 remain incomplete as full product goals. G01/G02/G03/G07/G08 have delivered portions in F1–F6; G00 baseline/quality expansion, G04 evidence selection, G05 generic inference, G06 analysis and G09 extensions remain planned beyond existing regressions and fixed E5. Track implementation, local verification and named-platform acceptance separately. The criteria below are prospective, not claims of current compliance.

| Goal | Outcome | Depends on |
| --- | --- | --- |
| G00 | Baseline, dependency choices and frozen acceptance fixtures | Existing baseline |
| G01 | Content/intelligence ports and versioned contracts | G00 |
| G02 | Durable scheduler/control and enforceable worker isolation | G01 |
| G03 | Supported attachment extraction with truthful coverage | G01, G02; format choices from G00 |
| G04 | Evaluated body + attachment retrieval and evidence selection | G03; existing local embeddings retained |
| G05 | Replaceable inference backends and controlled model lifecycle | G01, G02, G00 hardware/license decisions |
| G06 | Evidence-grounded single-email analysis | G03, G04, G05 |
| G07 | Shared CLI/GUI workflows and independently serviceable control | G02; analysis UI also requires G06 |
| G08 | Storage lifecycle, recovery and platform release acceptance | Incrementally G01–G07; gates release |
| G09 | Evaluated thread analysis, structured extraction and future expansion | Accepted first slice and task-specific datasets |

Evaluation starts at G00 and accompanies every goal; G08 is final integration, not the first time testing occurs. G04 and G05 can progress independently once prerequisites are met. Remote providers, OCR and new model engines are optional capability branches with their own acceptance, not prerequisites for every local release.

### G00 — Establish the baseline and make evidence-based choices

Deliverables: inventory current contracts, table ownership, job lifecycle and worker permissions; record a reference machine, OS/runtime/model hashes and measured read/search/index startup/RSS/storage costs. Define intended minimum hardware and first supported platform. Evaluate extractor/model candidates before choosing dependencies.

Select a bounded initial support set: body, existing text/HTML attachments, text-bearing PDF, DOCX and XLSX. PDF/DOCX may ship as the first increment; XLSX follows with explicit sheet/cell semantics. PPTX and image/scanned-PDF OCR are later increments. Legacy binary Office, password-protected documents and arbitrary archives remain explicitly unsupported until separately evaluated. Inventory mismatched MIME types, nested containers, tables, multilingual text and encrypted/malformed inputs.

Build independent fixtures and expected locators before implementation. Proposed retrieval expansion: at least 100 synthetic documents and 100 labeled queries, including at least 20 attachment-dependent and 20 unanswerable queries, plus cross-language/filter/duplicate cases. Proposed analysis evaluation: at least 50 independently specified cases covering body-only, attachments, conflicts, missing evidence, malicious instructions and numerical/date extraction. Separate development, calibration and locked evaluation partitions at source-family level to prevent near-duplicate leakage. These sizes are initial engineering coverage, not evidence of general model quality.

Acceptance: publish baseline measurements and dependency comparison; freeze fixture hashes, task rubrics and preliminary targets before model/prompt tuning. Reuse current small suite as regression evidence, not as the sole quality gate. Record unresolved hardware/model choices rather than inventing a performance promise.

### G01 — Establish content and intelligence application contracts

Deliverables: extract complete storage ports from concrete-Database content/semantic orchestration, preserving current RPC behavior. Define typed source manifests, extraction outcomes, evidence locators, job handles, cancellation outcomes and analysis results. Add capabilities for installed formats, model availability, supported task versions and effective limits. Maintain bounded RPC schemas shared by CLI and desktop.

Acceptance: existing migration/content/semantic/process tests pass; contract tests run through actual SQLite adapters and controlled worker/backend doubles; expensive extraction/inference never executes while holding the database mutex. Source replacement, model replacement and profile/account scoping invalidate stale results. A binary without intelligence features retains cached reading/lexical search and returns truthful capabilities. Any schema change includes old-profile backup, migration and open/read/receipt preservation tests; document minimum reader version, not an assumed downgrade path.

### G02 — Extend runtime control, recovery and isolation

Deliverables: shared durable-work control semantics over current job kinds, typed deadline/cancellation/resource outcomes, bounded foreground/background queues and worker reservations. Use a full child environment allowlist and close inherited resources. Grant only the exact input, temporary working directory and read-only model files required by a worker; deny profile DB, credential-store access, unrelated filesystem and network access for local derivation. Select and test concrete per-platform mechanisms. Windows Job Objects are a resource/process-lifetime component, not a complete permission sandbox.

Acceptance: exercise queued/running cancellation, owner restart, duplicate claims, expired leases, source/policy replacement and late publication. Test malicious workers attempting unrelated file reads/writes, outbound connections and descendant survival; required restrictions fail closed. Native tests prove limits and child-tree cleanup on each advertised platform; document degraded configurations without labelling them sandboxed. Under sustained indexing, cached reads and user work meet the G00 latency gate and background work makes measurable progress. Control RPC must be serviceable while a worker request is blocked; adding cancellation to the same serial connection is insufficient.

### G03 — Extract supported attachments into traceable documents

Deliverables: extractor registry using media sniffing plus declared MIME metadata, independently versioned adapters and per-format capability reports. Emit bounded documents, spans and coverage; PDF uses pages, DOCX structured blocks, XLSX sheets/cells with defined formula-versus-cached-value handling. Preserve attachment identity even when bytes are shared. Encrypted inputs, corrupt containers, archive bombs, missing OCR language packs and unsupported formats receive distinct outcomes. Do not execute macros, formulas, external relationships or embedded programs.

Acceptance: fixtures verify actual text and locators, reading order, multilingual/Unicode behavior, tables and duplicate filenames; malformed/oversized/expanded-container cases respect limits. One bad attachment does not discard the readable body or other successful attachments. Unsupported/truncated/skipped portions remain visible in manifests and downstream analysis. Source/extractor upgrades rederive only affected products and cannot overwrite newer ones. No external resource fetch occurs during extraction. OCR requires separate accuracy/coordinate/resource evaluation before being advertised.

### G04 — Improve retrieval and evidence selection

Deliverables: body/attachment filters, explicit coverage and stable evidence hydration; compare lexical, semantic and hybrid against the frozen corpus. Add an internal bounded evidence-selection operation that can return multiple passages from one email/document rather than reusing the current one-best-chunk-per-email presentation unchanged. Handle adjacent chunks, duplicate content and source diversity without losing exact locators. Calibrate abstention on held-out data; thresholds remain model/task-specific.

Acceptance: report Recall/MRR/NDCG, attachment/cross-language slices, unanswerable false-positive rate, coverage and latency by corpus size. Proposed pilot targets to freeze at G00: Recall@10 ≥0.90 on answerable cases, hybrid MRR@10 no worse than lexical overall, and ≤0.10 false-positive rate on locked unanswerable cases; report counts and uncertainty, and document revisions before retuning. Deterministic filters/locators/revision fences must pass every case. Incomplete scans or unindexed attachments cannot be reported as evidence of absence. Keep exact scan until measured latency/memory demonstrates a need for ANN; compare any replacement to exact ground truth.

### G05 — Add inference ports and model lifecycle

Deliverables: separate embedding and generative-analysis contracts, task/token/output budgets, backend capabilities and redacted typed errors. Preserve pinned E5 as the first embedding adapter. Benchmark a local generation engine/model against G00 hardware, license, context length, structured-output behavior and quality fixtures before selection. Record weight/tokenizer/template/quantization/runtime identities and effective settings. Explicit installation verifies artifact integrity and publishes atomically; model downloads and upgrades are separate from inference.

Acceptance: backend contract tests cover unavailable model, invalid manifest, oversized context/output, malformed results, initialization failure, timeout/cancellation, memory pressure and restart. Config/model changes cannot mix vector spaces or publish obsolete analysis. Eviction and cold starts preserve foreground responsiveness. Local mode performs no network access during inference. If remote inference is introduced, require explicit endpoint/provider/account scope, selected-source preview, credentials isolation, effective payload/token/cost ceilings, policy recheck before dispatch, and uncertain-dispatch receipts. Provider retention claims and costs require current documented evidence; no remote dependency is required for local use.

### G06 — Ship one evidence-grounded analysis use case

Deliverable: an asynchronous `analyze_message` use case (proposed API name) that summarizes one selected cached email and its explicitly included supported attachments. The request fixes source revisions, task version, backend policy and evidence budget. Output separates summary statements, action suggestions, conflicts and unresolved questions, with citations and extraction coverage. Analysis performs no mail mutation or URL/tool execution. A deterministic fake backend verifies orchestration; real-model fixtures establish quality.

Acceptance: every citation resolves to the exact input manifest and round-trips through document reads; unsupported/truncated/missing evidence appears in the result. Replaced or cancelled inputs cannot publish a current result. Validate structured output and maximum sizes before publication; invalid output is a visible failure, not a successful empty summary. Proposed locked pilot gates: 100% locator validity, ≥95% reviewed factual claims supported by cited evidence, and ≥90% correct abstention on insufficient-evidence cases. Publish denominators, rubric, disagreement and per-case failures; model self-scoring alone cannot establish acceptance. Injection fixtures cannot acquire capabilities or trigger actions. Do not imply citation presence proves entailment or synthetic tests prove general safety.

### G07 — Expose coherent CLI and desktop workflows

Deliverables: shared APIs for capability/coverage discovery, extraction jobs, document search, analysis submission/status/results/cancellation and source navigation. CLI provides machine-readable results; GUI shows scope, processing state, skipped content, freshness, evidence and model identity. Analysis jobs return handles promptly, with independently serviceable control. Preserve page-lifetime guards so late results cannot populate another message/profile.

Acceptance: real client → RPC → SQLite/worker integration covers offline use, missing model, partial extraction, busy queues, cancellation, restart and stale results. GUI links open the cited body/attachment location; unsupported viewers provide a truthful text fallback. Keyboard/accessibility and native platform tests are required for the added flow. Reading remains usable while processing; remote mode previews selected data and policy before dispatch. Evaluate visual choices with the intended users; screenshots/DOM tests do not substitute for native acceptance.

### G08 — Manage storage and qualify a release

Deliverables: storage accounting by raw/derived/model/temp category; explicit retention/quota and reachability-based GC; migration/backup/restore support for all new artifacts. Preserve shared bytes while any valid source, job or retained result requires them. Separate logical removal from secure-erasure claims: backups and external providers have their own retention. Measure SQLite WAL/lock behavior and evaluate external blobs only if needed; externalization requires atomic publication, orphan reconciliation and backup manifests.

Acceptance: crash/restart and disk-full tests cover claims, publication, migration and GC; interrupted cleanup cannot remove live content or receipts. Backup/restore preserves provenance, policies and results without replaying mail actions or uncertain remote inference. Benchmark 1k/10k/100k-chunk synthetic corpora where feasible, report actual limits and extrapolation boundaries; record cold/warm p50/p95 latency, peak RSS, queue wait and storage growth. Initial responsiveness target is cached-read p95 ≤250ms and ≤2× idle baseline during background work on the frozen reference machine; other search/analysis gates are selected at G00. No content/prompts/credentials enter diagnostic logs. Run native isolation/control tests per supported OS, current browser/desktop acceptance and relevant mail regressions; preserve pre-existing open gates.

### G09 — Extend only through independently evaluated use cases

Candidates: versioned thread summaries, attachment comparisons, commitments/dates/entities, evidence-grounded Q&A, user-correctable priority, OCR, additional local models, optional remote providers, rerankers and ANN. Each proposal identifies a user problem, required new provenance/permissions, dataset, costs and rollback/fallback path. Thread membership is explicit and uncertainty-aware; extracted dates include timezone/ambiguity and model suggestions do not rewrite original content.

Acceptance: each extension has its own task contract, frozen evaluation and performance budget; it cannot weaken existing isolation, privacy, source-scoping or mail-action guarantees. User feedback can guide product improvement, but does not silently upload private mail, train a model or contaminate held-out tests. Keep old model/index/results readable by identity during controlled migration; no mixed-model ranking without an explicit method. Promote optimizations only with measured quality/latency benefit.

## Implementation backlog after schema 13

Planning baseline: `a604036`. The I01–I14 goals below are **planned**, with no new feature implementation claimed. They break down the G00–G09 architecture goals into independently reviewable deliveries. The completed schema-13 pause/resume slice remains recorded in [background intelligence](BACKGROUND_INTELLIGENCE.md). Implementation, deterministic verification, empirical quality and native acceptance are separate statuses; a goal is complete only when its named acceptance passes.

The first product increment is a local, explicitly requested **single-email summary with selected supported attachments, clickable evidence and visible coverage**. It includes reliable background indexing, evidence selection, model lifecycle, storage protection and client integration. Conversation summaries, structured commitments and Q&A follow it. Office/OCR are independently qualified format branches; their absence must not block body/text-PDF use or be hidden by summaries. Linux x86_64 is the proposed first pilot platform because its parser confinement already exists; model-worker permissions and packaged acceptance still need implementation. Other platforms advertise only capabilities actually accepted there.

| Goal | Concrete delivery | Parent goals | Depends on |
| --- | --- | --- | --- |
| I01 | Frozen evaluation corpus, reference-machine measurements and release budget | G00, G08 | Existing baseline |
| I02 | Fair bounded scheduling, runtime lifecycle and processing controls | G02 | I01 |
| I03 | Versioned multi-passage evidence packets and structural text selection | G01, G04 | I01 |
| I04 | Separate generation backend, model installation/lifecycle and worker permissions | G02, G05 | I01 |
| I05 | Durable, cited single-email summaries | G06 | I02, I03, I04 |
| I06 | CLI/GUI search, background controls and summary-to-source workflow | G07 | I02, I03; summary flow also I05 |
| I07 | Derived-data quotas, retention, recoverable GC and restore | G08 | I01; result retention also I05 |
| I08 | Bounded DOCX, XLSX and PPTX extraction increments | G03 | I01, I02, I03 |
| I09 | Optional local OCR with page/image coordinates | G03, G09 | I01, I02, I03, I04 |
| I10 | Versioned conversation membership and conversation summaries | G09 | I05, I06 |
| I11 | Evidence-backed commitments, dates, tasks and entities | G09 | I05, I06 |
| I12 | Scoped body/attachment/conversation question answering | G04, G09 | I03, I04, I05, I06; conversation scope also I10 |
| I13 | Corpus-scale qualification and justified retrieval optimizations | G04, G08 | I01, I02, I03, I07 |
| I14 | Packaged native qualification and release/rollback evidence | G07, G08 | Selected release scope, including I01–I07 and I13 for first pilot |

Current delivery order (user-directed, 2026-10-11): implement the remaining feature stack first—Office extraction, conversation membership and summaries, structured commitments, scoped Q&A, optional OCR and practical model/resource controls. Existing runtime/evidence/model foundations remain the base. Build checks and focused behavior checks follow implementation; I13/I14 broad smoke, scale, review and release campaigns are deferred until the feature stack is connected. Earlier acceptance criteria below describe eventual qualification, not permission gates for writing feature code. See [the active feature-first goal](../PLAN.md#active-feature-first-goal).

### I01 — Freeze the baseline before tuning

Deliver: extend the existing 11-mail/16-query regression with source-family-separated development, calibration and locked evaluation partitions. Include at least 100 documents/100 retrieval queries and 50 summary cases as proposed by G00; add labeled negative, multilingual, attachment-dependent, contradictory, malformed, truncated and prompt-injection cases. Record expected source spans independently of model outputs. Define separate fixtures/rubrics before starting each later task or format branch.

Measure cached-read, lexical/hybrid search, parser/model cold and warm runs, peak RSS, disk/WAL growth and queue age on a recorded machine/build. Record minimum supported memory and CPU execution mode, and compare generation candidates on license/redistribution, structured output, offline installation, quality and measured resource use. No model is selected by this planning change.

Done when: dataset hashes and split rules are frozen; the runner emits per-case outcomes and identities; resource ceilings and quality thresholds are recorded before tuning. Retain G04/G06 pilot targets as provisional until this freeze. Cached-read p95 target remains ≤250 ms and ≤2× idle baseline under indexing on the reference machine. A missed target produces a documented scope/performance decision, not a fabricated passing baseline.

### I02 — Make background work fair and bounded

Deliver: a scheduler over existing job adapters, keeping source acquisition, extraction, embeddings and generation as distinct resource classes. Add bounded admission, memory reservations, typed queue-full outcomes, per-class progress and independent control. Foreground cached reads bypass expensive-work admission. Interactive model/evidence requests queue promptly rather than hold an unbounded RPC; worker reservation still precedes lease claim. Preserve the current durable pause semantics: admitted work may finish, explicit work remains allowed and resume never retries cancelled jobs.

Start with non-preemptive bounded jobs and a configurable scheduling policy. Proposed fairness rule for a shared eligible resource: no more than three interactive admissions before one waiting backfill admission; expired, cancelled or resource-ineligible work is excluded and reported. Freeze concurrency/memory settings at I01; fairness is measured in admission opportunities as well as wall time. A stuck job must hit its deadline. Model startup and long attachment work cannot hold the SQLite mutex.

Include owner lifetime/configuration changes, sleep/wake recovery and model idle eviction. On the first accepted platform, expose battery/low-power policy and a manual override; report unknown power state explicitly. A profile-wide policy is authoritative across clients. Battery/thermal controls are capability-specific and need native evidence before advertisement.

Done when: sustained interactive and background loads both progress within the configured policy, queues stay bounded, deadline/cancel/shutdown reap workers, pause/restart preserves intent, and ordinary reads meet I01 limits. Test two clients, source/model changes and control traffic while data RPCs are blocked. Windows owner IPC/default activation are separate platform increments under I14, not implicit Linux acceptance.

### I03 — Build evidence packets before generation

Deliver: an Evidence service over complete snapshot/hydration ports. Select multiple body/attachment passages with source/association revisions, extractor/chunk identities, Unicode/page locators, selection policy and coverage. Identify authored text, quoted replies and signatures as versioned annotations without rewriting raw content. Preserve headings/table relationships when available; deduplicate ranking/context while retaining all source associations.

Proposed first packet ceilings: 16 passages, eight documents and 24,000 text characters; these are owner-side ceilings, not a model context promise. Apply the selected backend's actual tokenizer and context reserve as an additional bound. Merge overlapping spans without losing coordinates. Requests explicitly select attachment IDs and may constrain account/mailbox/time. Summary selection must cover selected content when it fits; otherwise expose omissions/partial scope rather than implying a top-ranked snippet represents a whole document. Search selection and whole-email summary selection use separate named policies.

Done when: packets needing several passages include the required evidence, every locator round-trips, budgets hold, deterministic selection is reproducible, and source changes during assembly reject publication or return an explicitly stale packet. Cross-profile/account fixtures, duplicate quotations, attachment-only answers, missing pages and unsupported documents pass. Quality comparisons retain the existing lexical/semantic/hybrid baselines; similarity is never interpreted as a probability.

### I04 — Introduce a controlled generation runtime

Deliver: separate EmbeddingBackend and AnalysisBackend ports, keeping current pinned E5 behavior compatible. The analysis worker receives only a bounded evidence packet and task configuration, with no DB handle, credential store, network or mail-action tools in local mode. Version the weight/tokenizer/template/quantization/runtime/settings identity; support verified explicit install, staged activation, idle unload and rollback. No implicit downloads or remote fallback.

Select an engine/model only after I01 comparisons and current upstream license/advisory/platform review. Extend effective capability reporting with task versions, model availability, permission guarantees, supported context and resource limits. Implement permission confinement for the pilot platform; resource limits alone do not qualify it. Retain typed timeout, unavailable, invalid-output, memory-pressure and cancelled outcomes.

Done when: real offline inference passes the frozen task evaluation and model contract tests; forbidden filesystem/network/process access fails; model/policy replacement cannot publish an old result as current; startup, eviction, crash and OOM leave ordinary mail use available. Remote backends remain an optional later branch requiring a separate scoped-consent, cost and uncertain-dispatch design.

### I05 — Ship a cited email summary through durable analysis jobs

Deliver: an Analysis service with one initial task version: selected cached email plus explicitly included supported attachments → short summary, cited factual statements, conflicts and unresolved questions. Store request identity/input manifest, attempts, validated result and freshness separately. Request/job identity is distinct from artifact identity. First delivery does not coalesce separate callers' jobs, avoiding ambiguous cancellation ownership.

Background extraction/embedding continues under the profile admission policy. Generated summaries start as explicit requests; automatic generation is a later opt-in policy over selected accounts/tasks/cached sources, with per-profile compute/storage budgets and bounded backfills. It must coalesce obsolete source versions, expose why work was skipped, and never implicitly download attachments or enable a remote provider. Model/prompt upgrades rebuild only affected derivatives; cancellation and pause retain their separate meanings.

Implemented experimental APIs: `analyze_message`, `get_analysis_job`, `read_analysis_result`, `cancel_analysis_job`; canonical schemas and implementations ship together. Submission validates scope/budgets and returns a durable handle promptly. Exact command replay returns its original receipt; a changed payload conflicts. Publication and downstream enqueue share a fenced transaction. Cancellation invalidates publication before signalling the worker; source/model/task changes make affected outputs stale or obsolete. Checkpoint/restart local derivation only, with bounded retries; deterministic bad output does not loop indefinitely.

Done when: real client → service → worker → SQLite → cited readback passes, every citation resolves to the immutable input manifest, unsupported/omitted content remains visible, and invalid output is a typed failure. G06 pilot gates are 100% locator validity, ≥95% supported reviewed factual claims and ≥90% appropriate abstention on insufficient-evidence cases, frozen at I01 with denominators and reviewer disagreement. A fake backend proves orchestration only; real-model evaluation proves the measured quality. No summary can mark Seen, send mail, open URLs or create tasks automatically.

### I06 — Deliver coherent CLI and GUI workflows

Deliver in two increments: (a) global body/attachment lexical/hybrid search with source navigation and a visible background pause/resume/status control; (b) selected-content preview, summary submission/progress/cancel, coverage/freshness display and clickable citations. Use canonical shared schemas/generated types and capabilities; proposed CLI analysis commands map to the same services. Model installation/configuration is a distinct explicit workflow.

Done when: CLI and desktop see the same scope/status/results; native keyboard/focus/accessibility and stale-response tests cover message/profile switching, cancellation, restart, missing model and partial extraction. Independent control remains serviceable during inference. Paused automatic work, running explicit work, cancelled work and stale results have distinct labels. GUI search is usable without a generation model; cached reading remains usable without either model. Existing open WebKit/native acceptance issues stay recorded.

### I07 — Bound storage and make cleanup recoverable

Deliver accounting for active/historical raw and derived data, vectors, retained analysis, WAL, models, temporary files and backups, with attribution when assets are shared. Define configurable soft/hard derived quotas and reservation-before-job behavior. At the hard ceiling, new derived work pauses/fails with a recoverable quota status; reads and remote receipt handling continue. Preserve current raw mail by default; raw eviction requires its own explicit policy.

Implement reachability-based, transactional/batched GC with preview and interruption recovery. Live entry/source associations, jobs, retained-result citations, pending remote operations and user feedback are roots. Expired derivative removal cannot delete bytes still shared by another root. Model retirement is separate from per-profile GC. Stale-result retention and citation availability are explicit; deletion never claims secure erasure across backups or providers.

Done when: crash/disk-full/cancel during cleanup and migration preserve roots; backup/restore retains policies, evidence and receipt semantics; quotas cannot cause an unbounded enqueue loop; old readers reject unsupported schema before mutation. Include pre-upgrade backup and migration tests for each schema increment. Complete retained-analysis cleanup after I05 and before first-pilot release.

### I08 — Add Office formats in separate increments

Deliver an extractor registry and independently versioned adapters, first DOCX paragraphs/tables, then XLSX sheet/cell ranges and cached formula values, then PPTX slide/text/table coordinates. Each increment includes bounded ZIP expansion, member counts, document/text budgets and content sniffing; ignore or reject external relationships, macros and embedded execution. Never evaluate spreadsheet formulas. Password-protected and legacy binary Office remain explicit unsupported/encrypted outcomes until separately qualified.

Done per format when: independent multilingual/table fixtures verify text and locators, malformed/archive-bomb fixtures stay within limits, one bad attachment leaves sibling/body results usable, source/extractor upgrades invalidate only appropriate products, and page/sheet/slide navigation works through the same evidence APIs. Freeze extraction fidelity targets for each format at I01 before adapter tuning. Existing text/PDF operation does not depend on installing Office components.

### I09 — Add optional local OCR

Deliver bounded raster/image-only-PDF rendering and OCR as separate isolated stages with explicit language-pack installation and model identities. Preserve page/image identity, reading order and bounding-box coordinate transforms; distinguish OCR-derived text from embedded text and avoid duplicate passages on mixed PDFs. Never overwrite original bytes or silently replace reliable embedded text.

Done when: held-out printed Chinese/English, rotated, low-resolution, table and mixed-page fixtures meet predeclared character/word error and location targets; low-confidence/unreadable regions remain visible; decompression/pixel/page/memory/deadline limits and cancellation pass. Handwriting and unsupported languages are separate capabilities. OCR is optional and budgeted independently; unavailable language packs do not block ordinary extraction.

### I10 — Add versioned conversations and summaries

Deliver an explicit conversation-membership service before thread generation. Use scoped References/In-Reply-To/Message-ID evidence with duplicate-ID, missing-parent and ambiguity handling; subject similarity alone cannot silently merge conversations. Maintain membership revision/manifests, original mailbox identities and account boundaries. A request may select an explicit message set when inferred membership is incomplete.

Done when: membership fixtures include reordered arrival, duplicated IDs, cross-account lookalikes, changed/deleted membership and quoted duplicates; summaries cite original messages and attachments, preserve chronology/conflicts, and invalidate when membership or source inputs change. Qualify against a separate conversation corpus/rubric, not the single-email summary score. User corrections remain explicit metadata rather than rewriting source mail.

### I11 — Extract commitments, dates, tasks and entities

Deliver task-specific structured output containing actor, action/entity, status, original date phrase, normalized date/time when justified, timezone/ambiguity, and citations. Distinguish a request, an explicit commitment, a tentative suggestion, a completed action and a retracted commitment. Resolve relative dates against a documented validated message timestamp/timezone policy; missing timezone or ambiguous phrasing remains unresolved. Preserve original language and values.

Done when: independently labeled negation, conditional promises, corrections, conflicting attachments, numeric/date and Chinese/English fixtures meet pre-frozen precision/recall targets by field and task. All evidence references are valid; timezone/date invention fails acceptance. A proposed task needs an explicit user command to create it; retries use an idempotency key, with no automatic calendar/mail action.

### I12 — Answer scoped questions with evidence and abstention

Deliver a Q&A use case over I03 retrieval and bounded multi-passage context. Requests fix profile/account/mailbox/time and selected-source scope; conversation scope uses I10 membership. Results cite factual claims, report conflicting evidence, and distinguish no relevant evidence from missing/unindexed/unsupported content. Unsupported questions receive explicit abstention; remote search/URL fetching is excluded from the local task.

Done when: locked questions needing several body/attachment passages, exact identifiers, cross-language paraphrases, contradictions and unanswerable cases meet declared retrieval and answer-support thresholds. Evaluate retrieval misses separately from generation errors, and assert filters/locators on every case. Source/index revision changes invalidate stale results; no broadening of scope to improve apparent answerability.

### I13 — Measure scale and qualify optimizations

Deliver reproducible 1k/10k/100k-chunk workloads as feasible, including shared sources, attachment-heavy mail and long-running backfills. Record p50/p95 latency, peak RSS, queue-age/progress, cold/warm model costs, writer lock time and disk/WAL growth. Larger corpus qualification is required for the first pilot even if ANN remains unnecessary.

Only propose reranking, ANN, external blobs or larger model pools after identifying a measured bottleneck. Any ANN must preserve scope/version semantics, compare Recall@k against exact search and support rebuild/rollback; incomplete scans cannot claim evidence of absence. Reranking has its own latency/memory/quality budget and does not replace exact-identifier matching.

Done when: I01 responsiveness/resource gates hold for the declared supported corpus, overload is bounded/recoverable and regression reports include identities and hardware. Qualify each optimization as a separate increment with a predeclared improvement target. Retain exact search as a reproducible correctness baseline; rejecting an unnecessary optimization can complete its evaluation decision without claiming the optimization was implemented.

### I14 — Qualify each release on its named platforms

Deliver a release manifest listing enabled formats/tasks/models, schema reader requirements, installation assets, permission guarantees, known gaps and build/fixture hashes. Recheck native dependency advisories/licenses at selection and release. Re-run existing mail uncertainty/recovery checks alongside intelligence checks; feature work cannot weaken SMTP/Sent/Seen guarantees.

Done for a named platform when: its installed package passes cold start, offline use, profile lock/configuration lifecycle, model install/upgrade/uninstall, pause/cancel/shutdown, sleep/wake, backup/restore, source navigation, native keyboard/IME/accessibility and permission tests. Windows/macOS require their own worker and owner implementations and evidence; Linux results cannot qualify them. Keep capabilities disabled where required guarantees are absent. Publish rollback instructions and measured limitations; a release can be accepted for a deliberately narrow platform/scope without marking all G00–G09 complete.

## First implementation handoff and completion record

Start I01 by extending the evaluation runner and recording the reference host; then implement I03's typed evidence packet/service/SQLite snapshot ports and deterministic multi-passage fixtures. Begin I02/I04 against I01's measured budgets. Existing source/lease fences and parse/embedding adapters remain the compatibility baseline. Generation is enabled only after I05/I06/I07 and I13/I14 qualify the chosen first-pilot scope.

Each implementation change records its I-ID and parent G-ID, concrete behavior, affected schema/API, source/build/dataset identities, tests, empirical quality/resource outcomes and remaining native gates. Record implemented subscopes without declaring the whole milestone complete. The execution ledger below supersedes the earlier planning-only handoff.

## Execution ledger — 2026-10-11

Schema 16 adds bounded confined DOCX/XLSX/PPTX text extraction with stored section locators, account-scoped reply-header conversation membership with CLI/reader browsing, GUI local model configuration, and explicit multi-email evidence packets with shared budgets and source fences. These implement portions of I04/I06/I08/I10/I12. Conversation generation, reviewed commitment persistence and OCR remain upcoming feature work. Broad qualification is deferred according to the user's feature-first direction.

Schema 15 feature code now implements batched summary-v2, persisted single-email Q&A, deterministic structured insights, reader controls/source navigation and automatic processing of explicit requests in desktop/stdio owners. See [current implementation](../PLAN.md#latest-feature-implementation--schema-15). Earlier model-quality reports remain attached to their original summary-v1 build.

The I01–I14 goal remains active. These are implementation increments, not release acceptance. [The current stability assessment](../PLAN.md#stability-and-readiness) separates established behavior, newly verified mechanisms, experimental retrieval, known generation failures and unimplemented features.

| Goal | Delivered increment | Remaining acceptance |
| --- | --- | --- |
| I01 | Frozen synthetic 120-mail/240-document retrieval corpus, 120 queries and 100 summary rubrics; disjoint family partitions, fixture hashes, seven integrity checks and a real CLI baseline | Real-model comparisons, independent claim review, release budgets, real inbox diversity and target hardware qualification |
| I02 | Nonblocking single-worker admission; after eligible backfill is observed, at most three new foreground admissions precede its reserved opportunity; pause/cancel clears reservations | Memory/power policy, separate resource classes, sustained contention and native shutdown qualification; admission fairness is not a wall-clock promise |
| I03 | Explicit body/attachment selection, round-robin multi-passage packet, immutable hashes, Unicode locators, omissions and final source revalidation; seven focused tests | Query-conditioned selection, deduplication, reliable structural boundaries, actual tokenizer budgets and broader multilingual evaluation |
| I06 | CLI evidence command; desktop whole-profile lexical/hybrid content search, durable background controls, explicit evidence selection and version-fenced source navigation | Generated-result flow, GUI scope filters, native keyboard/IME/accessibility and packaged-platform acceptance |
| I07 | Explicit bounded preview/apply cleanup of old unreachable projections and terminal jobs; transactional reachability recheck, pagination, deadline and rollback; raw MIME/blobs/mail retained | Automatic quotas, retained analysis lifecycle, disk-full/restore qualification and WAL/model/temp accounting; no disk shrink or secure-erasure claim |

The lexical natural-language development baseline returns zero positive candidates on 57 answerable queries. Preserve that failure in [the evaluation record](../eval/intelligence/README.md); the separate literal-token ingestion/locator smoke passes. No thresholds or labels were changed to improve this result. Frozen summary rubrics contain no generated output or reviewer scores yet.

The desktop flow has 13 WebKit DOM checks using a fake RPC client. Those checks establish rendering and interaction behavior; they do not establish native core integration or screen-reader acceptance. Core RPC and CLI integration is checked separately by the architecture evaluator and Rust tests.

I04 now has an explicit pinned installer, Linux-confined CPU adapter and real offline integration smoke. I05 now has durable idempotent summary requests, immutable evidence/results, bounded queue/recovery, cancellation and source/parser/model/profile/lease fences (17 focused tests). Their full quality and platform acceptance remain open. I08–I12 and full I13/I14 acceptance remain open. Generation quality is not implied by citation membership validation or a successful process smoke. The real seven-case development evaluation failed: five placeholder outputs, one injection-driven false claim, and one supported but incomplete summary. Both independent agent reviews agree that zero of seven summaries meet the full rubric. Keep this candidate development-only; human support/abstention and release qualification remain open.

## Open-source and dependency policy

Heed owns consistency, authorization, recovery, provenance, coverage and task semantics. Reuse libraries for protocols, storage, parsing, inference and OS integration. Evaluate candidates on maintenance/release activity, license and model redistribution terms, platform packaging, parser attack surface, provenance quality, bounded execution, offline behavior and reproducible installation. Check advisories and transitive/native dependencies at selection and release, not just top-level crate counts.

Existing dependencies include rusqlite/SQLite, lettre, mail-parser, native-tls, fastembed/ONNX Runtime, keyring and Tauri. Retain adapters so dependency replacement does not rewrite policy. The pinned IMAP alpha and local patches warrant a separate maintenance decision; retire overrides only after upstream/replacement passes existing contracts. Do not replace libraries solely to claim architectural purity. Avoid writing a PDF/Office engine or model runtime in-house.

Primary references checked 2026-10-10: [SQLite FTS5](https://www.sqlite.org/fts5.html), [lettre 0.11.23](https://docs.rs/lettre/0.11.23/lettre/), [fastembed 7.1.1](https://docs.rs/fastembed/7.1.1/fastembed/), [IMAP alpha documentation and maintainer notice](https://docs.rs/imap/3.0.0-alpha.15/imap/), [Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects), and [current vendor patches](../vendor/README.md). These verify available building blocks, not blanket maturity or security acceptance.

## Execution, evidence and improvement discipline

The narrow stored attachment → restricted Linux PDF worker → versioned document → CLI search → GUI source read path is locally implemented. Continue the active feature stack before broad measurements/evaluation campaigns. Keep generation explicit and source-fenced while its eventual quality and platform qualification remain open.

For each change, record the goal ID, exact behavior, affected contracts/schema, tests and remaining limits. For each acceptance run, store commit/binary/OS/model/extractor/config/fixture hashes and commands with per-case results and cleaned-up process/resource evidence. Distinguish deterministic contract checks, empirical quality measurements, local verification and independent/native acceptance. Do not label roadmap completion from unit tests alone, and do not close existing product/platform issues as a side effect.

Review failures after each milestone, update this ledger and acceptance rationale, and retain earlier frozen benchmark versions. Revise targets openly before the next tuning cycle; never relabel difficult cases to manufacture a pass. Use measurements to decide crate splits, worker concurrency, persistent model pools, storage externalization, ANN and extra models. Expansion should add capabilities behind stable contracts while preserving ordinary email behavior.

Open decisions for G00: reference hardware and first platform; extractor licenses/engines; initial local generation model and memory envelope; sandbox mechanisms; thread membership policy; retention defaults; remote-provider demand; and quality/latency tradeoffs. They are implementation decision points, not reasons to block the planning or baseline inventory.

## API evaluation baseline

[CLI/GUI API vetting](API_VETTING.md) records architecture-based evaluations and client boundary checks. Published schemas and independent desktop control are implemented; experimental analysis contracts are implemented while native platform acceptance remains open. Its local verification does not complete G01/G02/G07 or native platform acceptance. Extend its shared reply corpus and process checks as these goals introduce new contracts.
