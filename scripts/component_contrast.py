"""Computed state contrast in the real preview WebView, including alpha backgrounds."""

import json
import time


def key(request, session, value, shift=False):
    actions = [{"type": "keyDown", "value": "\ue008"}] if shift else []
    actions += [{"type": "keyDown", "value": value}, {"type": "keyUp", "value": value}]
    if shift:
        actions.append({"type": "keyUp", "value": "\ue008"})
    request(
        "POST",
        f"/session/{session}/actions",
        {"actions": [{"type": "key", "id": "keyboard", "actions": actions}]},
    )


def contrast(execute, selector, pseudo=None, focus=False):
    if focus and selector in ["#search-input", "#more-button"]:
        time.sleep(0.2)  # Sample the settled local shadow, not its transition.
    data = execute(
        r"""const target=document.querySelector(%s), pseudo=%s;
      const canvas=document.createElement('canvas');canvas.width=canvas.height=1;
      const ctx=canvas.getContext('2d',{willReadFrequently:true});
      function rgba(color){ctx.clearRect(0,0,1,1);ctx.fillStyle=color;ctx.fillRect(0,0,1,1);return [...ctx.getImageData(0,0,1,1).data];}
      function over(fg,bg){const a=fg[3]/255;return fg.slice(0,3).map((v,i)=>v*a+bg[i]*(1-a));}
      function background(element){let nodes=[],e=element;while(e){nodes.unshift(e);e=e.parentElement;}
        return nodes.reduce((bg,node)=>over(rgba(getComputedStyle(node).backgroundColor),bg),[255,255,255]);}
      const style=getComputedStyle(target,pseudo), bg=background(target), parent=background(target.parentElement);
      let focusShadow=null;
      if(target.matches('.heed-components :is(#search-input,#more-button)') && rgba(style.outlineColor)[3]===0){
        const layers=style.boxShadow.split(/,(?![^(]*\))/);
        const outer=layers.filter(layer=>!layer.includes('inset')).map(layer=>{
          const color=layer.match(/rgba?\([^)]+\)/)?.[0];
          return color?{color,geometry:layer.replace(color,'').trim()}:null;
        });
        if(outer.length===2 && outer[0]?.geometry==='0px 0px 0px 2px' && outer[1]?.geometry==='0px 0px 0px 4px'){
          focusShadow={color:over(rgba(outer[1].color),parent),gap:over(rgba(outer[0].color),parent),
            alpha:rgba(outer[1].color)[3],width:2};
        }
      }
      return {fg:over(rgba(style.color),bg),bg,parent,outline:over(rgba(style.outlineColor),parent),
        focusShadow,rawShadow:style.boxShadow,
        outlineStyle:style.outlineStyle,outlineWidth:parseFloat(style.outlineWidth),outlineOffset:parseFloat(style.outlineOffset),
        rawBackground:style.backgroundColor,rawColor:style.color,opacity:style.opacity,
        focused:document.hasFocus(),active:document.activeElement===target};
      """
        % (json.dumps(selector), json.dumps(pseudo))
    )

    def luminance(rgb):
        linear = [
            v / 255 / 12.92 if v / 255 <= 0.04045 else ((v / 255 + 0.055) / 1.055) ** 2.4
            for v in rgb
        ]
        return sum(a * b for a, b in zip(linear, [0.2126, 0.7152, 0.0722]))

    def ratio(a, b):
        a, b = luminance(a), luminance(b)
        return (max(a, b) + 0.05) / (min(a, b) + 0.05)

    data["selector"], data["pseudo"] = selector, pseudo
    data["ratio"] = ratio(data["fg"], data["bg"])
    assert data["ratio"] >= 4.5, data
    if focus:
        assert data["focused"] and data["active"], data
        if data.get("focusShadow"):
            shadow = data["focusShadow"]
            assert shadow["alpha"] == 255 and shadow["width"] >= 2, data
            data["focusRenderer"] = "local-shadow"
            data["focusRatio"] = min(
                ratio(shadow["color"], data["parent"]), ratio(shadow["color"], shadow["gap"])
            )
        else:
            assert data["outlineStyle"] == "solid" and data["outlineWidth"] >= 2, data
            data["focusRenderer"] = "outline"
            data["focusRatio"] = ratio(
                data["outline"], data["bg"] if data["outlineOffset"] < 0 else data["parent"]
            )
        assert data["focusRatio"] >= 3, data
    return data


