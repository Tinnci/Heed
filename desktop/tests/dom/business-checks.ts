// Production native-form listeners + page/flow controllers, synthetic ports.
export async function run() {
  const f = (window as any).fixture;
  const mode = new URLSearchParams(location.search).get("business")!;
  const [kind, stage, boundary, outcome] = mode.split("-");
  const $ = (selector: string) => document.querySelector(selector) as HTMLElement;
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
  const pending = (method: string) => f.pending.find((item: any) => item.method === method);
  const report: any = { mode, passed: false, realRpc: false };
  function openTools() {
    if (!($("#tools-dialog") as HTMLDialogElement).open) $("#tools-button").click();
  }
  function openMaintenance() {
    openTools();
    $("#export-button").click();
  }
  function openPassword() {
    openTools();
    $("#password-button").click();
  }
  const submit = (selector: string) => ($(selector) as HTMLFormElement).requestSubmit();
  function secret(value: string) {
    ($("#replacement-password") as HTMLInputElement).value = value;
  }
  const restartMethod = "plugin:process|restart";
  try {
    await until(() =>
      kind === "setup"
        ? !$("#setup-pane").hidden && $("#sync-state").textContent === "尚未配置邮箱"
        : f.intervalCount() === 1,
    );
    if (mode === "shell-close-focus") {
      openTools();
      $("#tools-close").click();
      const summary = $(".sync-details summary");
      summary.focus();
      $("#tools-dialog").dispatchEvent(new Event("close"));
      await sleep(30);
      assert(document.activeElement === summary, "queued tools close cannot steal a later focus");
      report.passed = true;
      return report;
    }
    if (kind === "setup") {
      for (const [name, value] of Object.entries({
        host: "imap.example.test",
        username: "synthetic@example.test",
        password: "synthetic-password",
      })) {
        ($(`#setup-form [name=${name}]`) as HTMLInputElement).value = value;
      }
    }
    if (mode === "setup-retry") {
      f.hold(restartMethod);
      submit("#setup-form");
      await until(() => pending(restartMethod));
      pending(restartMethod).reject(new Error("synthetic restart failure"));
      await until(() => !($("#setup-submit") as HTMLButtonElement).disabled);
      assert(
        f.count("configure_account") === 1 &&
          ($("#setup-form [name=password]") as HTMLInputElement).value === "",
        "saved setup clears secret",
      );
      f.release();
      submit("#setup-form");
      await until(() => f.count(restartMethod) === 2);
      assert(f.count("configure_account") === 1, "setup retry only restarts");
      report.passed = true;
      return report;
    }
    if (mode === "password-disconnected") {
      f.available = false;
      f.hold("list_messages");
      f.refresh();
      await until(() => pending("list_messages"));
      pending("list_messages").reject(new Error("synthetic core failure"));
      await until(() => !$("#core-recovery").hidden);
      openPassword();
      secret("synthetic-recovery-password");
      submit("#password-form");
      await until(() => f.count(restartMethod) === 1);
      assert(
        f.count("update_password") === 1,
        "disconnected page permits explicit password recovery",
      );
      report.passed = true;
      return report;
    }
    const method =
      kind === "setup"
        ? stage === "save"
          ? "configure_account"
          : restartMethod
        : kind === "password"
          ? stage === "save"
            ? "update_password"
            : restartMethod
          : stage === "export"
            ? "export_events"
            : stage === "backup"
              ? "backup_database"
              : "prune_shown_events";
    if (kind === "password") openPassword();
    if (kind === "maintenance") {
      openMaintenance();
      if (stage === "apply") {
        $("#retention-section summary").click();
        $("#retention-preview").click();
        await until(() => !($("#retention-apply") as HTMLButtonElement).disabled);
      }
    }
    f.hold(method);
    const start = () => {
      if (kind === "setup") submit("#setup-form");
      else if (kind === "password") {
        secret("synthetic-password");
        submit("#password-form");
      } else
        $(
          stage === "export"
            ? "#export-start"
            : stage === "backup"
              ? "#backup-start"
              : stage === "apply"
                ? "#retention-apply"
                : "#retention-preview",
        ).click();
    };
    start();
    await until(() => pending(method));
    // Duplicate actions cannot overlap; password Escape remains blocked in flight.
    const callsAtStart = f.calls.length;
    start();
    await sleep(10);
    assert(f.calls.length === callsAtStart, "duplicate in-flight submit is inert");
    if (kind === "password") {
      const cancel = new Event("cancel", { cancelable: true });
      $("#password-dialog").dispatchEvent(cancel);
      assert(
        cancel.defaultPrevented && ($("#password-dialog") as HTMLDialogElement).open,
        "password in-flight cancel protected",
      );
    }
    if (boundary === "dispose") {
      window.dispatchEvent(new PageTransitionEvent("pagehide"));
      assert(
        ($("#setup-form [name=password]") as HTMLInputElement).value === "" &&
          ($("#replacement-password") as HTMLInputElement).value === "",
        "disposal clears both sensitive inputs immediately",
      );
      assert(f.intervalCount() === 0, "page interval removed");
    } else if (boundary === "reopen" || boundary === "closed") {
      if (kind === "password") {
        // Controlled programmatic closure exercises the close listener even
        // though ordinary user cancellation is correctly blocked while saving.
        ($("#password-dialog") as HTMLDialogElement).close();
        await sleep(20);
        assert(
          ($("#replacement-password") as HTMLInputElement).value === "",
          "close clears sensitive input",
        );
        if (boundary === "reopen") {
          openPassword();
          secret("new-window-draft");
        }
      } else {
        $("#export-close").click();
        await sleep(20);
        if (boundary === "reopen") openMaintenance();
      }
    } else if (boundary === "disconnect") {
      f.available = false;
      f.hold("search");
      const input = $("#search-input") as HTMLInputElement;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
        input,
        "disconnect",
      );
      input.dispatchEvent(new Event("input", { bubbles: true }));
      submit("#search-form");
      await until(() => pending("search"));
      pending("search").reject(new Error("core lost"));
      await until(() => !$("#core-recovery").hidden);
    }
    const targets =
      kind === "setup"
        ? ["#setup-message", "#setup-submit"]
        : kind === "password"
          ? ["#password-message", "#password-submit"]
          : [
              "#export-message",
              "#backup-message",
              "#retention-message",
              "#export-path",
              "#backup-path",
            ];
    const frozen = () => targets.map((s) => $(s).outerHTML).join("");
    const before = frozen(),
      calls = f.calls.length,
      events = f.events.length;
    const marker = document.createElement("button");
    marker.textContent = "boundary focus";
    const modal = document.querySelector("dialog[open]");
    (modal ?? document.body).append(marker);
    marker.focus();
    if (outcome === "failure") pending(method).reject(new Error("synthetic late failure"));
    else
      pending(method).resolve(
        method === "export_events"
          ? { path: "/synthetic/old-export.jsonl", count: 3 }
          : method === "backup_database"
            ? { backup: "/synthetic/old-backup.db" }
            : method === "prune_shown_events"
              ? {
                  kind: "shown",
                  keep_days: 90,
                  before_ms: 1234,
                  dry_run: stage !== "apply",
                  eligible: 3,
                  deleted: stage === "apply" ? 3 : 0,
                }
              : null,
      );
    await sleep(40);
    assert(
      f.calls.length === calls && f.events.length === events,
      "old window/page cannot send follow-up requests or restart",
    );
    assert(document.activeElement === marker, "late completion never steals focus");
    if (boundary === "dispose" || boundary === "closed")
      assert(frozen() === before, "invalid window cannot receive late UI writes");
    if (boundary === "dispose") {
      assert(
        !$("#app-shell-root").firstChild &&
          !$("#mail-list-root").firstChild &&
          !$("#mail-reader-root").firstChild,
        "roots stay disposed",
      );
      for (const form of ["#setup-form", "#password-form"])
        $(form).dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      for (const button of [
        "#export-start",
        "#backup-start",
        "#retention-preview",
        "#retention-apply",
        "#shortcuts-close",
      ])
        $(button).dispatchEvent(new MouseEvent("click", { bubbles: true }));
      $("#retention-days").dispatchEvent(new Event("input", { bubbles: true }));
      f.tick();
      await sleep(20);
      assert(
        frozen() === before && f.calls.length === calls,
        "removed native listeners ignore adversarial reentry",
      );
    } else if (kind === "maintenance") {
      assert(
        ($("#export-path") as HTMLInputElement).value === "" &&
          ($("#backup-path") as HTMLInputElement).value === "" &&
          ($("#retention-apply") as HTMLButtonElement).disabled,
        "stale result exposes neither paths nor deletion permission",
      );
      if (boundary === "reopen")
        assert(
          !($("#export-start") as HTMLButtonElement).disabled,
          "settled old lock releases current window",
        );
      if (boundary === "disconnect")
        assert(
          ($("#export-start") as HTMLButtonElement).disabled,
          "core disconnect keeps maintenance disabled",
        );
    } else if (boundary === "reopen") {
      assert(
        ($("#replacement-password") as HTMLInputElement).value === "new-window-draft",
        "late old finally preserves successor password draft",
      );
      assert(
        !($("#password-submit") as HTMLButtonElement).disabled,
        "old lock releases without old message",
      );
      assert(
        !$("#password-message").textContent?.includes("synthetic late failure"),
        "old error never replaces new message",
      );
    }
    marker.remove();
    report.passed = true;
  } catch (error) {
    report.error = String(error);
  }
  return report;
}
