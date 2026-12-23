# Desktop workspace ownership

Implementation baseline: `1b16e5f`. React Shell/list/reader roots remain separate; setup and business dialogs retain native DOM. Current attachment handling extends the reader without replacing these owners.

| State or effect | Owner |
| --- | --- |
| Durable mail, operations, events and derived content | Rust core; clients use RPC |
| Query draft and composition | MailList local state |
| Applied query, bounded result summaries, cursor, selection and reader projection | `mail-workspace.ts` |
| Request generations, list/read loading, Seen submission/polling and sync scheduling | Mail controller and its loader/submitter ports |
| Attachment manifest, selected document/page and source-bound continuations | Content controller |
| Page connection/lifetime and resource teardown | `page-lifecycle.ts` |
| Setup, password and maintenance sequences | Their business flows and window generations |
| Focus, scrolling and committed DOM | Components and DOM adapter |

The workspace retains summaries for current results and selection, plus at most one pending open. Body text is separate from list summaries. Published arrays/flags are immutable; an RPC result cannot later mutate a published view. Selection is a single identity from which list and reader state derive.

Each asynchronous detail/list read captures an observation before dispatch. Accepted summary revisions prevent late responses in either direction from rolling flags/metadata backward. Body revisions are independent: a list refresh cannot erase a valid body, and an older body/null cannot overwrite a later accepted body. Empty text is valid; missing cache is a separate state. These guards order local observations, not absolute server time.

A result list omitting the selected ID does not prove deletion. An effective missing-detail response clears the reading target and disables Seen. Page/selection/request guards still apply before observation merging. Rejected stale results do not start extra fetches, Seen writes or opened events. The content controller additionally checks attachment/document/source versions and rejects responses belonging to another selection or source.

Page teardown invalidates work before releasing listeners, subscriptions, polls, observers, roots and secrets. Disconnect stops core-dependent work while explicit recovery, theme and password tools remain available. Window generations prevent late save/relaunch/maintenance continuation after the relevant flow closes. Already delivered operations retain their core receipts; teardown does not retract them.

Model transitions publish coherent projections, but separate network requests and separate React roots are not atomic transactions. Focus is restored after DOM commit only when the initiating context remains valid. Independent indexing controls use the host control channel rather than the normal RPC mutex.

[Current verification](CORE_REFACTOR_PROGRESS.md) records local tests and remaining native limits. Earlier D1–D4 reports, failure examples and packaged runs are preserved as `docs/UI_WORKSPACE_STATE.md` in the [archive](archive/README.md). They do not certify later builds. Single-root/dialog migration, native focus/IME/accessibility and wider attachment-search UI remain open.