def exercise_states(request, session, execute, element):
    def pointer(selector=None, down=False, up=False):
        actions = []
        if selector:
            actions.append(
                {
                    "type": "pointerMove",
                    "duration": 0,
                    "origin": {"element-6066-11e4-a52e-4f735466cecf": element(selector)},
                    "x": 0,
                    "y": 0,
                }
            )
        else:
            actions.append(
                {"type": "pointerMove", "duration": 0, "origin": "viewport", "x": 0, "y": 0}
            )
        if down:
            actions.append({"type": "pointerDown", "button": 0})
        if up:
            actions.append({"type": "pointerUp", "button": 0})
        request(
            "POST",
            f"/session/{session}/actions",
            {
                "actions": [
                    {
                        "type": "pointer",
                        "id": "mouse",
                        "parameters": {"pointerType": "mouse"},
                        "actions": actions,
                    }
                ]
            },
        )

    rows = []
    for kind, variants in [
        ("button", ["default", "outline", "secondary", "ghost", "destructive", "link"]),
        ("badge", ["default", "secondary", "outline", "ghost", "destructive", "link"]),
    ]:
        for variant in variants:
            selector = f"#{kind}-{variant}"
            execute("document.activeElement.blur()")
            pointer()
            rows.append({"state": "normal", **contrast(execute, selector)})
            pointer(selector)
            rows.append({"state": "hover", **contrast(execute, selector)})
            if kind == "button":
                pointer(selector, down=True)
                try:
                    rows.append({"state": "active", **contrast(execute, selector)})
                finally:
                    pointer(selector, up=True)
                # Native click may not focus in every WebKit mode; keyboard Tab
                # is validated separately. Explicit focus here inspects the CSS state.
                execute(f"document.querySelector({json.dumps(selector)}).focus()")
                rows.append({"state": "focus", **contrast(execute, selector, focus=True)})
                execute(
                    f'document.querySelector({json.dumps(selector)}).setAttribute("aria-expanded","true")'
                )
                rows.append({"state": "expanded", **contrast(execute, selector)})
                execute(
                    f'document.querySelector({json.dumps(selector)}).removeAttribute("aria-expanded")'
                )
            execute(
                f'document.querySelector({json.dumps(selector)}).setAttribute("aria-invalid","true")'
            )
            rows.append({"state": "invalid", **contrast(execute, selector)})
            execute(
                f'document.querySelector({json.dumps(selector)}).removeAttribute("aria-invalid")'
            )
    selector = "#preview-query"
    for state in ["normal", "hover", "focus", "invalid"]:
        if state == "hover":
            pointer(selector)
        if state == "focus":
            execute('document.querySelector("#preview-query").focus()')
        if state == "invalid":
            execute('document.querySelector("#preview-query").setAttribute("aria-invalid","true")')
        rows.append({"state": state, **contrast(execute, selector, focus=state == "focus")})
        rows.append(
            {"state": state + "-placeholder", **contrast(execute, selector, pseudo="::placeholder")}
        )
    execute('document.querySelector("#preview-query").removeAttribute("aria-invalid")')
    if execute("return document.documentElement.dataset.theme") == "dark":
        for selector, css, hover in [
            (
                "#button-outline",
                "#button-outline:hover {background:color-mix(in srgb,#b0bfb5 50%,#19221d);color:#e2ebe5}",
                True,
            ),
            (
                "#preview-hint",
                '.heed-components[data-theme="dark"] {--muted-foreground:#19221d}',
                False,
            ),
        ]:
            execute(
                'window.__badContrast=document.createElement("style");__badContrast.textContent='
                + json.dumps(css)
                + ";document.head.append(__badContrast)"
            )
            try:
                if hover:
                    pointer(selector)
                try:
                    contrast(execute, selector)
                except AssertionError:
                    rows.append({"negative_control": css, "rejected": True})
                else:
                    raise AssertionError(
                        f"low contrast override was not rejected: {selector}: {contrast(execute, selector)}"
                    )
            finally:
                execute("__badContrast.remove();delete window.__badContrast")
    return rows
