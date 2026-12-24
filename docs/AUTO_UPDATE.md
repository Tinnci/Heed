# Silent Auto-Update Design

Heed's desktop updater is designed to stay **silent, fail-closed, and non-disruptive**: it never steals focus during mail reading/composing, never executes unsigned binaries, and never restarts while sync, local writes, or outbound mail submissions are active.

## Architecture

1. **Manifest Contract (`latest.json`)**
   - Default endpoint: `https://github.com/Tinnci/Heed/releases/latest/download/latest.json`
   - Override via `HEED_UPDATE_URL` (strictly `https://`, no embedded userinfo).
   - Closed-set JSON schema (`#[serde(deny_unknown_fields)]`):
     ```json
     {
       "version": "0.2.0",
       "channel": "stable",
       "pub_date": "2026-12-23T00:00:00Z",
       "notes": "Summary of changes",
       "platforms": {
         "windows-x86_64": {
           "url": "https://github.com/Tinnci/Heed/releases/download/v0.2.0/Heed_0.2.0_x64-setup.exe",
           "sha256": "<64-char-hex>",
           "signature": "<base64-ed25519-signature>"
         },
         "linux-x86_64": {
           "url": "https://github.com/Tinnci/Heed/releases/download/v0.2.0/Heed_0.2.0_amd64.AppImage",
           "sha256": "<64-char-hex>",
           "signature": "<base64-ed25519-signature>"
         }
       }
     }
     ```

2. **Channel & SemVer Policy (`desktop/src-tauri/src/updater.rs`)**
   - `stable` accepts only `stable` releases.
   - `rc` accepts `rc` and `stable` releases.
   - `dev` never silently auto-installs.
   - Prerelease ordering follows SemVer (`0.2.0-rc.1 < 0.2.0-rc.2 < 0.2.0-rc.10 < 0.2.0`).

3. **Safety Gates (Fail-Closed)**
   - Automatically disabled when `HEED_DISABLE_AUTO_UPDATE=1` or `HEED_READ_ONLY=1`.
   - Automatically disabled when `HEED_UPDATE_PUBKEY` is not configured.
   - Rejects non-HTTPS URLs, malformed/missing 64-hex SHA-256 digests, and missing signatures.
   - `is_safe_to_apply(busy_sync, busy_write, pending_submission)` blocks restart whenever mailbox sync, local DB writes, or SMTP submission intents are active; staged updates apply silently on next clean exit.

4. **UI Integration**
   - Exposed read-only via Tauri command `get_update_status`.
   - Formatted in `desktop/src/update-state.ts` without intrusive popups.

## Current Release Workflow

`.github/workflows/release.yml` currently builds `cargo build --release --locked -p heed-core` on `ubuntu-latest`, `windows-latest`, and `macos-latest`, packages the binary with `README.md` and SHA-256 checksums, and creates a **draft** GitHub Release on `v*` tags. It does **not** emit signed desktop installers or `latest.json` updater signatures yet.

## Enabling Live Signed Updates

1. Generate a signing keypair (`tauri signer generate -w ~/.tauri/heed.key`).
2. Store the private key in GitHub Secrets (`TAURI_SIGNING_PRIVATE_KEY` + password) and configure the public key via `HEED_UPDATE_PUBKEY` (or Tauri updater plugin `pubkey`).
3. Add `tauri-plugin-updater` and extend the `v*` tag release workflow to publish signed platform installers + `latest.json`.
