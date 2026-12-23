// Production reader wiring with synthetic native responses; no real account.
export async function run() {
  const f = (window as any).fixture;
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
  const report: any = { passed: false, realRpc: false };
  try {
    await until(() => f.intervalCount() === 1);
    const mode = new URLSearchParams(location.search).get("reader");
    if (mode === "pagination") {
      const row = f.rows[1];
      row.body = "a🙂b";
      row.body_cached = true;
      row.body_page = {
        version: 2,
        total_chars: 6,
        offset: 0,
        end_offset: 3,
        next_offset: 3,
        truncated: true,
      };
      (document.querySelectorAll(".message-row")[1] as HTMLElement).click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      const opened = f.events.filter((e: any) => e.kind === "opened").length;
      assert($("#reader-body").textContent === "a🙂b", "first body chunk is visible");
      f.hold("get_message");
      $(".reader-continuation button").click();
      await until(() => f.pending.length === 1);
      assert(
        ($(".reader-continuation button") as HTMLButtonElement).disabled,
        "continuation disables duplicate clicks",
      );
      const request = f.pending[0];
      assert(
        request.params.offset === 3 && request.params.if_version === 2,
        "continuation carries source version and offset",
      );
      request.resolve({
        ...row,
        body: "cde",
        body_page: {
          ...row.body_page,
          offset: 3,
          end_offset: 6,
          next_offset: null,
          truncated: false,
        },
      });
      await until(() => $("#reader-body").textContent === "a🙂bcde");
      assert(
        !document.querySelector(".reader-continuation"),
        "finished body removes continuation action",
      );
      assert(
        f.events.filter((e: any) => e.kind === "opened").length === opened &&
          f.count("set_seen") === 0,
        "continuation adds no opened or Seen intent",
      );
      report.passed = true;
      report.boundedBodyContinuation = true;
      return report;
    }
    if (mode === "offline") {
      const fetched = f.count("fetch_body");
      $(".message-row").click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      assert(
        $("#reader-body").textContent?.includes("正文尚未缓存") &&
          f.count("fetch_body") === fetched,
        "offline null body is not empty success or a download",
      );
      await until(() => f.events.some((e: any) => e.kind === "opened"));
      f.hold("get_entry_operation");
      $(".message-row").click();
      await until(() => f.pending.length > 0);
      f.pending[0].reject(new Error("offline operation failure"));
      await until(() => $("#banner").textContent?.includes("操作状态查询失败"));
      assert(
        $("#reader-body").textContent?.includes("正文尚未缓存") &&
          ($("#seen-button") as HTMLButtonElement).disabled,
        "operation failure preserves honest offline placeholder",
      );
      report.passed = true;
      report.offlineOpenedPlaceholder = true;
      return report;
    }
    if (mode === "selection") {
      const rows = [...document.querySelectorAll<HTMLElement>(".message-row")];
      f.hold("get_message");
      f.hold("get_entry_operation");
      for (const index of [1, 2, 1]) {
        rows[index].focus();
        rows[index].click();
      }
      await until(() => f.pending.length === 3);
      f.pending[2].resolve({ ...f.rows[1], body: "current A" });
      await until(() => f.pending.length === 4);
      f.pending[0].resolve({ ...f.rows[1], body: "old A" });
      f.pending[1].resolve({ ...f.rows[2], body: "old B" });
      await sleep(30);
      assert(
        document.activeElement === rows[1] && $("#reader-body").textContent === "current A",
        "old A cannot steal focus while new A awaits operation",
      );
      f.pending[3].resolve(null);
      await until(() => document.activeElement === $("#reader-body"));
      f.pending = [];
      rows[2].focus();
      rows[2].click();
      await until(() => f.pending.length === 1);
      f.pending[0].resolve({ ...f.rows[2] });
      await until(() => f.pending.length === 2);
      f.pending[1].reject(new Error("operation failure"));
      await until(() => $("#banner").textContent?.includes("operation failure"));
      assert(document.activeElement === rows[2], "incomplete opening never moves focus");
      report.passed = true;
      report.selectionFocus = true;
      return report;
    }
    if (mode === "seen") {
      const rows = [...document.querySelectorAll<HTMLElement>(".message-row")];
      rows[1].click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      f.lostSeen = true;
      $("#seen-button").click();
      await until(() => $("#seen-button").textContent === "重试确认已读操作");
      f.lostSeen = false;
      const intent = f.calls.find((c: any) => c.method === "set_seen").params;
      f.hold("get_operation");
      $("#seen-button").click();
      await until(() => f.pending.length === 1);
      rows[2].click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      const calls = f.count("set_seen");
      f.pending[0].resolve(null);
      await sleep(25);
      assert(f.count("set_seen") === calls, "obsolete find cannot send after selection changes");
      f.pending = [];
      f.release();
      f.ops.clear();
      rows[1].click();
      await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
      assert(
        $("#seen-button").textContent === "重试确认已读操作",
        "uncertain identity survives selection cancellation",
      );
      f.hold("get_operation");
      $("#seen-button").click();
      await until(() => f.pending.length === 1);
      f.pending[0].resolve(null);
      await until(() => f.pending.length === 2);
      assert(
        JSON.stringify(f.calls.filter((c: any) => c.method === "set_seen").at(-1).params) ===
          JSON.stringify(intent),
        "explicit retry keeps command and intent",
      );
      const pollCalls = f.count("get_operation");
      f.tick();
      f.tick();
      await sleep(20);
      assert(f.count("get_operation") === pollCalls, "in-flight poll is mutually exclusive");
      const op = { ...intent, status: "outcome_unknown" };
      f.pending[1].resolve(op);
      await sleep(20);
      for (const status of [
        "pending",
        "in_flight",
        "outcome_unknown",
        "new_unknown_state",
        "conflict",
        "remote_confirmed",
      ]) {
        f.pending = [];
        f.tick();
        await until(() => f.pending.length === 1);
        f.pending[0].resolve({ ...op, status });
        await sleep(20);
        assert(
          ($("#seen-button") as HTMLButtonElement).disabled ===
            !["conflict", "remote_confirmed"].includes(status),
          "safe Seen status " + status,
        );
        if (status === "conflict") {
          f.release();
          f.ops.set(intent.command_id, { ...op, status: "pending" });
          rows[1].click();
          await until(() => $("#operation-state").textContent?.includes("已在本地保存"));
          f.hold("get_operation");
        }
      }
      f.pending = [];
      f.release();
      f.ops.set(intent.command_id, { ...op, status: "pending" });
      rows[1].click();
      await until(() => $("#operation-state").textContent?.includes("已在本地保存"));
      f.hold("get_operation");
      f.tick();
      await until(() => f.pending.length === 1);
      f.pending[0].resolve({ ...op, command_id: "wrong" });
      await until(() => $("#banner").textContent?.includes("回执不匹配"));
      assert(
        ($("#seen-button") as HTMLButtonElement).disabled,
        "wrong poll receipt stays disabled",
      );
      report.passed = true;
      report.seenIdentityAndPoll = true;
      return report;
    }
    if (mode?.startsWith("boundary-")) {
      const [, boundary, stage, outcome] = mode.split("-");
      const seenStage = stage.startsWith("seen_") || stage.startsWith("poll_");
      const method = seenStage
        ? stage === "seen_submit"
          ? "set_seen"
          : ["seen_refresh", "poll_refresh"].includes(stage)
            ? "get_message"
            : ["seen_list", "poll_list"].includes(stage)
              ? "list_messages"
              : "get_operation"
        : stage === "get" || stage === "refetch"
          ? "get_message"
          : stage === "fetch"
            ? "fetch_body"
            : stage === "operation"
              ? "get_entry_operation"
              : "record_interaction";
      const matching = (p: any) =>
        p.method === method && (stage !== "record" || p.params.kind === "opened");
      if (seenStage) {
        (document.querySelectorAll(".message-row")[1] as HTMLElement).click();
        await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
        if (stage === "seen_find") {
          f.lostSeen = true;
          $("#seen-button").click();
          await until(
            () =>
              $("#seen-button").textContent === "重试确认已读操作" &&
              !($("#seen-button") as HTMLButtonElement).disabled,
          );
          f.lostSeen = false;
        }
        if (stage.startsWith("poll_")) {
          f.hold("get_operation");
          $("#seen-button").click();
          await until(() => f.pending.some((p: any) => p.method === "get_operation"));
          f.hold(method);
          f.pending
            .find((p: any) => p.method === "get_operation")
            .resolve({ ...f.ops.values().next().value, status: "remote_confirmed" });
        } else {
          f.hold(method);
          $("#seen-button").click();
        }
      } else if (stage === "refetch") {
        f.hold("fetch_body");
        $(".message-row").click();
        await until(() => f.pending.some((p: any) => p.method === "fetch_body"));
        f.hold("get_message");
        f.pending.find((p: any) => p.method === "fetch_body").resolve(null);
      } else {
        f.hold(stage === "record" ? "record_interaction:opened" : method);
        $(".message-row").click();
      }
      await until(() => f.pending.some(matching));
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
        await until(() => f.pending.some((p: any) => p.method === "search"));
        f.pending.find((p: any) => p.method === "search").reject(new Error("core disconnected"));
        await until(() => !$("#core-recovery").hidden);
      }
      const calls = f.calls.length,
        events = f.events.length,
        markup = $("#mail-reader-root").innerHTML;
      const marker = document.createElement("button");
      marker.textContent = "post-boundary focus";
      document.body.append(marker);
      marker.focus();
      const pending = f.pending.find(matching);
      if (outcome === "failure") pending.reject(new Error("late read failure"));
      else
        pending.resolve(
          method === "list_messages"
            ? { items: f.rows, next_cursor: null }
            : method === "get_message"
              ? { ...f.rows[seenStage ? 1 : 0], body: "late body" }
              : seenStage
                ? { ...f.ops.values().next().value, status: "remote_confirmed" }
                : null,
        );
      await sleep(40);
      f.tick();
      await sleep(20);
      assert(
        f.calls.length === calls && f.events.length === events,
        "no continuation or event after boundary",
      );
      assert(
        $("#mail-reader-root").innerHTML === markup && document.activeElement === marker,
        "late result cannot paint or steal focus",
      );
      marker.remove();
      if (boundary === "dispose")
        assert(!$("#mail-reader-root").firstChild, "reader root stays unmounted");
      else
        assert(
          ($("#seen-button") as HTMLButtonElement).disabled,
          "disconnected reader stays disabled",
        );
      report.passed = true;
      report.mode = mode;
      return report;
    }
    f.rows[1].subject = '<img src="https://example.invalid/pixel">' + "长主题".repeat(80);
    f.rows[1].sender = "长发件人".repeat(80);
    f.rows[1].body = "Long cached body\n".repeat(80);
    const before = f.count("fetch_body");
    (document.querySelectorAll(".message-row")[1] as HTMLElement).click();
    await until(() => !($("#seen-button") as HTMLButtonElement).disabled);
    const body = $("#reader-body"),
      article = $("#reader"),
      pane = $("#mail-reader-root"),
      summary = $("#reader-details-trigger");
    assert(
      body.textContent === f.rows[1].body && f.count("fetch_body") === before,
      "cached reading does not fetch",
    );
    assert(
      $("#reader-full-subject").textContent === f.rows[1].subject && !article.querySelector("img"),
      "full untrusted header stays text",
    );
    const opened = f.events.filter((e: any) => e.kind === "opened").length;
    summary.click();
    summary.focus();
    const details = $(".reader-details") as HTMLDetailsElement;
    assert(details.open, "metadata expanded");
    const escaped = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    summary.dispatchEvent(escaped);
    assert(
      escaped.defaultPrevented && !details.open && document.activeElement === summary,
      "Escape closes metadata and returns focus",
    );
    summary.click();
    $(".sync-details summary").click();
    summary.focus();
    summary.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
    );
    assert(
      !details.open &&
        ($(".sync-details") as HTMLDetailsElement).open &&
        document.activeElement === summary,
      "reader focus closes reader first",
    );
    summary.click();
    $(".sync-details summary").focus();
    document.activeElement!.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
    );
    assert(
      details.open && !($(".sync-details") as HTMLDetailsElement).open,
      "Shell focus closes Shell first",
    );
    summary.focus();
    summary.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
    );
    summary.click();
    const panel = $(".reader-details-panel");
    panel.scrollTop = 50;
    pane.scrollTop = 180;
    const scroll = pane.scrollTop;
    assert(scroll > 0 && panel.scrollTop > 0, "long body and metadata scroll");
    $("#tools-button").click();
    const select = $("#theme-select") as HTMLSelectElement;
    select.value = "dark";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    $("#tools-close").click();
    f.refresh();
    await sleep(25);
    assert(
      $("#reader-body") === body &&
        $("#reader") === article &&
        pane.scrollTop === scroll &&
        details.open &&
        panel.scrollTop === 50,
      "theme and polling preserve reader identity, details and scroll",
    );
    assert(
      f.events.filter((e: any) => e.kind === "opened").length === opened,
      "metadata/theme/poll do not log opened",
    );
    (document.querySelectorAll(".message-row")[2] as HTMLElement).click();
    await until(() => body.textContent === f.rows[2].body);
    assert(
      !details.open && pane.scrollTop === 0 && panel.scrollTop === 0,
      "new selection closes metadata and resets both scroll positions",
    );
    f.hold("get_message");
    (document.querySelectorAll(".message-row")[3] as HTMLElement).click();
    await until(() => f.pending.some((p: any) => p.method === "get_message"));
    assert($("#reader-empty").textContent?.includes("正在打开邮件"), "explicit loading");
    f.pending
      .find((p: any) => p.method === "get_message")
      .reject(new Error("synthetic read failure"));
    await until(() => $("#reader-empty").textContent?.includes("无法打开邮件"));
    f.pending = [];
    (document.querySelectorAll(".message-row")[4] as HTMLElement).click();
    await until(() => f.pending.some((p: any) => p.method === "get_message"));
    f.pending.find((p: any) => p.method === "get_message").resolve(null);
    await until(() => $("#reader-empty").textContent?.includes("邮件已不在当前邮箱"));
    f.pending = [];
    f.release();
    // Empty success, operation failure and event failure have distinct states.
    f.rows[5].body = "";
    (document.querySelectorAll(".message-row")[5] as HTMLElement).click();
    await until(() => body.textContent === "这封邮件的正文为空。");
    f.hold("get_entry_operation");
    (document.querySelectorAll(".message-row")[6] as HTMLElement).click();
    await until(() => f.pending.some((p: any) => p.method === "get_entry_operation"));
    const acquired = body.textContent;
    f.pending
      .find((p: any) => p.method === "get_entry_operation")
      .reject(new Error("operation lookup failed"));
    await until(() => $("#banner").textContent?.includes("operation lookup failed"));
    assert(
      body.textContent === acquired && ($("#seen-button") as HTMLButtonElement).disabled,
      "operation failure retains body and keeps Seen disabled",
    );
    f.pending = [];
    f.release();
    f.hold("record_interaction:opened");
    (document.querySelectorAll(".message-row")[7] as HTMLElement).click();
    await until(() =>
      f.pending.some((p: any) => p.method === "record_interaction" && p.params.kind === "opened"),
    );
    const readyBody = body.textContent,
      recordCount = f.count("record_interaction");
    f.pending
      .find((p: any) => p.method === "record_interaction" && p.params.kind === "opened")
      .reject(new Error("record failed"));
    await until(() => $("#banner").textContent?.includes("阅读事件未能保存"));
    await sleep(20);
    assert(
      body.textContent === readyBody &&
        !($("#seen-button") as HTMLButtonElement).disabled &&
        f.count("record_interaction") === recordCount,
      "record error distinct and not retried",
    );
    f.pending = [];
    f.release();
    f.hold("get_message");
    const openedBefore = f.events.filter((e: any) => e.kind === "opened").length;
    for (const index of [8, 9, 8])
      (document.querySelectorAll(".message-row")[index] as HTMLElement).click();
    await until(() => f.pending.length === 3);
    f.pending[2].resolve({
      ...f.rows[8],
      subject: "",
      sender: "",
      internal_date: 1e30,
      body: "newest A",
    });
    await until(
      () => body.textContent === "newest A" && !($("#seen-button") as HTMLButtonElement).disabled,
    );
    f.pending[1].resolve({ ...f.rows[9], body: "late B" });
    f.pending[0].resolve({ ...f.rows[8], body: "older A" });
    await sleep(20);
    assert(
      body.textContent === "newest A" &&
        f.events.filter((e: any) => e.kind === "opened").length === openedBefore + 1,
      "A-B-A keeps latest request even for the same message ID",
    );
    assert(
      $("#reader-subject").textContent === "无主题" &&
        $("#reader-sender").textContent === "未知发件人" &&
        $("#reader-date").textContent === "时间未知",
      "metadata fallbacks",
    );
    f.pending = [];
    f.release();
    const { mountMailReader } = await import("../../src/mail-reader");
    const host = document.createElement("div");
    host.hidden = true;
    document.body.append(host);
    let actions = 0;
    const state = {
      message: null,
      body: "",
      emptyTitle: "empty",
      emptyText: "",
      seenLabel: "seen",
      seenDisabled: true,
      operation: "",
    };
    const first = mountMailReader(host, () => actions++, state);
    first.update(state);
    first.dispose();
    first.dispose();
    first.update(state);
    const second = mountMailReader(host, () => actions++, state);
    second.dispose();
    assert(actions === 0 && !host.firstChild, "mount/update/unmount/remount inert");
    host.remove();
    report.passed = true;
    report.metadataAndState = true;
  } catch (error) {
    report.error = String(error);
  }
  return report;
}
