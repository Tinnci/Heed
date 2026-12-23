// Production layout/controllers, deterministic RPC and DOM key events.
// Native OS input/page zoom require the separate packaged GUI audit.
export async function run() {
  const f = (window as any).fixture;
  const $ = (s: string) => document.querySelector<HTMLElement>(s)!;
  const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  const assert = (ok: unknown, why: string) => {
    if (!ok) throw new Error(why);
  };
  const until = async (check: () => unknown) => {
    for (let n = 0; n < 400; n++) {
      if (check()) return;
      await sleep(5);
    }
    throw new Error("timeout: " + check);
  };
  const key = (value: string) =>
    document.activeElement!.dispatchEvent(
      new KeyboardEvent("keydown", { key: value, bubbles: true, cancelable: true }),
    );
  const stateTheme = new URLSearchParams(location.search).get("state-theme") || "dark";
  const report: any = {
    passed: false,
    width: innerWidth,
    height: innerHeight,
    syntheticRpc: true,
    stateTheme,
    cases: [],
  };
  const scrolls = () => [scrollY, $("#message-list").scrollTop, $(".reader-pane").scrollTop];
  try {
    const expectedWidth = Number(new URLSearchParams(location.search).get("narrow"));
    assert(
      innerWidth === expectedWidth && innerHeight === (expectedWidth === 360 ? 250 : 760),
      "exact CSS viewport, not requested native window size",
    );
    await until(() => f.intervalCount() === 1);
    const rows = [...document.querySelectorAll<HTMLButtonElement>(".message-row")];
    f.rows[1].body = "长中文正文 English 无空格LongText".repeat(120);
    f.rows[1].subject = "长中文主题".repeat(80);
    f.rows[1].sender = "发件人".repeat(100);
    const list = $("#message-list"),
      pane = $(".reader-pane"),
      row = rows[1];
    const stacked = innerWidth < 720;
    assert(document.documentElement.scrollWidth <= innerWidth + 1, "no horizontal page overflow");
    const lp = $(".list-pane").getBoundingClientRect(),
      rp = pane.getBoundingClientRect();
    assert(
      stacked ? rp.top >= lp.bottom : rp.left >= lp.right,
      "CSS breakpoint chooses stacked or parallel",
    );
    assert(list.clientHeight >= 53, "at least one complete row fits list");
    for (const theme of ["light", "dark"]) {
      const select = $("#theme-select") as HTMLSelectElement;
      select.value = theme;
      select.dispatchEvent(new Event("change", { bubbles: true }));
      const activity = () => [
        f.count("search"),
        f.count("fetch_body"),
        f.count("set_seen"),
        f.events.filter((e: any) => e.kind === "opened").length,
      ];
      const beforeFocus = JSON.stringify(activity());
      for (const selector of ["#search-input", "#more-button", "#search-input"]) {
        // Start outside the control's area; native focus alone clips its ring.
        (document.activeElement as HTMLElement).blur();
        window.scrollTo(0, document.documentElement.scrollHeight);
        $(selector).focus();
        await sleep(20);
        const rect = $(selector).getBoundingClientRect();
        assert(
          document.activeElement === $(selector) &&
            rect.top >= 4 &&
            rect.bottom + 4 <= innerHeight + 1,
          "complete focus ring stays in viewport: " + selector + " " + JSON.stringify(rect),
        );
      }
      assert(
        JSON.stringify(activity()) === beforeFocus,
        "focus visibility does not read, search or modify mail",
      );
      row.focus();
      row.click();
      await until(() => document.activeElement === $("#reader-body"));
      const body = $("#reader-body"),
        r = body.getBoundingClientRect();
      assert(
        r.top >= 0 && r.top + 25.5 <= innerHeight,
        "explicit keyboard open reveals complete first line",
      );
      assert(body.textContent === f.rows[1].body, "complete cached text retained");
      key("Escape");
      assert(document.activeElement === row, "Escape returns same original row");
      const rr = row.getBoundingClientRect();
      assert(rr.top >= 0 && rr.bottom <= innerHeight, "returned row is visible");
      assert($("#message-list") === list && $(".reader-pane") === pane, "stable region identities");
    }
    {
      const select = $("#theme-select") as HTMLSelectElement;
      select.value = stateTheme;
      select.dispatchEvent(new Event("change", { bubbles: true }));
      assert(
        document.documentElement.dataset.theme === stateTheme,
        "requested state theme is applied",
      );
      // A successful delayed read must not scroll after the user starts searching.
      f.hold("get_message");
      row.focus();
      row.click();
      await until(() => f.pending.length === 1);
      $("#search-input").focus();
      window.scrollTo(0, 0);
      const before = scrolls();
      f.pending.shift().resolve({ ...f.rows[1] });
      await sleep(80);
      assert(
        document.activeElement === $("#search-input") &&
          JSON.stringify(scrolls()) === JSON.stringify(before),
        "late success cannot steal focus or scroll",
      );
      // Failed get and failed operation must never run the successful reveal.
      for (const method of ["get_message", "get_entry_operation"]) {
        f.release();
        f.hold(method);
        row.focus();
        row.click();
        await until(() => f.pending.length === 1);
        await sleep(60);
        const failedScroll = scrolls();
        f.pending.shift().reject(new Error("narrow intentional failure"));
        await sleep(80);
        assert(
          document.activeElement === row &&
            JSON.stringify(scrolls()) === JSON.stringify(failedScroll),
          "failed " +
            method +
            " cannot reveal reader: " +
            JSON.stringify({
              before: failedScroll,
              after: scrolls(),
              focus: document.activeElement?.outerHTML.slice(0, 100),
            }),
        );
        assert(
          ($("#seen-button") as HTMLButtonElement).disabled,
          "failed " + method + " keeps Seen disabled",
        );
        if (method === "get_entry_operation")
          assert(
            $("#reader-body").textContent === f.rows[1].body,
            "operation failure preserves complete cached body",
          );
        report.cases.push(method + "-failure");
      }
      f.release();
      for (const status of ["pending", "outcome_unknown"]) {
        f.ops.set("narrow-op", {
          command_id: "narrow-op",
          entry_id: f.rows[1].id,
          desired_seen: true,
          status,
        });
        row.focus();
        row.click();
        await until(() => document.activeElement === $("#reader-body"));
        assert(
          ($("#seen-button") as HTMLButtonElement).disabled,
          status + " prevents duplicate Seen",
        );
        $("#operation-state").scrollIntoView({ block: "center" });
        assert(
          $("#operation-state").getBoundingClientRect().height > 0,
          "operation explanation keeps vertical space",
        );
        assert(
          document.documentElement.scrollWidth <= innerWidth + 1 &&
            pane.scrollWidth <= pane.clientWidth + 1,
          "long operation does not overflow",
        );
        const r = $("#operation-state").getBoundingClientRect();
        assert(
          r.top >= 0 && r.bottom <= innerHeight,
          status + " explanation is visible after normal scrolling",
        );
        report.cases.push(status);
      }
      f.ops.clear();
    }
    for (const flags of [[], ["\\Seen"]]) {
      f.rows[1].flags = flags;
      f.refresh();
      await until(() => row.textContent?.includes(flags.length ? "已读" : "未读"));
      assert(row.textContent?.includes("已缓存"), "read status never removes cache label");
    }
    report.cases.push("read-unread-cached");
    const fetches = f.count("fetch_body");
    rows[0].focus();
    rows[0].click();
    await until(() => document.activeElement === $("#reader-body"));
    assert(
      $("#reader-body").textContent?.includes("尚未缓存") && f.count("fetch_body") === fetches,
      "offline uncached is explicit without network fetch",
    );
    report.cases.push("offline-uncached");
    Object.assign(f.rows[3], {
      sender: "UnbrokenSender".repeat(50),
      subject: "UnbrokenSubject".repeat(80),
      body: "UnbrokenBody".repeat(200),
    });
    rows[3].focus();
    rows[3].click();
    await until(() => document.activeElement === $("#reader-body"));
    assert(
      $("#reader-body").textContent === f.rows[3].body && pane.scrollWidth <= pane.clientWidth + 1,
      "unbroken English text wraps without data loss",
    );
    report.cases.push("unbroken-English");
    // Empty/unknown fields are laid out, not only exposed in accessible names.
    Object.assign(f.rows[2], { subject: "", sender: "", internal_date: 1e30, body: "" });
    f.refresh();
    await until(() => rows[2].textContent?.includes("未知发件人"));
    const fields = [...rows[2].querySelectorAll<HTMLElement>("strong,time,.row-subject,.row-meta")];
    assert(
      fields[0].clientWidth >= 4 * 13 && fields[2].clientWidth >= 4 * 13,
      "four full-width characters fit sender and subject",
    );
    assert(
      fields[1].scrollWidth <= fields[1].clientWidth + 1 &&
        fields[3].scrollWidth <= fields[3].clientWidth + 1,
      "date and state remain untruncated",
    );
    rows[2].focus();
    rows[2].click();
    await until(() => document.activeElement === $("#reader-body"));
    assert(
      !$("#reader-body").textContent?.includes("尚未缓存"),
      "empty cached body differs from offline uncached",
    );
    report.cases.push("empty-body-unknown-fields");
    {
      f.ops.set("narrow-op", {
        command_id: "narrow-op",
        entry_id: f.rows[1].id,
        desired_seen: true,
        status: "pending",
      });
      row.focus();
      row.click();
      await until(() => document.activeElement === $("#reader-body"));
      const cachedBody = $("#reader-body").textContent;
      const nativeSetItem = Storage.prototype.setItem;
      try {
        Storage.prototype.setItem = () => {
          throw new Error("narrow synthetic theme storage fault");
        };
        const select = $("#theme-select") as HTMLSelectElement;
        select.value = stateTheme;
        select.dispatchEvent(new Event("change", { bubbles: true }));
        await until(() => !$("#theme-note").hidden);
        // Production core-loss handling, triggered through a failed held query.
        f.available = false;
        f.hold("search");
        const input = $("#search-input") as HTMLInputElement;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
          input,
          "loss",
        );
        input.dispatchEvent(new Event("input", { bubbles: true }));
        ($("#search-form") as HTMLFormElement).requestSubmit();
        await until(() => f.pending.length > 0);
        f.pending.shift().reject(new Error("narrow core disconnected"));
        await until(() => !$("#core-recovery").hidden);
        $("#core-restart").focus();
        assert(
          !($("#core-restart") as HTMLButtonElement).disabled,
          "core recovery remains actionable",
        );
        assert(
          document.documentElement.scrollWidth <= innerWidth + 1,
          "combined recovery/theme note fits narrow page",
        );
        await sleep(80);
        const r = $("#core-restart").getBoundingClientRect();
        assert(
          r.top >= 0 && r.bottom <= innerHeight,
          "keyboard can reach recovery " + JSON.stringify(r.toJSON()),
        );
        assert(
          ($("#seen-button") as HTMLButtonElement).disabled,
          "disconnected Seen stays disabled",
        );
        assert(
          $("#reader-body").textContent === cachedBody &&
            document.documentElement.dataset.theme === stateTheme,
          "combined failure retains body and requested theme",
        );
        report.cases.push("core-loss-theme-save-failure-pending");
      } finally {
        Storage.prototype.setItem = nativeSetItem;
      }
    }
    report.passed = true;
    report.stacked = stacked;
    report.scrolls = scrolls();
    return report;
  } catch (error) {
    return { ...report, error: String(error) };
  }
}
