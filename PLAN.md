# Current work

Updated 2026-10-11; current storage schema is 18 and parser version is 3 (intelligence delivery builds on `1b16e5f`). [Architecture](MAIL_CORE_DESIGN.md), [verification](docs/CORE_REFACTOR_PROGRESS.md) and [documentation index](docs/README.md) own the detailed facts.

## Delivered

The modular Rust/SQLite core, shared local/remote application services, Unix opt-in owner, durable Seen scheduling, source/version-bound content pipeline, optional offline retrieval and desktop reading workspace are implemented. The [six architecture follow-ups](docs/ARCHITECTURE_FOLLOWUPS.md) add complete API schemas/generated clients, independent control, durable derived cancellation, content ports, confined Linux text-PDF extraction, coverage and diagnostics.

Durable automatic-indexing pause/resume, CLI/desktop contracts and recovery/admission tests are delivered; see [background intelligence](docs/BACKGROUND_INTELLIGENCE.md) for the completed goals and ordered next milestones.

## Latest feature implementation — schema 18

Schema 18 adds nullable `in_reply_to`/`references_json` columns for offline conversation threading without requiring cached raw MIME, paired with bounded `backfill-headers`, `backfill-bodies` (`BODYSTRUCTURE` text-part fallback), `sweep-blobs`, `HEED_READ_ONLY=1`, and the stdio MCP adapter (`scripts/heed_mcp.py`).

### Earlier milestone — schema 16

DOCX, XLSX and PPTX text extraction now uses bounded in-memory ZIP/XML parsing inside the existing confined parser worker. Worksheet labels and cell addresses, slide labels and document-section labels follow stored text into search, evidence, insights and source readback. Formula values are labeled as cached; images, charts, formula calculation and presentation notes remain outside this extractor. Parser version 3 queues reparsing when explicitly processing cached sources.

Conversation list/read APIs and CLI commands group account-scoped cached reply headers without subject fallback. The reader can inspect membership, incomplete header coverage and open a member using its authoritative local entry ID. Ambiguous duplicated Message-IDs are not used to merge unrelated sources. The graph snapshot is bounded to 2,000 entries / 8 MiB and pagination is revision-fenced.

Tools can explicitly configure an already installed local analysis model and inspect its identity/budgets. Multi-email evidence selection allocates shared passage/document/character budgets across explicit selections and preserves individual source packets and locators. This is the evidence foundation for conversation summaries and Q&A; those generated conversation tasks are still pending.

## Latest feature implementation — schema 15

Summaries now batch up to 24,000 characters across 16 body/attachment passages, use task-specific instructions and merge cited claims. `analysis ask REQUEST_UUID ENTRY_ID QUESTION` queues scoped email Q&A with persisted question/task identity. `message insights ENTRY_ID` extracts dates, amounts, email addresses, HTTP links and action candidates without a model, preserving original spans and quote/signature attribution. The reader exposes summary, question and insight controls with source navigation; requested analysis runs automatically in long-lived stdio/desktop owners, with result refresh while queued/running. Automatic MIME/embedding backfill remains opt-in.

This is feature implementation, with Rust compilation and the desktop build checked. The schema 14 evaluations below describe their original summary-v1 implementation; they have not been rerun for summary-v2 or Q&A.

## Stability and readiness

“Locally verified” means the named behavior has passing regression/integration evidence on this Linux development host. It does not mean a production release or native-platform qualification.

