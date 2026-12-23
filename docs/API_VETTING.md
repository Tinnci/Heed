# CLI and desktop API evaluation

The core-owned registry is [shared/core-protocol.json](../shared/core-protocol.json). It defines every published method's input/output schemas, capability flags, desktop exposure and Agent projections. [generate-api.py](../scripts/generate-api.py) derives Agent schemas and TypeScript types; `--check` detects drift.

## Evidence

The earlier [2026-10-11 report](evidence/api-vetting/2026-10-11/summary.json): 90 checks passed across 33 core methods, 14 Agent commands and 29 desktop-allowed methods, with no missing schemas. [2026-10-10 report](evidence/api-vetting/2026-10-10/summary.json) records an earlier binary and its former gaps; those gaps are not current findings.

Current schema 13 adds two background admission-control methods and two Agent commands: 35 core methods, 16 Agent commands and 31 desktop-allowed methods. The [background delivery report](evidence/background-intelligence/2026-10-11/summary.json) records its separate evaluation; prior reports remain unchanged.

Schema 14 adds source-fenced evidence, explicit cleanup and experimental analysis APIs: 45 core methods, 26 Agent commands and 38 desktop-allowed methods. The [current execution report](evidence/intelligence/2026-10-11/api.json) passes 109 architecture checks. Local execution/recovery correctness does not establish generated summary quality; the [stability assessment](../PLAN.md#stability-and-readiness) records the failed quality evaluation separately. Prior reports describe their original builds.

| Boundary | Checked behaviour |
| --- | --- |
| Framing/replies | 4 MiB frame budget; strict envelope, ID and result/error exclusivity; typed recovery data; malformed streams invalidated |
| CLI process | Four Unix executable-peer failures plus in-memory adversarial cases; no write reuse after transport invalidation |
| Core parsing | Unknown fields rejected for every published method; offline/online restrictions retained |
| Schemas/discovery | Generated artifacts, RPC discovery and representative actual output validation |
| Desktop privilege | Host allowlist and shared reply corpus tested in native Rust; privileged submission/event export stay outside generic desktop RPC |
| Content | Profile/account association, source versions, Unicode/byte locators, cursor invalidation and bounded readback |
| Recovery | Business rejection retains the connection; transport failure does not imply permission to replay remote writes |

```sh
python3 scripts/generate-api.py --check
cargo build -p heed-core
python3 scripts/evaluate-api-contracts.py --core target/debug/heed-core --report /tmp/heed-api-report.json
cargo test -p heed-core --test api_vetting
cargo test -p heed-desktop
```

Freeze the executable while an external evaluator is running; reports record its hash. Source associations are correctness boundaries within a profile, not a multi-user authorization model. This evaluation does not cover native WebView/keyboard/accessibility, every valid schema permutation, calibrated latency, all malicious-server behaviours or Windows execution. [Follow-up tests](ARCHITECTURE_FOLLOWUPS.md) separately cover worker interruption, confinement and PDF page navigation.
