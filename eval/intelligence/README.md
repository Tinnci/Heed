# Intelligence evaluation foundation

This is an independently specified **synthetic regression foundation**, not evidence
of real-inbox quality. No model generated the expected claims or relevance labels.
Scenario facts, query intents, qrels and expected spans were authored and assembled
before running retrieval. Shared scenario templates remain a limitation even though
source families are disjoint. No model or threshold was selected from these results.

## Frozen fixtures

`manifest.json` identifies and hashes the three quality fixture files:

- `corpus.json`: 120 messages, 120 text attachments, 240 documents, five languages.
- `queries.json`: 120 queries, including 48 attachment-dependent, 24 unanswerable,
  and 24 English decision paraphrases (16 target non-English sources; eight are
  English controls in the nominal `cross_language` category). Graded relevance is message-level; required
  evidence separately specifies body or attachment source text.
- `summaries.json`: 100 independently specified task/rubric cases, including 20
  insufficient-evidence cases. Cases cover misleading quotations, superseded
  proposals, repeated quotes, uncertain dates, and incomplete source coverage.
  There are **no generated summary outputs or reviewer scores yet**.

Source families contain three related messages and belong entirely to development
(24 families), calibration (8), or locked evaluation (8). Queries and summary cases
inherit the same family partition. Different partitions reuse scenario templates;
this split does not establish independence from their vocabulary or structure.
Coverage-fault summary fixtures are expected behavior specifications, not parser
malformation/truncation tests.

Do not alter frozen labels to improve a model's score. A future correction requires
a new dataset identity, its rationale and separate reports. Do not select models,
retrieval settings or abstention thresholds using locked results. Integrity tests
may inspect all partitions without running model or retrieval evaluation.

## Reproduce

```sh
python3 scripts/evaluate-intelligence-baseline.py --self-test
python3 scripts/evaluate-intelligence-baseline.py \
  --core target/debug/heed-core \
  --output .cache/intelligence-development.json
# Requires an explicitly installed, verified local embedding model and compatible core:
python3 scripts/evaluate-intelligence-baseline.py \
  --core target/debug/heed-core --model /absolute/path/to/model \
  --modes lexical semantic hybrid --output .cache/intelligence-model-development.json
```

Execution defaults to development. Use `--split calibration` only for explicit
calibration. Locked or all-partition execution additionally requires `--allow-locked`.
The runner never downloads models or contacts mail servers. It reuses the real
Python CLI → framed RPC → core → temporary SQLite pipeline, checks result schemas,
round-trips returned locators, and verifies zero mail operations/submissions/events.
A separate literal-token smoke verifies ingestion/search independently of natural
language query quality; smoke results are excluded from quality metrics.

`reference-development.json` records the initial lexical measurement and actual
binary/dataset hashes, hardware, OS, query rankings, Recall/MRR/NDCG@1/3/10 and
candidate false-positive rate on negatives. Negative queries are excluded from
positive relevance denominators. The frozen quality fixtures were not changed
following this run; the literal smoke is a harness check only.

## Recorded result and its limits

The development run contains 72 messages / 144 documents / 72 queries. Natural
language lexical retrieval returned zero candidates: Recall/MRR/NDCG were **0** on
57 answerable queries, and candidate false-positive rate was **0** on 15 negatives.
The separate literal-token ingestion and locator smoke passed. This is a baseline
failure for natural-language questions, not a quality acceptance.

Reference host: WSL2 Linux x86_64, Intel i5-14600K, 12 visible logical CPUs,
24,612,320 kB visible memory, Python 3.13.5. Initial run: 4.02 seconds total;
CLI search median 36.08 ms, p95 62.63 ms, max 89.94 ms. OS-reported maximum child
RSS was 124,496 KiB. This maximum includes Python harness/binary hashing and the
preceding smoke; it is neither isolated inference memory nor summed concurrent
memory. Detached shared-owner/worker memory is not reliably accounted for by
this child-usage statistic. CLI latency includes startup and IPC; no persistent-owner latency is
implied. Measurements are a single run on a shared development host with no CPU/memory
reservation; parallel development workloads may affect them. They are not portable
production SLOs.