| Capability | Current assessment | Safe expectation and limits |
| --- | --- | --- |
| Mail identity, cached reads, local intent and uncertain receipts | Established foundation, locally verified | Intelligence does not own Seen/send/replay decisions. Native packaged acceptance and some SMTP interruption/cancellation work remain open. |
| MIME/text and supported text-PDF extraction | Implemented, locally verified within declared limits | Unsupported/encrypted/truncated content is reported; PDF confinement currently targets Linux x86_64. Office extraction is newly implemented in schema 16; OCR remains pending. |
| Lexical/literal content search and source readback | Implemented, locally verified | Exact-token retrieval and Unicode locators work. Lexical natural-language questions scored zero in the frozen development baseline. |
| Evidence packets and job lifecycle | Newly implemented, locally verified | Deterministic selected passages, omissions, source fences, bounded queue/recovery/cancel and immutable artifacts pass tests. Evidence selection is conservative and incomplete; runtime correctness does not prove summary quality. |
| Semantic/hybrid retrieval | Experimental, useful candidate retrieval | Development Recall@10 94.74%, top-1 66.67%; all 15 unanswerable queries returned candidates. No calibrated “no answer” decision. |
| Generated email summaries | Known quality failure; development-only | Five of seven outputs were meaningless placeholders; one repeated an injected false budget. Two independent agent reviews found only one supported claim and zero fully satisfactory summaries. Citation locators were valid. Model configuration is explicit; generation is not enabled by default. |
| Background scheduling and cleanup | Bounded implemented increments, locally verified | Single-worker admission fairness and explicit transactional derived cleanup work. Full resource/power policy, quotas, result retention and large-corpus qualification remain open. |
| GUI intelligence flow | Implemented and locally checked | 195 frontend tests and 19 WebKit DOM checks pass; DOM RPC is fake, core integration is checked separately. Native keyboard/IME/screen-reader/packaging acceptance remains open. |
| Office text and conversation membership | Newly implemented, pending broader qualification | Schema 16 implements supported Office text, reply-header membership and explicit multi-email evidence. OCR, generated conversation summaries/Q&A and persisted reviewed commitments remain pending. |
| Windows/macOS intelligence confinement and release qualification | Not qualified | The generation adapter fails closed outside supported Linux confinement. No cross-platform release-readiness claim. |

Reference quality data and its limitations live in [eval/intelligence](eval/intelligence/README.md). Generated-output checks, [desktop agent review](eval/intelligence/analysis-review-desktop.json) and [runtime agent review](eval/intelligence/analysis-review-runtime.json) distinguish citation correctness from factual support. These reviews are model-based development assessments, not independent human release qualification.

The stable product boundary should remain mail, supported extraction, search and source inspection. Keep generated summaries explicitly experimental until a new version passes support, missing-fact, injection and abstention evaluations. Preserve the failed version as a baseline; changing prompts requires a new task/template identity and a separate report.

## Active feature-first goal

Implement usable feature slices in this order. Compilation and focused checks follow changed code; broad smoke runs, benchmarks, independent quality reviews and release qualification are deferred until the feature stack exists.

| Order | Feature outcome | Delivery boundary |
| --- | --- | --- |
| 1 — implemented | DOCX/XLSX/PPTX attachment text | Confined bounded extraction; stored sections; lexical/semantic retrieval; exact evidence and GUI source navigation. |
| 2 — implemented | Conversation membership | Account-scoped header relationships; authoritative entry IDs; explicit incomplete coverage; shared list/read APIs and CLI. |
| 3 — implemented | Practical local model controls | Configure an already installed verified local runtime from the GUI; current model state and actionable errors. |
| 4 | Conversation summaries and scoped Q&A | Explicit selected-message/attachment evidence, per-source provenance, durable task identity, cancellation and stale-result fences. |
| 5 | Structured commitments and entities | Persist reviewed candidates with owner/date/status, source links and explicit user decisions. |
| 6 | Optional OCR and resource controls | Explicit offline OCR adapter, supported-source coverage, model/storage controls and bounded background policies. |

Delivered foundation: single-email summary batching, single-email Q&A, model-free insights, durable requested background work, source inspection and derived cleanup. Existing quality reports remain historical evidence rather than prerequisites to writing the next features. A feature is recorded as delivered only when its code and intended client flow are connected; this table does not claim production qualification.

## Open work

| Area | Next outcome | Acceptance still needed |
| --- | --- | --- |
| Runtime | SMTP forced interruption; SMTP/Sent RPC task registration; shared-owner configuration lifecycle | Stalled DNS/socket tests, receipt preservation, fairness and default-owner/platform acceptance |
| Content/intelligence | Broader extraction, evidence selection, replaceable model execution and grounded analysis | Task-specific datasets, provenance, abstention and failure/resource tests; see [G00–G09](docs/INTELLIGENCE_ROADMAP.md) |
| Storage | Quotas, retained analysis lifecycle and storage accounting | Protect raw references, pending operations and user feedback; recovery/migration tests |
| GUI | Summary-to-source workflow, scope filters and remaining dialog/root migration | Native focus, cancellation, stale-response and accessibility checks |
| Platform/release | Equivalent worker confinement outside Linux x86_64; current packaged acceptance | Windows/macOS runtime, installation, WebView2, signing and real-use checks |
| Scale | Large-corpus latency and memory measurements | Versioned datasets, hardware/build identity, queue progress and exact-search comparisons |

The historical narrow-viewport WebKit matrix had four baseline focus/scroll failures (135/139 passed). Native modal keyboard, IME, screen-reader and DPI acceptance remain incomplete. Layout prototypes are alternatives, not an approved production redesign.
