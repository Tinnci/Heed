const f = (window as any).fixture;
const $ = (s: string) => document.querySelector(s) as HTMLElement;
const rows = () => [...document.querySelectorAll<HTMLElement>(".message-row")];
const ids = () => rows().map((row) => row.dataset.messageId);
const input = () => $("#search-input") as HTMLInputElement;
const text = (s: string) => $(s).textContent ?? "";
const assert = (value: unknown, message: string) => {
  if (!value) throw new Error(message);
};
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(check: () => unknown) {
  for (let n = 0; n < 400; n++) {
    if (check()) return;
    await sleep(5);
  }
  throw new Error("DOM condition timed out: " + check);
}
function type(value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input(), value);
  input().dispatchEvent(new Event("input", { bubbles: true }));
}
function submit(value: string) {
  type(value);
  ($("#search-form") as HTMLFormElement).requestSubmit();
}
function key(key: string, extra = {}) {
  document.activeElement?.dispatchEvent(
    new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...extra }),
  );
}
const idle = () => $("#message-list").getAttribute("aria-busy") === "false";
const pending = (method: string) => f.pending.filter((p: any) => p.method === method);
const page = (items = f.rows.slice(0, 100), next_cursor: string | null = "page-2") => ({
  items: structuredClone(items),
  next_cursor,
});

