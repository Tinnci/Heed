// Real main/controller/roots; held synthetic RPC responses exercise projections.
export async function run() {
  const f = (window as any).fixture;
  const mode = new URLSearchParams(location.search).get("workspace")!;
  const $ = (s: string) => document.querySelector(s) as HTMLElement;
  const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  const assert = (ok: unknown, why: string) => {
    if (!ok) throw new Error(why);
  };
  async function until(check: () => unknown) {
    for (let n = 0; n < 400; n++) {
      if (check()) return;
      await sleep(5);
    }
    throw new Error("timeout: " + check);
  }
  const pending = (method: string) => f.pending.find((p: any) => p.method === method);
  const report: any = { mode, passed: false, realRpc: false };
  try {
    await until(() => f.intervalCount() === 1);
    const row = () => $('[data-message-id="mail-124"]');
    if (mode === "projection") {
      row().click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      const body = $("#reader-body"),
        reader = $("#reader");
      const oldItems = structuredClone(f.rows.slice(0, 100));
      f.hold("list_messages");
      f.refresh();
      await until(() => pending("list_messages"));
      Object.assign(f.rows[1], {
        flags: ["\\Seen"],
        body_cached: true,
        body: "new detail body",
        subject: "new detail subject",
      });
      row().click();
      await until(
        () =>
          body.textContent === "new detail body" &&
          !($("#seen-button") as HTMLButtonElement).disabled,
      );
      pending("list_messages").resolve({ items: oldItems, next_cursor: "page-2" });
      await until(() => $("#message-list").getAttribute("aria-busy") === "false");
      assert(
        !row().classList.contains("unread") && row().textContent?.includes("new detail subject"),
        "late list cannot roll back newer detail flags/header",
      );
      assert(
        row().getAttribute("aria-current") === "true" &&
          $("#reader-subject").textContent === "new detail subject" &&
          $("#seen-button").textContent === "标为未读",
        "row, reader and Seen target agree",
      );
      f.release();
      f.pending = [];
      const opened = f.events.filter((e: any) => e.kind === "opened").length,
        fetches = f.count("fetch_body"),
        seen = f.count("set_seen");
      const input = $("#search-input") as HTMLInputElement;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
        input,
        "unsubmitted draft",
      );
      input.dispatchEvent(new Event("input", { bubbles: true }));
      $("#reader-details-trigger").click();
      Object.assign(f.rows[1], { flags: [], subject: "fresh summary" });
      f.refresh();
      await until(() => $("#reader-subject").textContent === "fresh summary");
      assert(
        body === $("#reader-body") &&
          reader === $("#reader") &&
          body.textContent === "new detail body",
        "summary refresh preserves body and nodes",
      );
      assert(
        row().classList.contains("unread") && $("#seen-button").textContent === "标为已读",
        "fresh summary updates both views",
      );
      assert(
        input.value === "unsubmitted draft" && ($(".reader-details") as HTMLDetailsElement).open,
        "local draft/details survive projection",
      );
      assert(
        f.events.filter((e: any) => e.kind === "opened").length === opened &&
          f.count("fetch_body") === fetches &&
          f.count("set_seen") === seen,
        "projection refresh has no read/download/Seen side effects",
      );
    } else if (mode.startsWith("stale-") || mode === "fresh-refetch") {
      const refetch = mode.endsWith("refetch"),
        seenFlow = mode === "stale-submit" || mode === "stale-poll";
      const targetId = refetch ? "mail-125" : "mail-124";
      const targetRow = () => $(`[data-message-id="${targetId}"]`);
      const item = f.rows.find((item: any) => item.id === targetId);
      const old = { ...structuredClone(item), body: "valid delayed body" };
      if (seenFlow) {
        targetRow().click();
        await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
        f.hold("get_operation");
        if (mode === "stale-submit") f.hold("get_message");
        $("#seen-button").click();
        if (mode === "stale-poll") {
          await until(() => pending("get_operation"));
          f.hold("get_message");
          pending("get_operation").resolve({
            ...f.ops.values().next().value,
            status: "remote_confirmed",
          });
        }
      } else if (refetch) {
        f.hold("fetch_body");
        targetRow().click();
        await until(() => pending("fetch_body"));
        if (mode !== "fresh-refetch") {
          f.hold("get_message");
          pending("fetch_body").resolve(null);
        }
      } else {
        f.hold("get_message");
        targetRow().click();
      }
      if (mode !== "fresh-refetch") await until(() => pending("get_message"));
      Object.assign(item, {
        flags: ["\\Seen"],
        body_cached: true,
        subject: "fresh list subject",
        sender: "fresh@example.test",
        internal_date: 1800000000,
      });
      f.refresh();
      await until(
        () =>
          targetRow().textContent?.includes("fresh list subject") &&
          $("#message-list").getAttribute("aria-busy") === "false",
      );
      if (mode === "stale-search") {
        f.hold("search");
        const input = $("#search-input") as HTMLInputElement;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
          input,
          "different query",
        );
        input.dispatchEvent(new Event("input", { bubbles: true }));
        ($("#search-form") as HTMLFormElement).requestSubmit();
        await until(() => pending("search"));
        pending("search").resolve([]);
        await until(() => !targetRow() && $("#message-list").getAttribute("aria-busy") === "false");
      }
      const expected =
        mode === "fresh-refetch"
          ? {
              ...structuredClone(item),
              flags: [],
              subject: "after fetch subject",
              body: "valid delayed body",
            }
          : old;
      if (mode === "fresh-refetch") {
        f.hold("get_message");
        pending("fetch_body").resolve(null);
        await until(() => pending("get_message"));
      }
      // Hold the follow-up list too: it must not conceal a detail's transient rollback.
      f.hold("list_messages");
      pending("get_message").resolve(expected);
      if (seenFlow) await until(() => pending("list_messages"));
      else
        await until(() =>
          f.events.some((e: any) => e.kind === "opened" && e.entry_id === targetId),
        );
      const subject = mode === "fresh-refetch" ? "after fetch subject" : "fresh list subject";
      assert(
        $("#reader-subject").textContent === subject &&
          (mode === "stale-search" ? !targetRow() : targetRow().textContent?.includes(subject)),
        "delayed detail and list retain the correct header",
      );
      if (mode !== "stale-search")
        assert(
          targetRow().classList.contains("unread") === (mode === "fresh-refetch"),
          "list flag must reflect the accepted observation",
        );
      assert(
        $("#seen-button").textContent === (mode === "fresh-refetch" ? "标为已读" : "标为未读"),
        "Seen action must agree with the row",
      );
      assert(
        $("#reader-body").textContent === "valid delayed body" &&
          (mode === "stale-search" || targetRow().getAttribute("aria-current") === "true"),
        "valid body remains readable for the current selection",
      );
      assert(
        f.count("fetch_body") === (refetch ? 1 : 0) && f.count("set_seen") === (seenFlow ? 1 : 0),
        "merging never re-downloads or sends another Seen command",
      );
      assert(
        f.events.filter((e: any) => e.kind === "opened").length === 1,
        "one explicit open records once",
      );
      assert(
        f.count("get_message") === (mode === "stale-poll" ? 3 : refetch || seenFlow ? 2 : 1),
        "no hidden detail retry",
      );
      report.counts = {
        get: f.count("get_message"),
        fetch: f.count("fetch_body"),
        seen: f.count("set_seen"),
        opened: 1,
      };
    } else if (mode.startsWith("missing-")) {
      row().click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      const polling = mode === "missing-poll";
      f.hold(polling ? "get_operation" : "get_message");
      $("#seen-button").click();
      if (polling) {
        await until(() => pending("get_operation"));
        f.hold("get_message");
        pending("get_operation").resolve({
          ...f.ops.values().next().value,
          status: "remote_confirmed",
        });
      }
      await until(() => pending("get_message"));
      f.rows.splice(
        f.rows.findIndex((item: any) => item.id === "mail-124"),
        1,
      );
      pending("get_message").resolve(null);
      await until(
        () =>
          $("#reader-empty").textContent?.includes("邮件已不在当前邮箱") &&
          !document.querySelector('[data-message-id="mail-124"]'),
      );
      assert(
        $("#reader").hidden &&
          !document.querySelector(".message-row.selected") &&
          ($("#seen-button") as HTMLButtonElement).disabled,
        "missing fact clears reader, highlight and operation target together",
      );
      const sets = f.count("set_seen"),
        polls = f.count("get_operation");
      f.tick();
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "u", bubbles: true, cancelable: true }),
      );
      await sleep(30);
      assert(
        f.count("set_seen") === sets && f.count("get_operation") === polls,
        "missing selection cannot resend or poll the old target",
      );
    } else {
      const [, boundary, outcome] = mode.split("-");
      f.hold("list_messages");
      f.refresh();
      await until(() => pending("list_messages"));
      if (boundary === "dispose") window.dispatchEvent(new PageTransitionEvent("pagehide"));
      else {
        f.available = false;
        f.hold("search");
        const input = $("#search-input") as HTMLInputElement;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
          input,
          "disconnect",
        );
        input.dispatchEvent(new Event("input", { bubbles: true }));
        ($("#search-form") as HTMLFormElement).requestSubmit();
        await until(() => pending("search"));
        pending("search").reject(new Error("synthetic disconnect"));
        await until(() => !$("#core-recovery").hidden);
      }
      const calls = f.calls.length,
        events = f.events.length,
        markup = $("#mail-list-root").innerHTML;
      const marker = document.createElement("button");
      document.body.append(marker);
      marker.focus();
      if (outcome === "success") pending("list_messages").resolve({ items: [], next_cursor: null });
      else pending("list_messages").reject(new Error("late list error"));
      await sleep(40);
      f.tick();
      await sleep(20);
      assert(
        f.calls.length === calls && f.events.length === events,
        "independent list continuation causes no RPC/events after boundary",
      );
      assert(
        $("#mail-list-root").innerHTML === markup && document.activeElement === marker,
        "late list cannot paint or move focus",
      );
      marker.remove();
    }
    report.passed = true;
  } catch (error) {
    report.error = String(error);
  }
  return report;
}
