// Fresh page per case: prove in-flight callbacks cannot revive a disposed or
// disconnected shell while the core would otherwise still be available.
export async function run() {
  const f = (window as any).fixture;
  const mode = new URLSearchParams(location.search).get("lifecycle")!;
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
  const report: any = { mode, passed: false };
  try {
    if (mode === "setup-escape") {
      await until(
        () => !$("#setup-pane").hidden && $("#sync-state").textContent === "尚未配置邮箱",
      );
      const summary = $(".sync-details summary"),
        details = $(".sync-details") as HTMLDetailsElement;
      const host = $("#setup-form [name=host]") as HTMLInputElement,
        search = $("#search-input") as HTMLInputElement;
      host.value = "draft.example.test";
      search.value = "hidden search draft";
      const calls = f.calls.length,
        events = f.events.length;
      const press = (key: string, extra: KeyboardEventInit = {}) => {
        const event = new KeyboardEvent("keydown", {
          key,
          bubbles: true,
          cancelable: true,
          ...extra,
        });
        document.activeElement!.dispatchEvent(event);
        return event;
      };
      summary.click();
      summary.focus();
      assert(details.open, "setup summary opens");
      assert(
        press("Escape").defaultPrevented && !details.open && document.activeElement === summary,
        "setup Escape closes only details and returns focus",
      );
      assert(!press("Escape").defaultPrevented, "closed details do not consume setup Escape");
      summary.click();
      summary.focus();
      for (const extra of [
        { isComposing: true },
        { keyCode: 229 },
        { ctrlKey: true },
        { altKey: true },
        { metaKey: true },
        { shiftKey: true },
        { repeat: true },
      ]) {
        assert(
          !press("Escape", extra).defaultPrevented && details.open,
          "protected Escape leaves details alone",
        );
      }
      const prevented = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      prevented.preventDefault();
      summary.dispatchEvent(prevented);
      assert(details.open, "already consumed Escape ignored");
      host.focus();
      assert(!press("Escape").defaultPrevented && details.open, "editable setup field owns Escape");
      for (const key of ["j", "k", "u", "/", "?"]) {
        summary.focus();
        assert(!press(key).defaultPrevented, "setup suppresses mail shortcut");
      }
      $("#tools-button").click();
      await until(() => document.activeElement === $("#tools-close"));
      // Controlled overlapping state to prove the modal guard precedes Shell
      // dispatch; real tools opening already closes the underlying details.
      summary.click();
      assert(details.open, "controlled details under modal");
      assert(!press("Escape").defaultPrevented && details.open, "native modal owns Escape");
      $("#tools-close").click();
      await until(() => document.activeElement === $("#tools-button"));
      summary.focus();
      assert(press("Escape").defaultPrevented && !details.open, "Escape works again after modal");
      assert(
        host.value === "draft.example.test" && search.value === "hidden search draft",
        "drafts unchanged",
      );
      assert(
        f.calls.length === calls && f.events.length === events,
        "no setup mail actions or RPC",
      );
      window.dispatchEvent(new PageTransitionEvent("pagehide"));
      assert(
        !press("Escape").defaultPrevented && f.calls.length === calls,
        "disposed page ignores shortcuts",
      );
      report.passed = true;
      report.protectedEscapes = 9;
      report.newRpc = 0;
      return report;
    }
    if (mode === "blocked-config") {
      await until(() => $("#sync-state").textContent?.includes("配置覆盖不可用"));
      const calls = f.calls.length;
      $("#tools-button").click();
      await until(() => document.activeElement === $("#tools-close"));
      assert(
        ($("#tools-dialog") as HTMLDialogElement).open && $("#password-button").hidden,
        "tools available, no configured password action",
      );
      const select = $("#theme-select") as HTMLSelectElement;
      select.value = "dark";
      select.dispatchEvent(new Event("change", { bubbles: true }));
      assert(
        document.documentElement.dataset.theme === "dark",
        "theme works with invalid override",
      );
      $("#sync-button").click();
      await sleep(20);
      assert(
        f.calls.length === calls && ($("#sync-button") as HTMLButtonElement).disabled,
        "tools/theme/offline sync issue no RPC",
      );
      $("#tools-close").click();
      await until(() => document.activeElement === $("#tools-button"));
      report.passed = true;
      return report;
    }
    await until(
      () => f.intervalCount() === 1 && document.querySelectorAll(".message-row").length === 100,
    );
    const before = f.count("get_sync_status");
    f.tick();
    await until(() => f.count("get_sync_status") === before + 1);
    await sleep(10);
    f.hold("get_sync_status");
    f.hold("sync_now");
    f.tick();
    $("#sync-button").click();
    await until(() => pending("get_sync_status") && pending("sync_now"));
    if (mode === "disconnect-failure") {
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
      pending("search").reject(new Error("synthetic core loss"));
      await until(() => !$("#core-recovery").hidden);
    } else {
      window.dispatchEvent(new PageTransitionEvent("pagehide"));
      assert(
        f.available,
        "core is still available; destruction must independently guard callbacks",
      );
      assert(f.intervalCount() === 0, "polling handle removed");
    }
    const calls = f.calls.length,
      events = f.events.length;
    f.tick();
    for (const method of ["get_sync_status", "sync_now"]) {
      if (mode === "dispose-success")
        pending(method).resolve(
          method === "sync_now" ? null : { phase: "idle", last_success_at: 999 },
        );
      else pending(method).reject(new Error("synthetic late failure"));
    }
    await sleep(600);
    f.tick();
    await sleep(20);
    assert(
      f.calls.length === calls && f.events.length === events,
      "no post-boundary RPC or interaction event",
    );
    if (mode === "disconnect-failure") {
      assert(
        $("#sync-state").textContent === "核心连接中断" &&
          ($("#sync-button") as HTMLButtonElement).disabled &&
          !$("#core-recovery").hidden &&
          $("#banner").hidden,
        "late failure must not replace core recovery",
      );
    } else {
      assert(
        !$("#app-shell-root").firstChild && !$("#mail-list-root").firstChild,
        "no root resurrection",
      );
      const marker = document.createElement("button");
      marker.textContent = "post-disposal focus";
      document.body.append(marker);
      marker.focus();
      await sleep(20);
      assert(document.activeElement === marker, "no delayed shell focus");
      marker.remove();
    }
    report.passed = true;
    report.callsAfterBoundary = 0;
    report.eventsAfterBoundary = 0;
  } catch (error) {
    report.error = String(error);
  }
  return report;
}
