# Desktop design reference

Current implementation baseline: `1b16e5f` (2026-10-11). The shipped reading workspace has React Shell/list/reader roots; setup and business dialogs still use native DOM. This document describes existing behavior and design constraints. Layout experiments are candidates, not an approved replacement.

## Structure and appearance

- Wide windows show list and reader side by side; narrow windows retain both subtrees in a vertical reading layout. Long subjects and body text wrap. Exact dimensions and tokens are owned by the CSS source.
- `desktop/src/design-tokens.css` owns semantic colors and font roles; component/style variables map to it. The local font fallback chain avoids remote font fetching.
- Appearance supports system/light/dark. Page theme is independent of native window appearance; native synchronization requires platform-specific verification. Theme changes preserve selection, queries and reading state.
- Global sync, appearance, recovery and maintenance actions are distinct from message-level Seen controls. Sync details separate previous success, current failure and planned retry.
- Body and extracted attachments display plain text. Attachment pages and character continuations retain source/version identity. Reading does not mark Seen or execute message content.

## Interaction contracts

Local acceptance, remote confirmation and unknown outcomes have distinct explanations. Unknown receipts are checked before retry; cached reading remains useful offline. Backup/export/cleanup report completion only after the operation succeeds.

Keyboard focus and reading selection are separate. `j/k` move loaded-row focus; Enter explicitly opens. Opening transfers focus only if it still belongs to the initiating row; Escape returns to the list. Global character shortcuts respect input, composition, modifier and modal contexts. A refresh preserves focus by identity or chooses a nearby surviving row without stealing focus from an input/dialog.

Dialogs have associated titles, labelled controls and status/error semantics. Maintenance uses task sections and a fixed heading/close area. Destructive actions require an explicit user choice. Page/window lifetime guards prevent late reads, credential saves and maintenance callbacks from updating a different or disposed view; delivered core operations are not rolled back by closing a view.

## Verification and open design work

The historical narrow-viewport WebKit matrix passed 135/139 cases, with four focus/scroll failures. Current native keyboard, IME, accessibility, DPI and packaged-platform acceptance remain incomplete. CSS contrast calculations and DOM tests do not establish complete accessibility.

[Workspace ownership](docs/UI_WORKSPACE_STATE.md), [layout comparison](docs/UI_LAYOUT_COMPARISON.md), and [product context](docs/UI_BLIND_DESIGN_BRIEF.md) describe the current engineering boundaries and optional exploration. Remaining dialog/root migration and visual choices are open work, not a mandate to reproduce a particular upstream style or session workflow. Historical numeric tables, screenshots and change-by-change notes are preserved as `DESIGN.md` in the [archive](docs/archive/README.md).
