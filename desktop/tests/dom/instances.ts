// Two complete production pages, each with its own synthetic host and DOM realm.
export {};
(window as any).runDomChecks = async () => {
  const frames: HTMLIFrameElement[] = [];
  const report: any = { mode: "instances", passed: false, realRpc: false };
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
  async function mount(name: string) {
    const frame = document.createElement("iframe");
    frame.style.cssText = "width:1100px;height:760px;border:0";
    frame.src = "/tests/dom/?business=instances&instance=" + name;
    document.body.append(frame);
    frames.push(frame);
    await until(() => (frame.contentWindow as any)?.fixture?.intervalCount() === 1);
    const win = frame.contentWindow! as any,
      f = win.fixture,
      doc = frame.contentDocument!;
    const $ = (s: string) => doc.querySelector(s) as HTMLElement;
    return { frame, win, f, doc, $ };
  }
  try {
    const a = await mount("left"),
      b = await mount("right");
    // The same ID must never share a selection, intent, result or lifetime.
    for (const [p, subject] of [
      [a, "left body"],
      [b, "right body"],
    ] as const) {
      Object.assign(p.f.rows[1], { subject, body: subject });
      p.$('[data-message-id="mail-124"]').click();
      await until(() => !(p.$("#seen-button") as HTMLButtonElement).disabled);
    }
    assert(
      a.$("#reader-body").textContent === "left body" &&
        b.$("#reader-body").textContent === "right body",
      "per-page message projections",
    );
    a.f.hold("get_operation");
    b.f.hold("get_operation");
    a.$("#seen-button").click();
    b.$("#seen-button").click();
    const pending = (p: typeof a) => p.f.pending.find((v: any) => v.method === "get_operation");
    await until(() => pending(a) && pending(b));
    const leftCommand = pending(a).params.command_id,
      rightCommand = pending(b).params.command_id;
    assert(leftCommand !== rightCommand, "separate command identities");
    a.f.hold("update_password");
    for (const [p, draft] of [
      [a, "left synthetic draft"],
      [b, "right synthetic draft"],
    ] as const) {
      p.$("#tools-button").click();
      p.$("#password-button").click();
      (p.$("#replacement-password") as HTMLInputElement).value = draft;
    }
    (a.$("#password-form") as HTMLFormElement).requestSubmit();
    await until(() => a.f.pending.some((v: any) => v.method === "update_password"));
    a.win.dispatchEvent(new a.win.PageTransitionEvent("pagehide"));
    const deadCalls = a.f.calls.length,
      deadMarkup = a.doc.body.innerHTML;
    pending(a).resolve({ ...a.f.ops.get(leftCommand), status: "remote_confirmed" });
    a.f.pending.find((v: any) => v.method === "update_password").resolve(null);
    b.f.rows[1].flags = ["\\Seen"];
    pending(b).resolve({ ...b.f.ops.get(rightCommand), status: "remote_confirmed" });
    await until(
      () =>
        b.$("#seen-button").textContent === "标为未读" &&
        !(b.$("#seen-button") as HTMLButtonElement).disabled,
    );
    a.f.tick();
    await sleep(30);
    assert(
      a.f.calls.length === deadCalls &&
        a.doc.body.innerHTML === deadMarkup &&
        a.f.intervalCount() === 0,
      "disposed page stays silent",
    );
    assert(
      b.f.intervalCount() === 1 && b.$("#reader-body").textContent === "right body",
      "surviving page retains poll and body",
    );
    assert(
      (a.$("#replacement-password") as HTMLInputElement).value === "" &&
        (b.$("#replacement-password") as HTMLInputElement).value === "right synthetic draft",
      "password drafts and cleanup are per page",
    );
    assert(
      a.f.count("plugin:process|restart") === 0 && b.f.count("update_password") === 0,
      "disposed save cannot restart or send on another page",
    );
    assert(
      (b.$("#password-dialog") as HTMLDialogElement).open,
      "surviving business window remains open",
    );
    const c = await mount("successor");
    assert(
      c.f.intervalCount() === 1 &&
        !c.doc.querySelector(".message-row.selected") &&
        c.f.count("set_seen") === 0,
      "new page does not inherit commands or selection",
    );
    report.pages = 3;
    report.disposedCalls = deadCalls;
    report.passed = true;
  } catch (error) {
    report.error = String(error);
  } finally {
    for (const frame of frames) {
      const win = frame.contentWindow as any;
      if (win) win.dispatchEvent(new win.PageTransitionEvent("pagehide"));
      frame.remove();
    }
  }
  return report;
};
