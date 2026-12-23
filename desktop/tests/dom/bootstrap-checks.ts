// Startup awaits are held before production main imports; no controller hooks.
export async function run() {
  const f = (window as any).fixture,
    mode = new URLSearchParams(location.search).get("bootstrap")!;
  const [stage, boundary, outcome] = mode.split("-");
  const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  async function until(check: () => unknown) {
    for (let n = 0; n < 400; n++) {
      if (check()) return;
      await sleep(5);
    }
    throw new Error("bootstrap boundary not reached");
  }
  const assert = (ok: unknown, why: string) => {
    if (!ok) throw new Error(why);
  };
  const report: any = { mode, passed: false, realRpc: false };
  try {
    const method = stage === "profile" ? "profile_info" : "hello";
    await until(() => f.pending.some((p: any) => p.method === method));
    const pending = f.pending.find((p: any) => p.method === method);
    if (boundary === "dispose") {
      window.dispatchEvent(new PageTransitionEvent("pagehide"));
      const calls = f.calls.length,
        html = document.body.innerHTML;
      if (outcome === "failure") pending.reject(new Error("late startup"));
      else
        pending.resolve(
          stage === "profile"
            ? { account_id: "synthetic", mailbox: "INBOX", online: true }
            : {
                protocol_version: 1,
                schema_version: 7,
                capabilities: ["list_messages", "get_message", "get_entry_operation", "search"],
              },
        );
      await sleep(30);
      assert(
        f.calls.length === calls && document.body.innerHTML === html && f.intervalCount() === 0,
        "late bootstrap cannot paint, start polling or invoke again",
      );
    } else {
      f.available = false;
      pending.reject(new Error("core disconnected during hello"));
      await until(() => !(document.querySelector("#core-recovery") as HTMLElement).hidden);
      await sleep(30);
      assert(
        document.querySelector("#maintenance-status")?.textContent ===
          "本地邮件服务不可用，重新打开 Heed 后可继续维护。",
        "late startup catch cannot replace the disconnected maintenance status",
      );
      assert(
        f.intervalCount() === 0 && f.count("list_messages") === 0,
        "failed bootstrap cannot start mail polling",
      );
    }
    report.passed = true;
  } catch (error) {
    report.error = String(error);
  }
  return report;
}
