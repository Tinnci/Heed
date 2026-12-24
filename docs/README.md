# Documentation index

Current implementation: 2026-10-11 background-indexing delivery (mail foundation `1b16e5f`), Rust 1.99.0, storage schema 19, parser version 3. Code, manifests and generated API checks verify implementation facts; proposed features are labelled in the roadmap.

| Topic | Current document |
| --- | --- |
| Start/build/use | [Repository README](../README.md) |
| Architecture and next work | [Mail core](../MAIL_CORE_DESIGN.md), [plan](../PLAN.md) |
| Validation | [Core status](CORE_REFACTOR_PROGRESS.md), [API checks](API_VETTING.md), [follow-up delivery](ARCHITECTURE_FOLLOWUPS.md) |
| Content and intelligence | [Extraction](CONTENT_PIPELINE.md), [semantic search](LOCAL_SEMANTIC_SEARCH.md), [background runtime](BACKGROUND_INTELLIGENCE.md), [future goals](INTELLIGENCE_ROADMAP.md) |
| API/application behaviour | [CLI](AGENT_CLI.md), [client consistency](CLIENT_CONSISTENCY.md), [local services](LOCAL_APPLICATION.md), [remote execution](REMOTE_EXECUTION.md) |
| Data and accounts | [Profiles](PROFILE_DIRECTORY.md), [credentials](ACCOUNT_RECOVERY.md), [backup](DATABASE_BACKUP.md), [events](EVENT_LOG.md) |
| Interoperability and performance | [IMAP/SMTP harnesses](IMAP_INTEROP.md), [history recovery](HISTORY_SYNC_RECOVERY.md), [mailbox scale](MAILBOX_SCALE.md), [retrieval evaluation](../eval/retrieval/README.md) |
| Desktop | [Design](../DESIGN.md), [workspace ownership](UI_WORKSPACE_STATE.md), [layout preview](UI_LAYOUT_COMPARISON.md) |
| Platform | [Linux packages](PACKAGE_VALIDATION.md), [Windows packages](WINDOWS_VALIDATION.md), [toolchain](RUST_TOOLCHAIN.md) |
| Historical decisions/evidence | [Decisions](../DECISIONS/README.md), [lossless archives](archive/README.md), [evidence index](evidence/README.md) |

Historical Markdown snapshots are short references to a byte-verified archive. Raw JSON reports, screenshots and other artifacts remain in their original directories. Old test counts, review roles, design-session prompts, task freezes and issue-closing instructions describe earlier sessions; they are not current project instructions. Earlier platform runs are not acceptance of later binaries.
