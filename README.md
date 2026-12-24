# Heed

Heed is an experimental local-first email client. A headless Rust core owns a profile's SQLite database, synchronization, durable operation receipts and derived content. The Python CLI and Tauri desktop share its versioned RPC API.

## Current capabilities

- Single-account IMAP polling, bounded recent/history reconciliation, offline cached reading and local search.
- Explicit Seen/Unseen intents with durable ordering and readback after uncertain writes. Opening a message does not mark it Seen.
- Fixed-MIME SMTP submission and explicit manual Sent-copy development commands; a complete sending UI is not implemented.
- MIME/text/HTML/nested-message extraction, chunk search, optional offline E5 semantic/hybrid retrieval, and page-bound text-PDF and bounded DOCX/XLSX/PPTX extraction on confined Linux x86_64 workers.
- Account-scoped conversation membership from cached reply headers, model-free insights extraction, and multi-email evidence packets.
- A desktop reading workspace with themes, setup/password recovery, attachment-text reads, independent indexing cancellation, event export and database backup.
- Experimental explainable priority scores; the complete chronological view remains available.

Rust is pinned by [rust-toolchain.toml](rust-toolchain.toml). Current storage schema is 19 and parser version is 3. Conversation summaries/Q&A, OCR, generic model providers, sending UI and storage GC/quotas are planned.

## Build and checks

```sh
cargo build -p heed-core
cargo test --workspace
cargo test --workspace --all-features
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features
python3 scripts/generate-api.py --check
npm --prefix desktop ci
npm --prefix desktop test
npm --prefix desktop run lint
npm --prefix desktop run lint:oxlint
npm --prefix desktop run build
```

Run Cargo commands sequentially in a shared target directory. External evaluators accept `--core` so they can use a frozen executable. Optional model and native transport checks have separate prerequisites; [verification status](docs/CORE_REFACTOR_PROGRESS.md) records their evidence and limits.

Python verification scripts require Python 3.14+. Their development environment
is a virtual uv project: `uv sync --locked`, then `uv run --locked ruff check scripts`.
The root Python project is not a distributable application; the CLI still requires
the Rust core. Existing lint diagnostics remain separate from packaging setup.

## CLI

```sh
python3 scripts/heed-cli.py commands
python3 scripts/heed-cli.py schema mail.search
python3 scripts/heed-cli.py schema get_runtime_status
python3 scripts/heed-cli.py --db /path/to/mail.db message list
python3 scripts/heed-cli.py --db /path/to/mail.db mail search --query handover
python3 scripts/heed-cli.py --db /path/to/mail.db message get ENTRY_ID --view text
python3 scripts/heed-cli.py --db /path/to/mail.db document search --query handover
```

The default CLI starts a short-lived exclusive core. A desktop or other core holding the same profile prevents that mode from opening it. Unix `--shared-core` attaches to the optional per-profile owner; desktop opt-in uses `HEED_SHARED_CORE=1`.

Online commands use an explicit IMAP configuration (or `HEED_DB` / `HEED_CONFIG` / `~/.config/heed/cli.json` defaults) and pass keyring passwords over `--password-stdin` (one-shot commands) or `--password-fd` (Unix `serve`/`serve-shared`/`owner`); `HEED_IMAP_PASSWORD` remains a dev fallback. Set `HEED_READ_ONLY=1` to allow reads and `EXAMINE`/`BODY.PEEK` fetches while blocking flag/send/cleanup mutations. `backfill-bodies` (with `BODYSTRUCTURE` text-part fallback), `backfill-headers`, and `sweep-blobs [--apply]` handle bounded backfill and orphan-blob maintenance. `read` without `--fetch` is cached-only. Offline Seen commands queue local intent; local acceptance and remote confirmation are separate states. [CLI reference](docs/AGENT_CLI.md) describes schemas, pagination and errors.

## Desktop and operations

The desktop uses Tauri 2, React and TypeScript/Vite. Its host owns the core sidecar and enforces an RPC allowlist. Setup and some business dialogs still use native DOM. `HEED_PROFILE_DIR` selects an absolute profile directory; system credentials are not copied into it.

- [Documentation index](docs/README.md): current feature/runbook documents and historical evidence.
- [Architecture](MAIL_CORE_DESIGN.md), [next work](PLAN.md), [intelligence roadmap](docs/INTELLIGENCE_ROADMAP.md).
- [Content/PDF](docs/CONTENT_PIPELINE.md), [offline semantic search](docs/LOCAL_SEMANTIC_SEARCH.md), [API evaluation](docs/API_VETTING.md).
- [Profiles](docs/PROFILE_DIRECTORY.md), [password recovery](docs/ACCOUNT_RECOVERY.md), [backup](docs/DATABASE_BACKUP.md), [events](docs/EVENT_LOG.md).
- [IMAP test servers and SMTP/Sent commands](docs/IMAP_INTEROP.md), [scale benchmark](docs/MAILBOX_SCALE.md).
- [Linux packaging](docs/PACKAGE_VALIDATION.md), [Windows packaging/signing](docs/WINDOWS_VALIDATION.md).

PDF confinement is currently Linux x86_64 only. Historical packaged GUI and Windows results apply to their recorded builds, not automatically to the current source. Native WebView, keyboard/IME/accessibility, release signing and daily-use acceptance remain separate verification work.

## CLI 与 Agent 引导

命令用途、示例、副作用、错误协议及离线验收见 [CLI 与 Agent 引导](docs/AGENT_CLI_GUIDANCE.md)。

## Agent skill

[标准技能说明](skills/heed/SKILL.md) 包含用途、发现命令、平台限制、输出和写入边界。
本地注册时将该技能目录链接到 `~/.agents/skills/heed`；Claude Code 可使用 `~/.claude/skills/heed`。
技能注册不授予远端写入、数据外发或导出权限。
