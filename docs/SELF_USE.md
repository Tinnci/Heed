# Real-account trial runbook

Use the intended account and platform within the user's authorization. Passwords/application passwords belong in the app's system credential flow, never Git, event notes or command arguments. IMAP password authentication is implemented; OAuth-only accounts are not supported. Production endpoints require verified TLS or STARTTLS.

## Prepare

Check the profile shown in data maintenance and back up an existing database. [Profile selection](PROFILE_DIRECTORY.md) covers `HEED_PROFILE_DIR`; it does not isolate system credentials. The credential key uses the local account identity, so duplicate names across profiles share a credential entry. Clear unintended config/password/test environment overrides before starting. Database backups exclude configuration, WebView state and system credentials.

Use the appropriate [Linux](PACKAGE_VALIDATION.md) or [Windows](WINDOWS_VALIDATION.md) build/run instructions. Historical synthetic or real-account runs apply only to their recorded builds. Do not run mailbox-creating/deleting regression scripts against a personal profile.

## Observe

1. Record build hash, platform, nonsensitive provider name and actual session dates outside Git.
2. Verify initial and subsequent synchronization, compare a few messages with another client, and inspect pure-text bodies. Only fetched bodies are guaranteed to be cached.
3. Search cached content and check missing-cache/partial-coverage explanations. No match is not evidence of remote absence.
4. When intentionally changing Seen, distinguish local acceptance, pending, unknown and remotely confirmed. Check the receipt and another client; do not blindly replay uncertain writes.
5. Close/reopen and observe offline reading and recovery when applicable. Record untested sleep/wake or other failures as untested.
6. Export events through data maintenance. Full exports overlap; use the latest complete export for cumulative counts rather than concatenating duplicates.

```sh
python3 scripts/summarize-events.py /absolute/path/events.jsonl --utc-offset +08:00
```

The summarizer reports counts/dates/hash without message IDs. Its result cannot prove provider identity, export completeness, human reading or correct remote synchronization. `shown` requires at least half a row visible in a foreground window for 500ms, once per row/page session; `opened` follows successful reading load. [Event semantics](EVENT_LOG.md) describes retention and export.

Keep actual successes, failures, recovery steps and remaining limits in a private trial record. Controlled real-account evidence from September 2026 and the previous milestone workflow are preserved as `docs/SELF_USE.md` in the [archive](archive/README.md); those records impose no standing feature freeze or automatic milestone-file instruction. Maintainer daily-use and platform acceptance require their own evidence.
