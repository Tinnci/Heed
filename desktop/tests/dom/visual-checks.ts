// Production wiring and synthetic RPC; checks density without weakening semantics.
export async function run() {
  const f = (window as any).fixture;
  const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  const assert = (ok: unknown, why: string) => {
    if (!ok) throw new Error(why);
  };
  async function until(check: () => unknown) {
    for (let n = 0; n < 400; n++) {
      if (check()) return;
      await sleep(5);
    }
    throw new Error("visual fixture timed out");
  }
  try {
    await until(() => f.intervalCount() === 1);
    Object.assign(f.rows[0], { subject: "", sender: "" });
    Object.assign(f.rows[1], {
      subject: "中文主题与 English ".repeat(30),
      sender: "很长中文发件人".repeat(20),
    });
    Object.assign(f.rows[2], {
      subject: "UnbrokenSubject".repeat(40),
      sender: '<img src="https://example.invalid/pixel">',
      internal_date: 1e30,
    });
    f.refresh();
    await until(() => document.querySelector(".row-subject")?.textContent === "无主题");
    const rows = [...document.querySelectorAll<HTMLButtonElement>(".message-row")];
    const list = document.querySelector("#message-list")!.getBoundingClientRect();
    const geometry = rows.slice(0, 5).map((row) => {
      const rect = row.getBoundingClientRect();
      const fields = [...row.querySelectorAll("strong,time,.row-subject,.row-meta")].map((e) =>
        e.getBoundingClientRect(),
      );
      assert(
        fields.every((r) => r.width > 0 && r.left >= rect.left && r.right <= rect.right),
        "fields retain space",
      );
      assert(
        fields[0].right <= fields[1].left && fields[2].right <= fields[3].left,
        "no field overlap",
      );
      assert(rect.height < 65, "default density improves on 81px");
      assert(
        row.textContent?.match(/已读|未读/) && row.textContent?.match(/已缓存|未缓存/),
        "visible status words",
      );
      assert(row.getAttribute("aria-label")?.includes("正文"), "complete accessible cache state");
      return rect.toJSON();
    });
    assert(
      rows.filter((row) => {
        const r = row.getBoundingClientRect();
        return r.top >= list.top && r.bottom <= list.bottom;
      }).length >= 4,
      "at least four complete rows",
    );
    assert(
      rows[0].textContent?.includes("未知发件人") && rows[2].textContent?.includes("时间未知"),
      "empty and invalid-date fallbacks",
    );
    assert(!document.querySelector("#message-list img"), "untrusted sender is text");
    const font = getComputedStyle(rows[0]).fontFamily;
    for (const selector of [
      ".brand",
      "#search-input",
      "#reader-body",
      "#theme-select",
      "#replacement-password",
      "#setup-submit",
    ]) {
      assert(
        getComputedStyle(document.querySelector(selector)!).fontFamily === font,
        "font contract for " + selector,
      );
    }
    const old = getComputedStyle(document.documentElement),
      modern = getComputedStyle(rows[0]);
    for (const [a, b] of [
      ["--accent", "--primary"],
      ["--hover", "--accent"],
      ["--text-primary", "--foreground"],
      ["--surface", "--background"],
    ]) {
      assert(
        old.getPropertyValue(a).trim() === modern.getPropertyValue(b).trim(),
        "resolved role mapping " + a,
      );
    }
    // Browser cascade regression: token string tests missed the dark button's
    // more-specific ordinary border overriding its keyboard focus color.
    const controls = [];
    const originalTheme = document.documentElement.dataset.theme;
    for (const theme of ["light", "dark"]) {
      document.documentElement.dataset.theme = theme;
      for (const id of ["search-input", "more-button"]) {
        const control = document.getElementById(id)!;
        const probe = document.createElement("span");
        probe.style.color = "var(--ring)";
        control.parentElement!.append(probe);
        const ring = getComputedStyle(probe).color;
        probe.remove();
        const before = control.getBoundingClientRect().toJSON();
        // Synthetic focus checks CSS only; native Tab/paint is a separate gate.
        (document.getElementById("search-input") as HTMLInputElement).focus();
        control.focus();
        await sleep(200);
        assert(control.matches(":focus-visible"), theme + " " + id + " focus-visible");
        const style = getComputedStyle(control);
        const shadow = style.boxShadow;
        assert(
          shadow.startsWith(ring),
          theme + " " + id + " focus stroke must resolve to ring: " + shadow,
        );
        assert(
          shadow.includes("0px 0px 0px 4px") && shadow.includes("0px 0px 0px 2px"),
          "two-pixel separated focus ring",
        );
        assert(
          style.outlineColor === "rgba(0, 0, 0, 0)",
          "rounded outline path must be replaced for " + id,
        );
        const after = control.getBoundingClientRect().toJSON();
        assert(
          before.width === after.width && before.height === after.height,
          "focus keeps control size",
        );
        controls.push({ theme, id, ring, shadow, before, after });
        control.blur();
      }
    }
    if (originalTheme === undefined) delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = originalTheme;
    // Activate the actual forced-colors rule body synthetically. This checks
    // the fallback cascade, not OS high-contrast rendering or media detection.
    const forcedRules = [...document.styleSheets]
      .flatMap((sheet) => [...sheet.cssRules])
      .filter(
        (rule) => rule instanceof CSSMediaRule && rule.conditionText.includes("forced-colors"),
      )
      .flatMap((rule) => [...(rule as CSSMediaRule).cssRules])
      .filter(
        (rule) =>
          rule.cssText.includes("--mail-control-stroke") || rule.cssText.includes("#search-input"),
      );
    assert(forcedRules.length >= 2, "production forced-colors boundary and focus rules exist");
    const forced = document.createElement("style");
    forced.textContent = forcedRules.map((rule) => rule.cssText).join("\n");
    document.head.append(forced);
    const forcedControls = [];
    try {
      for (const id of ["search-input", "more-button"]) {
        const control = document.getElementById(id) as HTMLInputElement | HTMLButtonElement;
        control.focus();
        await sleep(200);
        const style = getComputedStyle(control);
        const probe = document.createElement("span");
        control.parentElement!.append(probe);
        probe.style.color = "CanvasText";
        const border = getComputedStyle(probe).color;
        probe.style.color = "Highlight";
        const outline = getComputedStyle(probe).color;
        probe.remove();
        assert(
          style.borderTopColor === border && style.borderTopWidth === "1px",
          "system border fallback",
        );
        assert(
          style.outlineColor === outline &&
            style.outlineWidth === "2px" &&
            style.outlineStyle === "solid",
          "system focus fallback",
        );
        const supportsAdjustment = CSS.supports("forced-color-adjust", "auto");
        assert(
          style.boxShadow === "none",
          "fallback does not depend on shadow: " + style.boxShadow,
        );
        assert(
          !supportsAdjustment || style.forcedColorAdjust === "auto",
          "fallback retains system adjustment",
        );
        control.disabled = true;
        await sleep(200);
        assert(
          control.matches(":disabled") && Number(getComputedStyle(control).opacity) < 1,
          "disabled remains distinguishable",
        );
        forcedControls.push({ id, border, outline, synthetic: true, supportsAdjustment });
        control.disabled = false;
        control.blur();
      }
    } finally {
      forced.remove();
    }
    rows[1].focus();
    rows[1].click();
    await until(() => document.activeElement?.id === "reader-body");
    (document.querySelector("#reader-details-trigger") as HTMLElement).click();
    assert(
      document.querySelector("#reader-full-subject")?.textContent === f.rows[1].subject &&
        document.querySelector("#reader-full-sender")?.textContent === f.rows[1].sender,
      "keyboard open exposes full truncated fields",
    );
    return {
      passed: true,
      visual: true,
      width: innerWidth,
      geometry,
      font,
      controls,
      forcedControls,
    };
  } catch (error) {
    return { passed: false, visual: true, error: String(error) };
  }
}
