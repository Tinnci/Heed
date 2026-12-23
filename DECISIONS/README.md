# Decision records

`resolved/` contains historical design and engineering decisions. Each path is a compact reference to the complete archived decision and its limits; implementation has advanced since many of those records were captured. Current ownership and work are in [architecture](../MAIL_CORE_DESIGN.md) and [plan](../PLAN.md).

Prior builder/arbiter roles, mandatory fresh sessions, review-round caps and issue-closing instructions were session workflows. They are archived, not standing requirements for future work. Technical invariants and platform limits remain in the relevant feature documents.

Complete original records and integrity manifests: [archives](../docs/archive/README.md).

| Historical topic | Current technical reference |
| --- | --- |
| FETCH completeness, sync/history recovery, scale | [IMAP harnesses](../docs/IMAP_INTEROP.md), [history](../docs/HISTORY_SYNC_RECOVERY.md), [scale](../docs/MAILBOX_SCALE.md) |
| IMAP identity, WebView2 policy | [IMAP ID ADR](../docs/adr/0002-imap-client-id.md), [WebView2 ADR](../docs/adr/0001-windows-webview2.md) |
| Profiles, credentials, Windows validation | [Profiles](../docs/PROFILE_DIRECTORY.md), [credentials](../docs/ACCOUNT_RECOVERY.md), [Windows](../docs/WINDOWS_VALIDATION.md) |
| Themes, components, list/reader/Shell, lifecycle, layout and focus | [Design](../DESIGN.md), [workspace ownership](../docs/UI_WORKSPACE_STATE.md), [preview](../docs/UI_LAYOUT_COMPARISON.md) |
| Sync error explanations | [Client consistency](../docs/CLIENT_CONSISTENCY.md) |
