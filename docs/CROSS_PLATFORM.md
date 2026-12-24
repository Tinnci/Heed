# Cross-Platform Support Matrix

This document records Heed's actual platform support in the current repository. Capabilities marked as unavailable fail closed or remain explicitly gated rather than degrading silently.

| Capability | Linux x86_64 | macOS | Windows |
| --- | --- | --- | --- |
| Headless Rust core (`heed-core`) | Supported; primary dev host | Builds & core unit/integration tests run in CI (`macos-latest`) | Builds & core unit/integration tests run in CI (`windows-latest`) |
| Parser sandbox confinement (`core/src/worker_sandbox.rs`) | Supported (`linux-seccomp`: `close_range`, x32 rejection, `PR_SET_NO_NEW_PRIVS`, BPF allowlist) | Unconfined (`worker_sandbox::supported() == false`; fails closed where confinement is required) | Unconfined (`worker_sandbox::supported() == false`; fails closed where confinement is required) |
| Desktop -> core credential transport (`desktop/src-tauri/src/main.rs`) | Anonymous pipe FDs (`--password-fd` / `--smtp-password-fd`) with `env_remove` | Anonymous pipe FDs (`#[cfg(unix)]`) | Falls back to `HEED_IMAP_PASSWORD` environment variable (`#[cfg(not(unix))]`); `--smtp-password-fd` is not wired |
| CLI one-shot credential transport (`scripts/heed-cli.py`) | `--password-stdin` (keyring); `HEED_IMAP_PASSWORD` dev fallback | `--password-stdin` (keyring); `HEED_IMAP_PASSWORD` dev fallback | `--password-stdin` (keyring); `HEED_IMAP_PASSWORD` dev fallback |
| Shared core owner (`HEED_SHARED_CORE=1` / `--shared-core`) | Supported (Unix domain socket) | Unix domain socket (`#[cfg(unix)]`) | Not implemented |
| CLI (`scripts/heed-cli.py`) & stdio MCP (`scripts/heed_mcp.py`) | Supported (Python 3.14+) | Supported (Python 3.14+) | Supported for core RPCs (no shared-owner socket) |
| HTML render (`heed_render_html` / `get_rendered_message`) | Supported (pure-Rust sanitizer + iframe sandbox/CSP) | Supported (pure-Rust sanitizer + iframe sandbox/CSP) | Supported (pure-Rust sanitizer + iframe sandbox/CSP) |
| Release artifacts (`.github/workflows/release.yml`) | `heed-core` release binary + SHA-256 checksum (draft on `v*` tags) | `heed-core` release binary + SHA-256 checksum (draft on `v*` tags) | `heed-core` release binary + SHA-256 checksum (draft on `v*` tags) |
| CI coverage (`.github/workflows/quality.yml`) | Full Rust, Python, and desktop checks on `ubuntu-latest` | `cross-platform-core` matrix (`--lib`, `protocol`, `sync_service`) on `macos-latest` | `cross-platform-core` matrix (`--lib`, `protocol`, `sync_service`) on `windows-latest` |

## Current Gaps

- **Non-Linux worker confinement**: Equivalent OS sandboxing (Seatbelt/AppContainer or Job Object) is not implemented on macOS or Windows; generation/parser paths that require confinement fail closed outside Linux x86_64.
- **Windows desktop credential passing & shared owner**: Replacing `HEED_IMAP_PASSWORD` env-var passing and adding a Windows named-pipe shared owner remain open work.
- **Packaged desktop acceptance**: Passing `cross-platform-core` CI verifies the headless core only; native WebView2/WKWebView/WebKitGTK packaging, signing, keyboard/IME, and accessibility checks remain separate platform validation (`docs/PACKAGE_VALIDATION.md`, `docs/WINDOWS_VALIDATION.md`).
