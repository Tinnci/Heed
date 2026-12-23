"""Bounded review checks for the development-only layout renderer."""

import os
import subprocess

from component_contrast import contrast, key


def focus_owned(driver_pid):
    owned = []
    for window in (
        subprocess.check_output(
            ["xdotool", "search", "--onlyvisible", "--class", "MiniBrowser"], timeout=10
        )
        .decode()
        .split()
    ):
        pid = int(subprocess.check_output(["xdotool", "getwindowpid", window], timeout=10))
        if os.getpgid(pid) == os.getpgid(driver_pid):
            owned.append((window, pid))
    assert len(owned) == 1, owned
    subprocess.run(["xdotool", "windowfocus", "--sync", owned[0][0]], check=True, timeout=10)
    return {"window": owned[0][0], "pid": owned[0][1], "driver_pid": driver_pid}


def review(
    request,
    session,
    execute,
    click,
    keys,
    choose,
    until,
    element,
    capture,
    artifacts,
    driver_pid,
    report,
):
    report.update(
        {
            "matrix": [],
            "boundaries": [],
            "contrast": [],
            "content": [],
            "interactions": [],
            "native_focus": focus_owned(driver_pid),
        }
    )
    until("return document.hasFocus()")
    for layout in ["split", "focus", "stack"]:
        p = f'[data-direction="{layout}"]'
        choose("#comparison-view", layout)
        for width, height in [(1100, 760), (720, 500), (360, 500)]:
            choose("#comparison-width", width)
            choose("#comparison-height", height)
            for theme in ["light", "dark"]:
                click(p + " .sample-caption button")
                until(f"return document.querySelectorAll('{p} [data-entry]').length === 12")
                if execute("return document.documentElement.dataset.theme || 'light'") != theme:
                    click("#comparison-theme")
                for state in ["list", "reader"]:
                    if state == "reader":
                        click(p + ' [data-entry="preview-1"]')
                        until(
                            f"return document.querySelector('{p} .sample-body')?.textContent.includes('十分钟')"
                        )
                    metrics = execute(f"""
                      const h=document.querySelector('{p} .sample-host'), visible=e=>!!e.getClientRects().length;
                      const list=h.querySelector('.sample-rows'), lr=list.getBoundingClientRect();
                      const article=h.querySelector('.sample-article'), body=h.querySelector('.sample-body');
                      const ar=article?.getBoundingClientRect(), br=body?.getBoundingClientRect();
                      const empty=h.querySelector('.sample-empty'),er=empty?.getBoundingClientRect();
                      return {{overflow:[...h.querySelectorAll('*')].filter(e=>visible(e)&&e.scrollWidth>e.clientWidth+1&&!e.matches('.row-sender,.row-subject,.sample-rows,.visually-hidden')).map(e=>e.className),
                        listVisible:visible(h.querySelector('.sample-list')), readerVisible:visible(h.querySelector('.sample-reader')),
                        completeRows:[...h.querySelectorAll('[data-entry]')].filter(e=>{{const r=e.getBoundingClientRect();return visible(e)&&r.top>=lr.top&&r.bottom<=lr.bottom}}).length,
                        rowHeights:[...h.querySelectorAll('[data-entry]')].filter(visible).map(e=>e.getBoundingClientRect().height),
                        articleHeight:article?.clientHeight??0, bodyVisibleHeight:ar&&br?Math.max(0,Math.min(br.bottom,ar.bottom)-Math.max(br.top,ar.top)):0,
                        emptyContained:!empty||!visible(empty)||(er.bottom<=h.querySelector('.sample-footer').getBoundingClientRect().top+1&&er.top>=h.querySelector('.sample-reader-tools').getBoundingClientRect().bottom-1),
                        simulation:h.querySelector('.sample-simulation').textContent,
                        noteVisible:visible(h.querySelector('.sample-simulation'))}};
                    """)
                    assert not metrics["overflow"], metrics
                    assert metrics["emptyContained"], metrics
                    assert metrics["noteVisible"] and all(
                        word in metrics["simulation"]
                        for word in ["合成", "仅内存", "重置或刷新即丢失", "不实际连接或提交"]
                    ), metrics
                    if state == "list":
                        assert metrics["listVisible"]
                        if layout == "stack" and width == 720:
                            focus_owned(driver_pid)
                            execute(f"document.querySelector('{p} .sample-empty').focus()")
                            key(request, session, "\ue010")  # End scrolls the focused hint.
                            until(
                                f"const e=document.querySelector('{p} .sample-empty'); return e.lastElementChild.getBoundingClientRect().bottom<=e.getBoundingClientRect().bottom+1"
                            )
                            execute("document.activeElement.blur()")
                    else:
                        assert metrics["readerVisible"] and metrics["articleHeight"] > 0
                    report["matrix"].append(
                        {
                            "layout": layout,
                            "width": width,
                            "height": height,
                            "theme": theme,
                            "state": state,
                            **metrics,
                        }
                    )
                    if width == 720:
                        capture(p, width, height, f"review-{layout}-{width}-{state}-{theme}.png")
                    # All ordinary text roles on visible new CSS, including read
                    # rows, selected state, secondary text and placeholders.
                    selectors = [
                        ".sample-simulation",
                        ".sample-account",
                        ".sample-footer",
                        ".density-button",
                    ]
                    if metrics["listVisible"]:
                        selectors += [
                            ".sample-list-title h2",
                            ".sample-order",
                            ".row-subject",
                            "[data-unread=false] .row-sender",
                            ".sample-row time",
                            ".row-cache",
                            ".sample-search",
                        ]
                    if state == "reader":
                        selectors += [
                            ".sample-reader-header h2",
                            ".reader-eyebrow",
                            ".sample-sender",
                            ".sample-reader-header time",
                            ".sample-body",
                            ".sample-seen",
                        ]
                    for selector in selectors:
                        result = contrast(execute, p + " " + selector)
                        report["contrast"].append(
                            {
                                "layout": layout,
                                "width": width,
                                "theme": theme,
                                "state": state,
                                **result,
                            }
                        )
                    if metrics["listVisible"]:
                        report["contrast"].append(
                            {
                                "layout": layout,
                                "width": width,
                                "theme": theme,
                                "state": state,
                                **contrast(execute, p + " .sample-search", pseudo="::placeholder"),
                            }
                        )
                # Pending note stays in the screenshot and is reachable by scroll.
                click(p + " .sample-seen")
                until(f"return !!document.querySelector('{p} .sample-operation')")
                assert execute(
                    f"return document.querySelector('{p} .sample-operation').textContent.includes('模拟待提交 · 仅内存，不会实际重连提交。')"
                )
                report["contrast"].append(
                    {
                        "layout": layout,
                        "width": width,
                        "theme": theme,
                        "state": "pending",
                        **contrast(execute, p + " .sample-operation"),
                    }
                )
                execute(
                    f"document.querySelector('{p} .sample-operation').scrollIntoView({{block:'nearest',inline:'nearest'}})"
                )
                assert execute(
                    f"const n=document.querySelector('{p} .sample-operation').getBoundingClientRect(),a=document.querySelector('{p} .sample-article').getBoundingClientRect();return n.top>=a.top&&n.bottom<=a.bottom"
                )
                if width == 360:
                    capture(p, width, height, f"review-{layout}-pending-{theme}.png")
        # Width boundary is the sample-card's CSS content width, not the
        # 2px smaller bordered host. No interpretation as OS DPI.
        for width in [619, 620]:
            execute(
                f"document.querySelector('#comparison').style.setProperty('--sample-width','{width}px')"
            )
            for state in ["reader", "list"]:
                if state == "list":
                    execute(f"document.querySelector('{p} .sample-body').focus()")
                    key(request, session, "\ue00c")
                visibility = execute(
                    f"const p=document.querySelector('{p}');return {{list:!!p.querySelector('.sample-list').getClientRects().length,reader:!!p.querySelector('.sample-reader').getClientRects().length}}"
                )
                expected = (
                    {"list": state == "list", "reader": state == "reader"}
                    if width == 619 or layout == "focus"
                    else {"list": True, "reader": True}
                )
                assert visibility == expected, (layout, width, state, visibility)
                report["boundaries"].append(
                    {"layout": layout, "width": width, "state": state, **visibility}
                )
            click(p + ' [data-entry="preview-1"]')
            until(f"return !!document.querySelector('{p} .sample-body')")
        choose("#comparison-width", 720)
        # Long Chinese and English senders/subjects, no subject, unbroken body.
        for theme in ["light", "dark"]:
            if execute("return document.documentElement.dataset.theme || 'light'") != theme:
                click("#comparison-theme")
            for entry in ["preview-6", "preview-5", "preview-9", "preview-2"]:
                report["phase"] = {"layout": layout, "theme": theme, "entry": entry}
                if layout == "focus":
                    click(p + " .back-button")
                # The nested scroller can leave this long row partly clipped.
                # Expose it before WebDriver's native click; do not synthesize it.
                execute(
                    f"document.querySelector('{p} [data-entry={entry}]').scrollIntoView({{block:'center',inline:'nearest'}})"
                )
                click(p + f' [data-entry="{entry}"]')
                until(
                    f"return document.querySelector('{p} [aria-current=true]')?.dataset.entry === '{entry}'"
                )
                data = execute(f"""
                  const p=document.querySelector('{p}'),a=p.querySelector('.sample-article'),b=p.querySelector('.sample-body');
                  a.scrollTop=a.scrollHeight;
                  return {{entry:'{entry}',subject:p.querySelector('.sample-reader-header h2').textContent,sender:p.querySelector('.sample-sender').textContent,
                    body:b.textContent,endReachable:b.getBoundingClientRect().bottom<=a.getBoundingClientRect().bottom+1,
                    overflow:a.scrollWidth>a.clientWidth+1||b.scrollWidth>b.clientWidth+1}};
                """)
                assert data["endReachable"] and not data["overflow"], data
                if entry == "preview-6":
                    assert (
                        "很长的发件人名称用于检查截断" in data["sender"]
                        and "补充说明" in data["subject"]
                    )
                if entry == "preview-5":
                    assert (
                        "International Research and Reading Experience Working Group"
                        in data["sender"]
                    )
                if entry == "preview-9":
                    assert data["subject"] == "无主题"
                if entry == "preview-2":
                    assert "long-unbroken-reference-2026-09-30" in data["body"]
                report["content"].append({"layout": layout, "theme": theme, **data})
        # Keyboard continuity and guard checks in the actual renderer.
        choose("#comparison-width", 360)
        click(p + " .sample-caption button")
        until(f"return document.querySelectorAll('{p} [data-entry]').length === 12")
        click(p + ' [data-entry="preview-2"]')
        until(
            f"return document.querySelector('{p} .sample-body')?.textContent.includes('联调记录')"
        )
        execute(f"document.querySelector('{p} .sample-body').focus()")
        key(request, session, "/")
        assert execute("return document.activeElement.id") == layout + "-search"
        keys(p + " .sample-search", "jk/")
        before = execute(f"return document.querySelector('{p} .sample-footer').textContent")
        for size in [720, 360]:
            choose("#comparison-width", size)
        click(p + " .density-button")
        click("#comparison-theme")
        choose("#comparison-view", "all")
        choose("#comparison-view", layout)
        assert execute(f"return document.querySelector('{p} .sample-search').value") == "jk/"
        assert (
            execute(f"return document.querySelector('{p} [aria-current=true]').dataset.entry")
            == "preview-2"
        )
        assert execute(f"return document.querySelector('{p} .sample-footer').textContent") == before
        assert execute(f"return document.querySelector('{p} .sample-operation') === null")
        execute(
            f"const i=document.querySelector('{p} .sample-search');i.dispatchEvent(new CompositionEvent('compositionstart',{{bubbles:true}}));i.dispatchEvent(new KeyboardEvent('keydown',{{key:'Enter',keyCode:229,isComposing:true,bubbles:true,cancelable:true}}));i.form.requestSubmit();i.dispatchEvent(new KeyboardEvent('keydown',{{key:'Escape',isComposing:true,bubbles:true}}));"
        )
        assert execute(f"return document.querySelector('{p} .sample-search').value") == "jk/"
        assert execute(f"return document.querySelectorAll('{p} [data-entry]').length") == 12
        execute(
            f"document.querySelector('{p} .sample-search').dispatchEvent(new CompositionEvent('compositionend',{{bubbles:true}}))"
        )
        keys(p + " .sample-search", "\ue00c")
        until(f"return document.querySelector('{p} .sample-search').value === ''")
        # Native Tab proves reachability, with real X11 focus owned by this run.
        for theme in ["light", "dark"]:
            if execute("return document.documentElement.dataset.theme || 'light'") != theme:
                click("#comparison-theme")
            if execute(f"return document.querySelector('{p} .sample').dataset.reading === 'true'"):
                click(p + " .back-button")
            focus_owned(driver_pid)
            execute(f"document.querySelector('{p} .sample-brand').focus()")
            key(request, session, "\ue004", shift=True)
            assert execute(
                f"return document.activeElement === document.querySelector('{p} .sample-caption button')"
            )
            report["contrast"].append(
                {
                    "layout": layout,
                    "theme": theme,
                    "state": "reset-focus",
                    **contrast(execute, p + " .sample-caption button", focus=True),
                }
            )
            execute(f"document.querySelector('{p} .density-button').focus()")
            key(request, session, "\ue004")
            assert execute("return document.activeElement.id") == layout + "-search"
            report["contrast"].append(
                {
                    "layout": layout,
                    "theme": theme,
                    "state": "search-focus",
                    **contrast(execute, p + " .sample-search", focus=True),
                }
            )
            execute(f"document.querySelector('{p} [data-entry=preview-2]').focus()")
            key(request, session, "k")
            assert execute("return document.activeElement.dataset.entry") == "preview-1"
            # Composing/repeated modified letter events cannot move a mail target.
            execute(
                "document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{key:'j',isComposing:true,bubbles:true})); document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{key:'j',ctrlKey:true,bubbles:true}));"
            )
            assert execute("return document.activeElement.dataset.entry") == "preview-1"
            key(request, session, "\ue007")
            until("return document.activeElement.className === 'sample-body'")
            execute(f"document.querySelector('{p} .density-button').focus()")
            key(request, session, "\ue004")
            assert execute("return document.activeElement.className") == "back-button"
            report["contrast"].append(
                {
                    "layout": layout,
                    "theme": theme,
                    "state": "back-focus",
                    **contrast(execute, p + " .back-button", focus=True),
                }
            )
            key(request, session, "\ue004")
            assert execute("return document.activeElement.className") == "sample-seen"
            report["contrast"].append(
                {
                    "layout": layout,
                    "theme": theme,
                    "state": "seen-focus",
                    **contrast(execute, p + " .sample-seen", focus=True),
                }
            )
        # Visible word + aria-current distinguish selection; dot + weight
        # distinguish unread. Focus has a separate outline, not a color swap.
        assert execute(
            f"return document.querySelector('{p} [aria-current=true] .row-cache').textContent === '阅读中'"
        )
        assert execute(
            f"return Number(getComputedStyle(document.querySelector('{p} [data-unread=true] .row-sender')).fontWeight)>Number(getComputedStyle(document.querySelector('{p} [data-unread=false] .row-sender')).fontWeight)"
        )
        report["interactions"].append(
            {
                "layout": layout,
                "draft_selection_preserved": True,
                "composition_guard": True,
                "native_tab_search_return_seen_reset": True,
            }
        )
    return report
