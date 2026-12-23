"""Fixed-view synthetic package comparison; no real mailbox or renderer overrides."""

import json
import subprocess

from component_contrast import contrast
from gui_shell import control_probe
from gui_theme import ThemeProbe

TWO_ROWS = """
.heed-components .message-row { display:grid; grid-template-columns:minmax(0,1fr) auto; column-gap:8px; row-gap:2px; padding:6px 16px; min-height:52px; }
.heed-components .row-top { display:contents; }
.heed-components .row-top strong { grid-column:1; grid-row:1; }
.heed-components .row-top time { grid-column:2; grid-row:1; justify-self:end; }
.heed-components .row-subject { grid-column:1; grid-row:2; margin:0; min-width:0; }
.heed-components .row-meta { grid-column:2; grid-row:2; margin:0; gap:6px; }
.heed-components .row-read-state { gap:0; }
.heed-components .unread-dot { display:none; }
"""
ONE_ROW = (
    TWO_ROWS
    + """
.heed-components .message-row { min-height:42px; grid-template-columns:minmax(36px,.7fr) minmax(50px,1fr) auto auto; align-items:center; column-gap:6px; }
.heed-components .row-subject { grid-column:2; grid-row:1; }
.heed-components .row-top time { grid-column:3; }
.heed-components .row-meta { grid-column:4; grid-row:1; }
"""
)


def exercise(request, session, get, click, element, wait_for, capture, database, version):
    js, _ = control_probe(request, session, element)
    theme = ThemeProbe(request, lambda: session, get, click, wait_for, capture, database)

    def geometry():
        return js("""const rect=e=>e.getBoundingClientRect().toJSON(),list=document.querySelector('#message-list'),body=document.querySelector('#reader-body');
          const rows=[...list.querySelectorAll('.message-row')];const r=rect(list);
          return {viewport:{width:innerWidth,height:innerHeight,dpr:devicePixelRatio,scale:visualViewport.scale},
            query:document.querySelector('#search-input').value,selected:document.querySelector('#reader-subject').textContent,
            list:rect(list),pane:rect(document.querySelector('.reader-pane')),body:rect(body),bodyScroll:document.querySelector('.reader-pane').scrollTop,
            bodyLine:getComputedStyle(body).lineHeight,bodyMax:getComputedStyle(body).maxWidth,
            listScroll:list.scrollTop,topSubject:rows.find(e=>rect(e).bottom>r.top)?.querySelector('.row-subject').textContent,
            completeRows:rows.filter(e=>rect(e).top>=r.top&&rect(e).bottom<=r.bottom).length,
            rows:rows.slice(0,8).map(e=>({text:e.textContent,rect:rect(e),fields:[...e.querySelectorAll('strong,time,.row-subject,.row-meta')].map(el=>({text:el.textContent,rect:rect(el),font:getComputedStyle(el).fontSize}))})),
            fonts:Object.fromEntries(['.brand','#search-input','.message-row','#reader-body','#theme-select','#replacement-password','#setup-submit'].map(s=>[s,getComputedStyle(document.querySelector(s)).fontFamily])),
            colors:Object.fromEntries(['--text-primary','--foreground','--primary','--accent','--canvas','--list-surface','--surface'].map(v=>[v,getComputedStyle(document.querySelector('.reader-pane')).getPropertyValue(v).trim()])),
            overflow:document.documentElement.scrollWidth>innerWidth};""")

    report = {
        "version": version,
        "synthetic": True,
        "themes": {},
        "prototypes": {},
        "fontAvailability": subprocess.check_output(
            ["fc-list", ":", "family"], text=True
        ).splitlines(),
    }
    for appearance in ["light", "dark"]:
        theme.select(appearance)
        js("document.querySelector('.message-row:nth-child(2)').scrollIntoView({block:'nearest'})")
        click(".message-row:nth-child(2)")
        wait_for(
            lambda: (
                "Cached body 124" in get("#reader-body")
                and "已在本地保存" in get("#operation-state")
            ),
            "fixed selected mail and state",
        )
        js(
            "document.querySelector('#message-list').scrollTop=0;document.querySelector('.reader-pane').scrollTop=0;document.activeElement.blur()"
        )
        request(
            "POST",
            f"/session/{session}/actions",
            {
                "actions": [
                    {
                        "type": "pointer",
                        "id": "mouse",
                        "parameters": {"pointerType": "mouse"},
                        "actions": [{"type": "pointerMove", "origin": "viewport", "x": 0, "y": 0}],
                    }
                ]
            },
        )
        g = geometry()
        assert g["listScroll"] == g["bodyScroll"] == 0 and not g["overflow"] and not g["query"], g
        if version == "after":
            assert g["completeRows"] >= 4, g
            for font in g["fonts"].values():
                assert all(
                    f in font
                    for f in [
                        "Geist Variable",
                        "PingFang SC",
                        "Microsoft YaHei UI",
                        "Noto Sans CJK SC",
                        "system-ui",
                        "sans-serif",
                    ]
                ), font
            for row in g["rows"]:
                assert row["rect"]["height"] < 65, row
                for field in row["fields"]:
                    assert field["rect"]["width"] > 0, field
            if g["viewport"]["width"] >= 1440:
                assert abs(g["body"]["width"] - float(g["bodyMax"].removesuffix("px"))) < 1, g
                assert g["body"]["width"] < g["pane"]["width"], g
        g["colorsMeasured"] = [
            contrast(js, s)
            for s in [
                "#reader-body",
                "#reader-sender",
                "#operation-state",
                ".row-top strong",
                ".row-top time",
                ".row-subject",
                ".row-meta",
            ]
        ]
        report["themes"][appearance] = g
        capture(f"comparison-{appearance}.png")
    if version == "before":
        # Explicit CSS/text-only prototypes on the isolated old package. They
        # do not claim to be production screenshots or introduce business actions.
        original = js(
            "return [...document.querySelectorAll('.row-meta [data-slot=badge]')].map(e=>e.textContent)"
        )
        js(
            "document.querySelectorAll('.row-meta [data-slot=badge]').forEach(e=>e.textContent=e.textContent.includes('可离线')?'已缓存':'未缓存');window.__density=document.createElement('style');document.head.append(__density)"
        )
        try:
            for name, css in [("single42", ONE_ROW), ("two52", TWO_ROWS)]:
                js("__density.textContent=" + json.dumps(css))
                report["prototypes"][name] = geometry()
                capture(f"prototype-{name}.png")
        finally:
            js(
                "__density.remove();delete window.__density;const values="
                + json.dumps(original)
                + ';document.querySelectorAll(".row-meta [data-slot=badge]").forEach((e,i)=>e.textContent=values[i])'
            )
    return report