export async function run() {
  const checks: string[] = [];
  (window as any).domReport = { passed: false, checks, realRpc: false, osIme: false };
  async function test(name: string, action: () => Promise<void>) {
    await action();
    checks.push(name);
  }
  try {
    await until(() => rows().length === 100 && idle());
    await test("failed query retains truthful old identity, count and pagination; clear recovers", async () => {
      const before = ids();
      f.hold("search");
      submit("bad-request");
      assert(!idle() && text("#list-message").includes("正在搜索"), "loading must be immediate");
      assert(
        text(".mail-list-title").includes("全部邮件") && text("#message-count") === "100+ 封",
        "old title/count",
      );
      assert(($("#more-button") as HTMLButtonElement).disabled, "no pagination into another query");
      await until(() => pending("search").length === 1);
      pending("search")[0].reject(new Error("synthetic search failure"));
      await until(idle);
      assert(
        text("#list-message").includes("失败") && text("#list-message").includes("上次结果"),
        "failure ownership",
      );
      assert(
        ids().join() === before.join() && text(".mail-list-title").includes("全部邮件"),
        "old row identity",
      );
      type("");
      await until(idle);
      assert(
        text("#list-message") === "" && text("#message-count") === "100+ 封",
        "native clear recovers",
      );
      f.pending = [];
      f.release();
    });
    await test("slow A→B→A responses/errors cannot relabel or replace the latest applied result", async () => {
      f.hold("search");
      for (const query of ["A", "B", "A"]) {
        submit(query);
        await sleep(0);
      }
      const jobs = pending("search");
      assert(jobs.length === 3, "three distinct revisions");
      jobs[2].resolve([structuredClone(f.rows[2])]);
      await until(idle);
      jobs[0].resolve([f.rows[0]]);
      jobs[1].reject(new Error("stale"));
      await sleep(20);
      assert(
        ids().join() === f.rows[2].id && text(".mail-list-description").includes("“A”"),
        "only new A applies",
      );
      assert(!text("#list-message").includes("stale"), "stale error suppressed");
      f.pending = [];
      f.release();
      submit("");
      await until(() => rows().length === 100 && idle());
    });
    await test("duplicate pagination and search during append do not mix result pages", async () => {
      f.hold("list_messages");
      f.hold("search");
      $("#more-button").click();
      $("#more-button").click();
      await until(() => pending("list_messages").length === 1);
      submit("new");
      await until(() => pending("search").length === 1);
      pending("list_messages")[0].resolve(page(f.rows.slice(100), null));
      pending("search")[0].resolve([f.rows[4]]);
      await until(idle);
      assert(ids().join() === f.rows[4].id, "no stale append");
      f.pending = [];
      f.release();
      submit("");
      await until(() => rows().length === 100 && idle());
    });
    await test("IME form composition suppresses confirmation submit and Escape, subsequent Enter submits once", async () => {
      input().focus();
      type("输入");
      const before = f.count("search");
      input().dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      key("Enter", { isComposing: true });
      ($("#search-form") as HTMLFormElement).requestSubmit();
      key("Escape");
      assert(
        input().value === "输入" && f.count("search") === before,
        "composition cannot submit or clear",
      );
      input().dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
      ($("#search-form") as HTMLFormElement).requestSubmit();
      await sleep(10);
      assert(f.count("search") === before, "same-task confirmation is not a second submit");
      ($("#search-form") as HTMLFormElement).requestSubmit();
      await until(idle);
      assert(f.count("search") === before + 1, "one deliberate submit");
      submit("");
      await until(() => rows().length === 100 && idle());
    });
    await test("stable keyed row focus, deleted-row neighbor, empty-list fallback; input and modal retain focus", async () => {
      rows()[1].focus();
      const node = rows()[1];
      f.refresh();
      await until(idle);
      await sleep(15);
      assert(document.activeElement === node && rows()[1] === node, "stable identity");
      const removed = f.rows.splice(1, 1)[0];
      f.refresh();
      await until(() => !node.isConnected);
      assert(document.activeElement === rows()[1], "neighbor fallback");
      const saved = f.rows.splice(0);
      f.refresh();
      await until(() => rows().length === 0);
      assert(document.activeElement === $("#message-list"), "empty group fallback");
      f.rows.push(saved[0], removed, ...saved.slice(1));
      f.refresh();
      await until(() => rows().length === 100);
      input().focus();
      type("unsent draft");
      $("#message-list").scrollTop = 240;
      const scroll = $("#message-list").scrollTop;
      f.refresh();
      await sleep(20);
      assert(
        document.activeElement === input() &&
          input().value === "unsent draft" &&
          $("#message-list").scrollTop === scroll,
        "input/draft/scroll retained",
      );
      $("#shortcuts-button").click();
      const active = document.activeElement;
      f.refresh();
      await sleep(20);
      assert(
        document.activeElement === active && ($("#shortcuts-dialog") as HTMLDialogElement).open,
        "modal not stolen",
      );
      ($("#shortcuts-dialog") as HTMLDialogElement).close();
      await sleep(10);
      type("");
      await until(idle);
    });
    await test("slow read followed by navigation cannot steal focus or repeat opened; reading never marks Seen", async () => {
      $("#message-list").scrollTop = 0;
      rows()[1].focus();
      f.hold("get_message");
      const opened = f.events.filter((e: any) => e.kind === "opened").length,
        seen = f.count("set_seen");
      rows()[1].click();
      await until(() => pending("get_message").length === 1);
      key("j");
      const target = document.activeElement;
      pending("get_message")[0].resolve(structuredClone(f.rows[1]));
      await until(() => f.events.filter((e: any) => e.kind === "opened").length === opened + 1);
      assert(
        document.activeElement === target && f.count("set_seen") === seen,
        "focus and read semantics",
      );
      f.pending = [];
      f.release();
      f.refresh();
      await sleep(20);
      assert(
        f.events.filter((e: any) => e.kind === "opened").length === opened + 1,
        "redraw does not open",
      );
    });
    await test("pending, unknown, mismatched receipt, remote confirmation and conflict survive redraw", async () => {
      const entry = f.rows[1].id;
      $("#seen-button").click();
      await until(() => f.ops.size === 1 && idle());
      const op = [...f.ops.values()][0] as any;
      assert(
        op.entry_id === entry && ($("#seen-button") as HTMLButtonElement).disabled,
        "pending guarded",
      );
      op.status = "outcome_unknown";
      f.tick();
      await until(() => text("#operation-state").includes("正在核对"));
      f.refresh();
      await sleep(20);
      assert(($("#seen-button") as HTMLButtonElement).disabled, "unknown remains guarded");
      f.hold("get_operation");
      f.tick();
      await until(() => pending("get_operation").length > 0);
      pending("get_operation")[0].resolve({
        ...op,
        command_id: "wrong",
        status: "remote_confirmed",
      });
      await until(() => text("#banner").includes("不匹配"));
      assert(($("#seen-button") as HTMLButtonElement).disabled, "wrong command cannot confirm");
      f.release();
      f.pending = [];
      op.status = "remote_confirmed";
      f.tick();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      assert(text("#operation-state").includes("服务器"), "remote explanation");
      op.status = "conflict";
      rows()[1].click();
      await until(
        () =>
          !($("#seen-button") as HTMLButtonElement).disabled &&
          text("#operation-state").includes("不一致"),
      );
    });
    await test("lost SetSeen receipt retries original command lookup without resending", async () => {
      f.ops.clear();
      rows()[2].click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      f.lostSeen = true;
      const sends = f.count("set_seen");
      $("#seen-button").click();
      await until(
        () =>
          text("#seen-button").includes("重试确认") &&
          !($("#seen-button") as HTMLButtonElement).disabled,
      );
      const command = [...f.ops.keys()][0];
      f.refresh();
      await sleep(20);
      $("#seen-button").click();
      await until(
        () =>
          ($("#seen-button") as HTMLButtonElement).disabled &&
          f.calls.some((c: any) => c.method === "get_operation" && c.params.command_id === command),
      );
      assert(f.count("set_seen") === sends + 1, "no second send");
      f.lostSeen = false;
    });
    await test("on-demand body fetch updates cache badge without list-driven downloads; safe field/date fallbacks", async () => {
      const before = f.count("fetch_body");
      rows()[0].click();
      await until(() => text("#reader-body").includes("Fetched synthetic body"));
      assert(
        f.count("fetch_body") === before + 1 && text(".message-row").includes("已缓存"),
        "one requested body",
      );
      const original = { ...f.rows[0] };
      Object.assign(f.rows[0], { sender: "", subject: "", internal_date: 1e30 });
      f.refresh();
      await until(() => text(".message-row").includes("未知发件人"));
      assert(
        rows()[0].getAttribute("aria-label")!.includes("时间未知") &&
          text(".message-row").includes("无主题"),
        "honest missing metadata",
      );
      Object.assign(f.rows[0], original);
      f.rows[0].sender = '<img src="https://example.invalid/pixel" onerror="alert(1)">';
      f.refresh();
      await until(() => text(".message-row").includes("<img"));
      assert(
        $("#message-list").querySelectorAll("img, script").length === 0 &&
          !performance.getEntriesByType("resource").some((e) => e.name.includes("example.invalid")),
        "untrusted text stays text",
      );
      assert(rows()[0].getAttribute("aria-label")!.includes("2023"), "full year accessible");
    });
    await test("shown uses real focus and scroll, lost receipts are attempted once across redraw", async () => {
      assert(document.hasFocus(), "native focus required");
      f.failShown = true;
      $("#message-list").scrollTop = 0;
      f.refresh();
      await sleep(600);
      const bottom = f.rows[99].id;
      assert(
        !f.events.some((e: any) => e.kind === "shown" && e.entry_id === bottom),
        "offscreen never shown",
      );
      rows()[99].scrollIntoView({ block: "end" });
      await until(() => f.events.some((e: any) => e.kind === "shown" && e.entry_id === bottom));
      f.refresh();
      await sleep(600);
      const shown = f.events.filter((e: any) => e.kind === "shown").map((e: any) => e.entry_id);
      assert(new Set(shown).size === shown.length, "one attempt even after rejection");
    });
    await test("list mount, update, dispose and remount are inert and cancel composition timers", async () => {
      const { mountMailList } = await import("../../src/mail-list");
      const container = document.createElement("section");
      container.hidden = true;
      document.body.append(container);
      let invoked = 0;
      const action = () => {
        invoked++;
      };
      const actions = { search: action, more: action, open: action, shortcuts: action };
      const state = {
        messages: [f.rows[0]],
        selectedId: null,
        mailbox: "test",
        query: "",
        hasMore: false,
        available: true,
        loading: false,
        canLoadMore: false,
        status: "",
      };
      const root = mountMailList(container, actions, state);
      root.update(state);
      root.clearSearch();
      container
        .querySelector("input")!
        .dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
      root.dispose();
      const second = mountMailList(container, actions, state);
      second.update(state);
      second.dispose();
      await sleep(10);
      assert(invoked === 0 && !container.firstChild, "lifecycle is inert");
      container.remove();
    });
    await test("shell mount, update, dispose and remount are inert", async () => {
      const { mountAppShell } = await import("../../src/app-shell");
      const { describeSync } = await import("../../src/sync-status");
      const container = document.createElement("section");
      container.hidden = true;
      document.body.append(container);
      let invoked = 0;
      const action = () => {
        invoked++;
      };
      const actions = {
        theme: action,
        sync: action,
        maintenance: action,
        password: action,
        restart: action,
      };
      const state = {
        theme: {
          preference: "system" as const,
          theme: "light" as const,
          storageFailed: false,
          nativeFailed: false,
          systemUnavailable: false,
        },
        sync: describeSync(null, false, String),
        configured: false,
        canSync: false,
        syncBusy: false,
        connected: true,
        recoveryText: "",
        recoveryBusy: false,
      };
      const root = mountAppShell(container, actions, state);
      root.update(state);
      root.closeSync();
      root.dispose();
      root.update(state);
      const second = mountAppShell(container, actions, state);
      second.update(state);
      second.dispose();
      await sleep(10);
      assert(invoked === 0 && !container.firstChild, "shell lifecycle is inert");
      container.remove();
    });
    await test("shell tools own focus, theme and dialog hand-off without rebuilding mail content", async () => {
      const list = $("#message-list"),
        reader = $("#reader-body");
      const opened = f.events.filter((e: any) => e.kind === "opened").length;
      $("#tools-button").click();
      await until(() => ($("#tools-dialog") as HTMLDialogElement).open);
      assert(document.activeElement === $("#tools-close"), "tools autofocus");
      const select = $("#theme-select") as HTMLSelectElement;
      select.focus();
      f.refresh();
      await sleep(20);
      assert(
        document.activeElement === select && ($("#tools-dialog") as HTMLDialogElement).open,
        "poll does not close or steal tools focus",
      );
      for (const value of ["dark", "light"]) {
        select.value = value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
        await sleep(5);
      }
      assert(
        document.activeElement === select &&
          $("#message-list") === list &&
          $("#reader-body") === reader,
        "theme does not rebuild or steal focus",
      );
      $("#export-button").click();
      await until(() => ($("#export-dialog") as HTMLDialogElement).open);
      assert(
        !($("#tools-dialog") as HTMLDialogElement).open &&
          document.activeElement === $("#export-close"),
        "one active business dialog",
      );
      $("#export-close").click();
      await until(() => document.activeElement === $("#tools-button"));
      $("#tools-button").click();
      $("#password-button").click();
      await until(() => ($("#password-dialog") as HTMLDialogElement).open);
      assert(document.activeElement === $("#replacement-password"), "password focus");
      ($("#replacement-password") as HTMLInputElement).value = "synthetic-not-submitted";
      $("#password-cancel").click();
      await until(
        () =>
          document.activeElement === $("#tools-button") &&
          ($("#replacement-password") as HTMLInputElement).value === "",
      );
      assert(
        ($("#replacement-password") as HTMLInputElement).value === "",
        "secret cleared on close",
      );
      assert(
        f.events.filter((e: any) => e.kind === "opened").length === opened &&
          f.count("update_password") === 0,
        "no business replay",
      );
      $(".sync-details summary").click();
      const summary = $(".sync-details summary");
      summary.focus();
      f.refresh();
      await sleep(20);
      assert(
        ($(".sync-details") as HTMLDetailsElement).open && document.activeElement === summary,
        "sync details stable",
      );
      key("Escape");
      assert(
        !($(".sync-details") as HTMLDetailsElement).open && document.activeElement === summary,
        "Escape returns to sync trigger",
      );
    });
    await test("password hand-off retains in-flight cancellation and secret clearing guards", async () => {
      $("#tools-button").click();
      $("#password-button").click();
      await until(() => document.activeElement === $("#replacement-password"));
      f.hold("update_password");
      const restarts = f.count("plugin:process|restart");
      ($("#replacement-password") as HTMLInputElement).value = "fixture-only-secret";
      const form = $("#password-form") as HTMLFormElement;
      form.requestSubmit();
      form.requestSubmit();
      await until(() => pending("update_password").length === 1);
      const cancel = new Event("cancel", { cancelable: true });
      $("#password-dialog").dispatchEvent(cancel);
      $("#password-cancel").click();
      assert(
        cancel.defaultPrevented &&
          ($("#password-dialog") as HTMLDialogElement).open &&
          ($("#password-cancel") as HTMLButtonElement).disabled,
        "in-flight save cannot cancel or duplicate",
      );
      pending("update_password")[0].reject(new Error("synthetic credential-store failure"));
      await until(() => !($("#password-cancel") as HTMLButtonElement).disabled);
      assert(
        ($("#replacement-password") as HTMLInputElement).value === "" &&
          text("#password-message").includes("无法保存密码") &&
          f.count("plugin:process|restart") === restarts,
        "failed save clears secret without relaunch",
      );
      $("#password-cancel").click();
      await until(() => document.activeElement === $("#tools-button"));
      f.pending = [];
      f.release();
    });
    await test("manual sync is single-flight, failure permits an explicit retry", async () => {
      const before = f.count("sync_now");
      f.hold("sync_now");
      $("#sync-button").click();
      $("#sync-button").click();
      await until(() => pending("sync_now").length === 1);
      assert(
        ($("#sync-button") as HTMLButtonElement).disabled && f.count("sync_now") === before + 1,
        "sync coalesced",
      );
      pending("sync_now")[0].reject(new Error("synthetic sync failure"));
      await until(
        () =>
          !($("#sync-button") as HTMLButtonElement).disabled &&
          text("#banner").includes("synthetic sync failure"),
      );
      f.pending = [];
      $("#sync-button").click();
      await until(() => pending("sync_now").length === 1);
      pending("sync_now")[0].resolve(null);
      await until(() => !($("#sync-button") as HTMLButtonElement).disabled);
      assert(
        text("#sync-state") === "已请求同步",
        "request acknowledged without fabricating completion",
      );
      f.pending = [];
      f.release();
    });
    await test("core loss keeps reader, disables list/search/pagination, explicit restart never replays actions", async () => {
      submit("");
      await until(idle);
      const body = text("#reader-body"),
        sends = f.count("set_seen");
      f.hold("get_sync_status");
      f.tick();
      await until(() => pending("get_sync_status").length === 1);
      f.hold("sync_now");
      $("#sync-button").click();
      await until(() => pending("sync_now").length === 1);
      f.available = false;
      f.hold("search");
      submit("disconnect");
      await until(() => pending("search").length === 1);
      pending("search")[0].reject(new Error("core unavailable"));
      await until(() => !$("#core-recovery").hidden);
      assert(
        text("#reader-body") === body && rows().every((row) => (row as HTMLButtonElement).disabled),
        "cached body retained / rows disabled",
      );
      assert(
        input().disabled &&
          ($("#more-button") as HTMLButtonElement).disabled &&
          !$("#core-restart").hidden,
        "recovery reachable",
      );
      pending("get_sync_status")[0].resolve({ phase: "idle", last_success_at: 777 });
      pending("sync_now")[0].resolve(null);
      await sleep(20);
      assert(
        text("#sync-state") === "核心连接中断" && ($("#sync-button") as HTMLButtonElement).disabled,
        "late success cannot revive the disconnected shell",
      );
      $("#tools-button").click();
      assert(($("#tools-dialog") as HTMLDialogElement).open, "tools remain reachable offline");
      $("#tools-close").click();
      f.hold("plugin:process|restart");
      $("#core-restart").click();
      $("#core-restart").click();
      await until(() => pending("plugin:process|restart").length === 1);
      pending("plugin:process|restart")[0].reject(new Error("synthetic restart failure"));
      await until(() => !($("#core-restart") as HTMLButtonElement).disabled);
      assert(text("#core-recovery-message").includes("自动重开失败"), "restart failure visible");
      $("#core-restart").click();
      await until(() => pending("plugin:process|restart").length === 2);
      pending("plugin:process|restart")[1].resolve(null);
      await sleep(20);
      assert(
        f.count("plugin:process|restart") === 2 && f.count("set_seen") === sends,
        "only deliberate restart retry, no business replay",
      );
    });
    await test("page disposal releases the root and observation without recording again", async () => {
      const before = f.events.length,
        calls = f.calls.length;
      assert(f.intervalCount() === 1, "one polling handle before disposal");
      window.dispatchEvent(new PageTransitionEvent("pagehide"));
      window.dispatchEvent(new Event("focus"));
      f.tick();
      await sleep(600);
      assert(
        f.intervalCount() === 0 && f.calls.length === calls && !$("#app-shell-root").firstChild,
        "polling handle and shell released",
      );
      assert(
        !$("#mail-list-root").firstChild && f.events.length === before,
        "disposed subtree cannot record or remount",
      );
    });
    (window as any).domReport.passed = true;
  } catch (error) {
    (window as any).domReport.error = String(error);
    (window as any).domReport.state = {
      status: text("#operation-state"),
      list: text("#list-message"),
      recent: f.calls.slice(-12),
    };
  }
  return (window as any).domReport;
}
