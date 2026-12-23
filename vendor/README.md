# Pinned IMAP compatibility patches

These are the same crate releases previously pinned by Heed's lockfile, not a
protocol-stack migration. Root `[patch.crates-io]` uses these local sources.
All upstream files are retained except Cargo's local registry metadata. This
does not select a license for Heed; upstream dependency notices remain intact.

| Crate | Original crates.io archive SHA-256 | Local change |
| --- | --- | --- |
| imap 3.0.0-alpha.15 | `25b81eb9a89c9a40e9d6c670d9b3c4cda734573592bd49b7cd906152c95d9af2` | Stop on parsed untagged BYE; optional accumulated response budget also bounds unterminated literals/lines. |
| imap-proto 0.16.7 | `25f6af35c6a517aea5c72314abe90134980d2ae6a763809b50c208b3e429d71f` | Use nom streaming combinators for ID syntax that can be incomplete at a literal boundary. |

Both archives were checked against the original lockfile checksums; every
copied original file was checked against its archive member. Per-file upstream
hashes are in each `UPSTREAM_SHA256.json`; the only modified original files are
`imap/src/client.rs`, `imap/src/error.rs` and `imap-proto/src/parser/rfc2971.rs`. Adjacent `heed-*.patch`
files show the complete changes, including dated modification notices.

imap includes its original MIT/Apache license files. The imap-proto archive
omits the license files linked by its README; they are preserved here from the
exact upstream Git revision in the crate's `.cargo_vcs_info.json`, with URLs and
hashes in `imap-proto/LICENSE_SOURCES.json`.

No new parser buffer or socket path is introduced. Existing tag checks,
literal lengths, read/flush handling and socket timeouts remain in use. BYE now
also terminates the shared parser outside ID; original LOGIN classification and
frozen SMTP tests passed. Normal LOGOUT already treats the library's Bye error
as success. Do not reuse a logged-out session.

The 2026-10-10 `heed-response-budget.patch` is applied after `heed-bye.patch`.
It limits bytes appended to the existing command response buffer and exposes a
typed receive-limit cause. The core uses 64 KiB for size preflight, then 25 MiB
plus response overhead for bounded `BODY.PEEK[]<0.count>`. A limit error discards
the connection; it never resumes from a truncated protocol frame. Real socket
regressions, including a lying literal peer, are in `core/tests/imap_budget.rs`.

Regression contracts are in `core/src/imap_identity_contract.rs` and
`scripts/test-imap-identity.py`; the latter accepts an actual packaged core.
See [ADR 0002](../docs/adr/0002-imap-client-id.md) and the
[decision](../DECISIONS/resolved/imap-client-id.md).

To retire these overrides, first verify an upstream version passes all contracts
and package checks, then remove the overrides/vendor copies and update the
lockfile. Removing them against the current unpatched versions reintroduces
the observed failures; do not silently discard the fixes during an upgrade.