Harness safety limits are 900 seconds overall by default, 90 seconds per CLI
invocation, and 90 seconds for the literal smoke. A timed-out main run terminates
its process group. These limits are not resource-aware scheduling acceptance.

## Offline E5 development comparison

`reference-development-e5.json` uses the existing verified offline multilingual
E5-small model, frozen executable hash and unchanged development queries. All
returned locators were rehydrated through the CLI; this exhaustive evidence replay
accounts for much of the 558-second harness runtime.

| Mode | Recall@1 | Recall@10 | MRR@10 | NDCG@10 | Negative candidate rate | CLI p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lexical | 0% | 0% | 0 | 0 | 0% | 51.61 ms |
| Semantic | 66.67% | 94.74% | 0.7381 | 0.7871 | 100% | 84.63 ms |
| Hybrid | 66.67% | 94.74% | 0.7381 | 0.7871 | 100% | 88.56 ms |

Relevance denominators are 57 answerable questions; negative candidate rate uses
15 insufficient-evidence questions. Returning a semantic candidate is not an
answer or calibrated confidence. Every negative returned candidates, so these
results do not qualify abstention. Hybrid equals semantic here because the
natural-language lexical queries returned no candidates. The model was already
pinned; no model selection or download took place. Calibration and locked
partitions were not executed. Child maximum RSS was 203,488 KiB, with the same
harness/detached-worker limitations described above.

## Remaining I01 gates

- Qualify calibration/held-out retrieval and isolated model load/inference resource
  behavior; the development-only comparison above is complete.
- Review generated summary claims and insufficient-evidence behavior with two
  independent reviewers, publishing raw denominators and disagreements. Frozen
  proposed quality gates: 100% locator validity, ≥95% supported reviewed factual
  claims, ≥90% appropriate abstention. No current score is asserted.
- Measure cached reads, control responsiveness and foreground degradation during
  realistic concurrent backfill, including worst-case attachments.
- Approve release performance/memory/disk budgets from measured target hardware;
  current harness timeouts are only execution safeguards.
- Qualify real inbox diversity, larger corpora, native packaged platforms and
  battery/thermal behavior. This synthetic corpus cannot close those gates.

## Bounded foreground/backfill runtime probe

```sh
python3 scripts/evaluate-intelligence-runtime.py \
  --core /absolute/path/to/feature-enabled/heed-core \
  --model /absolute/path/to/verified/model \
  --output .cache/intelligence-runtime.json
```

`runtime-development.json` is a separate disposable 48-mail workload. It uses
persistent independent shared-owner connections for cached text reads and control,
measures an idle baseline, resumes real offline E5 backfill, then pauses and durably
cancels remaining jobs. No local IMAP server is required. It does not run frozen
quality queries or change their labels. Script caps are 16–64 mails, 1–20 seconds
of active measurement and a 60-second first-publication deadline.

The recorded run passed: 411 active samples in 5.01 seconds; indexed chunks
advanced from one to five while queued work remained. Cached-read p95 was 0.90 ms
(idle 0.68 ms); control p95 was 1.03 ms (idle 0.62 ms). First publication followed
resume by 8.37 seconds; pause took 0.61 ms and durable cancellation 1.78 ms.
No mail mutation, submission or interaction event was created.

A Linux `/proc` sampler observed owner and inference descendants every 50 ms.
Sampled peak aggregate RSS was 1,518,160 KiB; summing RSS double-counts shared
pages and can miss short-lived peaks. CLI proxies and unrelated host processes
are excluded. This is more useful than the baseline harness child maximum, but
still does not establish an upper memory bound or a portable resource budget.

These persistent-RPC numbers exclude client startup and cannot be directly
compared with the one-shot CLI quality-run latencies. Progress under this small
load demonstrates coexistence, not scheduler starvation bounds, large-corpus
qualification, blocked-data-RPC control bypass or native platform acceptance.
The script reports a failed probe if it observes fewer than 20 active samples or
no further background publication.
