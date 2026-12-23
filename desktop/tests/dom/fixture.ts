// Test-only page: real production main/React/controllers, synthetic native RPC.
// Not a build entry. No account, credentials or native application access.
export {};
// Only the application's 5-second polling interval is manually advanced.
// Vite/dev-runtime timers keep their native scheduling and handles.
const nativeSetInterval = window.setInterval.bind(window);
const nativeClearInterval = window.clearInterval.bind(window);
const callbacks = new Map<number, () => void>();
let nextInterval = 100000;
window.setInterval = ((callback: () => void, delay?: number) => {
  if (delay !== 5000) return nativeSetInterval(callback, delay);
  const id = ++nextInterval;
  callbacks.set(id, callback);
  return id;
}) as typeof setInterval;
window.clearInterval = (id?: number) => {
  if (id === undefined || !callbacks.delete(id)) nativeClearInterval(id);
};
const rows = Array.from({ length: 125 }, (_, index) => ({
  id: `mail-${125 - index}`,
  internal_date: 1700000000 + 125 - index,
  sender: `sender${index}@example.test`,
  subject: `Synthetic mail ${125 - index}`,
  flags: [],
  body_cached: index !== 0,
  body: index === 0 ? null : `Cached body ${125 - index}`,
}));
const f = {
  rows,
  calls: [] as { method: string; params: any }[],
  pending: [] as any[],
  held: new Set<string>(),
  ops: new Map<string, any>(),
  available: true,
  stamp: 1,
  failShown: false,
  lostSeen: false,
  events: [] as any[],
  hold(method: string) {
    this.held.add(method);
  },
  release() {
    this.held.clear();
  },
  tick() {
    for (const callback of callbacks.values()) {
      callback();
    }
  },
  intervalCount: () => callbacks.size,
  refresh() {
    this.stamp++;
    this.tick();
  },
  count(method: string) {
    return this.calls.filter((call) => call.method === method).length;
  },
  async invoke(command: string, args: any = {}) {
    const method = command === "core_rpc" ? args.method : command,
      params = args.params ?? args;
    this.calls.push({ method, params: structuredClone(params) });
    if (this.held.has(method) || this.held.has(`${method}:${params.kind}`))
      return new Promise((resolve, reject) =>
        this.pending.push({ method, params, resolve, reject }),
      );
    if (method === "profile_info") {
      const mode = new URLSearchParams(location.search).get("lifecycle");
      if (
        mode === "setup-escape" ||
        new URLSearchParams(location.search).get("business")?.startsWith("setup")
      )
        return { account_id: null, mailbox: null, online: false };
      if (
        new URLSearchParams(location.search).get("reader") === "offline" ||
        new URLSearchParams(location.search).has("narrow")
      )
        return { account_id: "dom-fixture", mailbox: "INBOX", online: false };
      return mode === "blocked-config"
        ? { account_id: null, mailbox: null, online: false, setup_blocked: true }
        : { account_id: "dom-fixture", mailbox: "INBOX", online: true };
    }
    if (method === "core_available") return this.available;
    if (new URLSearchParams(location.search).has("business")) {
      if (method === "hello")
        return {
          protocol_version: 1,
          schema_version: 7,
          capabilities: [
            "list_messages",
            "get_message",
            "get_entry_operation",
            "search",
            "backup_database",
            "export_interactions",
            "prune_shown_events",
          ],
        };
      if (method === "configure_account" || method === "update_password") return null;
      if (method === "export_events") return { path: "/synthetic/export.jsonl", count: 1 };
      if (method === "backup_database") return { backup: "/synthetic/backup.db" };
      if (method === "prune_shown_events")
        return {
          kind: "shown",
          keep_days: params.keep_days,
          before_ms: 1234,
          dry_run: params.dry_run,
          eligible: 3,
          deleted: params.dry_run ? 0 : 3,
        };
    }
    if (method === "hello")
      return {
        protocol_version: 1,
        schema_version: 7,
        capabilities: ["list_messages", "get_message", "get_entry_operation", "search"],
      };
    if (method === "get_sync_status")
      return {
        phase: "idle",
        last_success_at: this.stamp,
        next_attempt_at: null,
        last_error_at: null,
        last_error: null,
      };
    if (method === "list_messages")
      return {
        items: structuredClone(this.rows.slice(params.cursor ? 100 : 0, params.cursor ? 125 : 100)),
        next_cursor: params.cursor || this.rows.length <= 100 ? null : "page-2",
      };
    if (method === "search") return [];
    if (method === "get_message")
      return structuredClone(this.rows.find((row) => row.id === params.id) ?? null);
    if (method === "fetch_body") {
      const row = this.rows.find((row) => row.id === params.id)!;
      row.body = "Fetched synthetic body";
      row.body_cached = true;
      return null;
    }
    if (method === "get_entry_operation")
      return structuredClone(
        [...this.ops.values()].find((op) => op.entry_id === params.id) ?? null,
      );
    if (method === "get_operation") return structuredClone(this.ops.get(params.command_id) ?? null);
    if (method === "set_seen") {
      const op = { ...params, desired_seen: params.seen, status: "pending" };
      this.ops.set(op.command_id, op);
      if (this.lostSeen) throw new Error("synthetic lost receipt");
      return structuredClone(op);
    }
    if (method === "record_interaction") {
      this.events.push(structuredClone(params));
      if (this.failShown && params.kind === "shown")
        throw new Error("synthetic lost shown receipt");
      return null;
    }
    if (method === "sync_now" || method === "plugin:process|restart") return null;
    throw new Error(`unexpected fixture command ${method}`);
  },
};
const bootstrap = new URLSearchParams(location.search).get("bootstrap");
if (bootstrap) f.hold(bootstrap.startsWith("profile-") ? "profile_info" : "hello");
(window as any).fixture = f;
(window as any).__TAURI_INTERNALS__ = { invoke: f.invoke.bind(f) };
await import("../../src/main");
(window as any).runDomChecks = (
  await import(
    bootstrap
      ? "./bootstrap-checks"
      : new URLSearchParams(location.search).has("business")
        ? "./business-checks"
        : new URLSearchParams(location.search).has("workspace")
          ? "./workspace-checks"
          : new URLSearchParams(location.search).has("narrow")
            ? "./narrow-checks"
            : new URLSearchParams(location.search).has("visual")
              ? "./visual-checks"
              : new URLSearchParams(location.search).has("reader")
                ? "./reader-checks"
                : new URLSearchParams(location.search).has("lifecycle")
                  ? "./shell-lifecycle"
                  : "./checks"
  )
).run;
