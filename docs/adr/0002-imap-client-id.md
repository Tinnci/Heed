# 0002: Advertise minimal IMAP client identity when supported

Status: implemented. [Historical decision](../../DECISIONS/resolved/imap-client-id.md) preserves the original rationale; the validation notes below apply to their recorded September 2026 builds.

The first authorized 163 account trial authenticated over verified TLS but its
INBOX EXAMINE returned Unsafe Login. A read-only probe on the same server observed
CAPABILITY ID and successful EXAMINE after `ID ("name" "Heed" "version" "0.1.0")`.
No mailbox mutation was needed to reproduce or resolve that gate.

After LOGIN, reading/Seen connections query CAPABILITY and send RFC 2971 ID only
when the server advertises the exact ID atom, case-insensitively. The existing
probe uses the same helper and reuses its capability result. We send only the truthful product name and
Cargo package version, never account, host/device, OS, IP or contact fields. ID
responses are consumed and discarded, not persisted or logged.

ID is optional metadata. Complete matching tagged NO/BAD responses to capability/ID
negotiation allow the original mailbox operation to proceed only if no BYE or
transport/parser failure occurred first. CAPABILITY refusal returns unknown
capabilities (`[]` in probe), skips ID and still permits LIST/EXAMINE; an empty
list does not prove lack of server support. Transport/protocol
failure stops that connection with a fixed redacted error; it is not classified
as a LOGIN rejection. A server still requiring ID will report its mailbox refusal
through existing sync failure handling. No provider-domain or error-string switch
is added. Cost: one authenticated CAPABILITY per connection, plus at most one ID
when supported. Incremental fallback can open another connection; this is not
a per-sync-round bound.

No schema/RPC/SMTP/Sent-copy expansion. Rollback removes the helper calls; the
original 163 access failure would return. See the decision above and
`docs/evidence/real-trial-163/2026-09-29/` for the actual trial.

Validation on 2026-09-29: the new Linux deb resumed the same real profile using
the persisted native credential, imported seven messages and repeated sync with
zero changes. Rust 44 / frontend 71 tests, GreenMail and Dovecot incremental and
body/Seen checks, 88 sync-error cases + two workers, 13 FETCH completeness and 14
boundary cases, and packaged backup recovery passed. Exact hashes, commands,
the original failure and limits are in the [trial report](../evidence/real-trial-163/2026-09-29/README.md).
This closes setup/sync interoperability only, not the full real-use milestone.

The subsequent review found that the locked imap reader ignored untagged BYE
before tagged OK/NO/BAD, and probe bypassed the helper on CAPABILITY failures.
These are corrected without changing crate versions: a [local dependency patch](../../vendor/README.md)
stops on the parsed BYE immediately, retaining tag checks, literal parsing and
socket timeouts. The ID grammar uses streaming combinators so a literal ending
in CRLF remains incomplete until its closing syntax arrives. A literal's
`* BYE` text is data. No new response buffer or transport implementation is added.
All five callers use one negotiation helper; server diagnostic text is discarded
at its error boundary. SMTP/score features, schema and RPC remain unchanged.

Historical correction package `2b458acc9f9f3b87667b0c57154b7cbf9a949311a5be4da405fa312de2678c73`
passed 127 five-entrypoint cases, failed-worker cache/Seen recovery and package
backup validation. Rust 59 tests, existing sync/FETCH regressions and dual-server
normal/TLS recovery passed. [Correction evidence](../evidence/imap-client-id-fix/2026-09-29/README.md)
separates this synthetic validation from the historical real-account package.
The original six failures and an additional literal-boundary failure are retained.
