# Shared-Core Owner & High-Impact Approval Contract

Updated 2026-12-22. Design contract for activating multi-client access (Desktop GUI, CLI, future MCP server) against a single profile while isolating high-impact remote mutations from untrusted email content and automated agents.

## 1. Shared-Core Owner Lifecycle

Current implementation (`core/src/local_owner.rs`) provides an opt-in Unix domain socket owner (`0700` per-UID runtime directory, hashed canonical profile path, up to 16 concurrent clients, 90s deadline). Exclusive stdio remains the default.

### Activation & Configuration Rules

1. **Single authority per profile**: The owner holds the SQLite profile `.lock` file. Stdio clients either attach via `--shared-core` or fail fast with `CORE_BUSY`.
2. **Configuration handshake**: Clients send `{"transport":"heed-local-owner","version":1,"configuration":<sha256|null>}`. Mismatched IMAP/SMTP configuration returns `OWNER_CONFIGURATION_MISMATCH`; clients must close before the owner reloads configuration.
3. **Graceful reload path (next increment)**:
   - Reject new high-impact mutations while draining in-flight remote operations.
   - Wait for active `RemoteTask` handles to stop cleanly (never force-kill mid-`DATA` or mid-`COPY`).
   - Release socket, re-read config, and re-accept connections under a new epoch.
4. **Windows IPC parity (planned)**:
   - Named pipe `\\.\pipe\heed-owner-<sid>-<profile-hash>` with a DACL restricted to the current user SID.
   - Identical framing (`protocol::read_frame` / `write_response`), handshake, and error codes as Unix.
5. **Default activation gate**: Enable shared-owner by default only after configuration reload, Windows named-pipe parity, and desktop-relaunch handoff pass integration tests.

## 2. Capability & Approval Tiers

All RPC methods in `core/src/contract.rs` and `desktop/src-tauri/src/protocol_contract.rs` fall into three trust tiers. Untrusted email content (`source_trust: "untrusted"`) can never supply an approval token or invoke Tier 2/3 methods directly.

| Tier | Scope | Examples | Requirement |
| --- | --- | --- | --- |
| **Tier 0 — Read / Local Query** | Cached reads, search, metadata, status | `list_messages`, `get_message`, `search_content`, `get_conversation`, `get_message_insights`, `get_runtime_status` | Allowed by default for GUI, CLI, and read-only agents |
| **Tier 1 — Reversible Local Intent** | Durable local intents, derived work, local drafts | `set_seen`, `prepare_submission`, `get_submission`, `set_background_indexing`, `cancel_index_jobs`, `analyze_message` | Explicit `command_id` / `request_id`; replayed IDs return original receipt, changed payloads conflict |
| **Tier 2 — High-Impact Remote Write** | Irreversible or externally visible mutations | SMTP submission (`flush-smtp`), `Sent` copy `APPEND`, `MoveToMailbox` / archive, delete / expunge, credential change | Requires explicit **human approval token** bound to frozen payload hash, account ID, and expiry |

## 3. Approval Token Contract (Tier 2)

```json
{
  "approval_id": "uuid-v4",
  "action": "smtp_submit | move_to_mailbox | sent_append | expunge",
  "account_id": "acct-id",
  "target_digest": "sha256-of-frozen-payload",
  "issued_by": "desktop_ui | interactive_cli",
  "expires_at": 1766380000
}
```

### Invariants

1. **Frozen binding**: `target_digest` hashes the exact serialized intent (MIME SHA-256 for `smtp_submit` / `sent_append`; `(mailbox, uidvalidity, uid, dest_mailbox)` for `move_to_mailbox`). Any payload change invalidates the approval.
2. **Single-use consumption**: Approval tokens are consumed inside the same SQLite transaction that records the `in_flight` / `outcome_unknown` boundary.
3. **No auto-retry on uncertainty**: If a Tier 2 operation ends in `outcome_unknown` (`smtp_service.rs`, `sent_service.rs`, `move_service.rs`), the token is already spent; reconciliation is read-only and never re-authorizes a duplicate write.
4. **Channel separation**: AI / MCP clients may request a draft (`prepare_submission`, Tier 1) or propose a move plan, but cannot mint `issued_by: "desktop_ui"` or `"interactive_cli"` approvals.

## 4. Ordered Implementation Checklist

1. Add `approval_tokens` schema table and single-use consumption inside a dedicated store module.
2. Expose `flush_submissions`, `reconcile_sent_copy`, and `move_to_mailbox` RPCs gated by Tier 2 approval tokens.
3. Wire explicit confirmation UI in Desktop (`ReplyDraftPanel` and Archive action) to mint short-lived tokens on user click.
4. Add config-drain reload lifecycle to `core/src/local_owner.rs` (Unix) and implement Windows named-pipe transport behind the same trait.
