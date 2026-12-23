"""Validate native UIA observations, independently of DOM inspection."""

import math

STAGES = ["tools-light", "reader-dark", "password-empty", "maintenance", "reopened"]


def validate_accessibility(report):
    observations = report["native_accessibility"]
    assert [o["name"] for o in observations] == STAGES, (
        "all native stages must be present exactly once"
    )
    hosts = report["process_observations"]
    assert len(hosts) == 2 and hosts[0]["desktop_pid"] != hosts[1]["desktop_pid"]
    snapshots = {s["name"]: s for s in report["ui_snapshots"]}
    dpis = set()
    for observation in observations:
        stage, tree = observation["name"], observation["tree"]
        expected_pid = hosts[-1 if stage == "reopened" else 0]["desktop_pid"]
        assert tree["desktop_pid"] == tree["root_process_id"] == expected_pid
        assert (
            tree["window_handle"] > 0
            and tree["traversal_complete"] is True
            and tree["document_ready"] is True
        )
        assert type(tree["dpi"]) is int and tree["dpi"] > 0
        dpis.add(tree["dpi"])
        viewport = snapshots[stage]["viewport"]
        assert all(
            abs(actual - viewport[dimension] * viewport["dpr"]) <= 1
            for actual, dimension in zip(tree["client_pixels"], ["width", "height"], strict=True)
        )
        nodes = tree["nodes"]
        assert 0 < len(nodes) <= 2048
        for index, node in enumerate(nodes):
            assert node["index"] == index and node["parent"] < index
            assert node["parent"] == -1 if index == 0 else node["parent"] >= 0
            if node["rectangle"] is not None:
                assert len(node["rectangle"]) == 4 and all(
                    math.isfinite(v) for v in node["rectangle"]
                )
            assert not {"value", "text_pattern", "password_value"}.intersection(node)

        def under(node, parent):
            index = node["index"]
            while index >= 0:
                if index == parent["index"]:
                    return True
                index = nodes[index]["parent"]
            return False

        def control(identity, role, name, parent=None, enabled=True, focusable=None):
            found = [n for n in nodes if n["automation_id"] == identity]
            assert len(found) == 1, f"{stage}: unique {identity} required"
            node = found[0]
            assert node["control_type"] == "ControlType." + role and node["name"] == name, identity
            assert node["enabled"] is enabled and node["offscreen"] is False, identity
            rect = node["rectangle"]
            assert rect and rect[2] > 0 and rect[3] > 0, identity
            if focusable is not None:
                assert node["focusable"] is focusable, identity
            if parent:
                assert under(node, parent), identity
            return node

        def text_below(parent, fragment):
            assert any(
                n["control_type"] == "ControlType.Text"
                and fragment in n["name"]
                and under(n, parent)
                for n in nodes
            )

        document = control("RootWebArea", "Document", "Heed")
        assert document["rectangle"][2:] == tree["client_pixels"]
        if stage in ("tools-light", "password-empty", "maintenance"):
            identity, title = {
                "tools-light": ("tools-dialog", "工具与外观"),
                "password-empty": ("password-dialog", "更新登录密码"),
                "maintenance": ("export-dialog", "数据维护"),
            }[stage]
            dialog = control(identity, "Window", title, document, focusable=True)
            assert not any(
                n["automation_id"] in ("search-input", "reader-body", "seen-button") for n in nodes
            ), "modal background leaked into ControlView"
            if stage == "tools-light":
                theme = control("theme-select", "ComboBox", "外观", dialog, focusable=True)
                assert theme["focused"] is True
                control("tools-close", "Button", "关闭", dialog, focusable=True)
                control("export-button", "Button", "数据维护", dialog, focusable=True)
                control("password-button", "Button", "更新登录密码", dialog, focusable=True)
            elif stage == "password-empty":
                password = control("replacement-password", "Edit", "新密码", dialog, focusable=True)
                assert password["password"] is True and password["focused"] is True
                control("password-cancel", "Button", "取消", dialog, focusable=True)
                control("password-submit", "Button", "保存并重新连接", dialog, focusable=True)
            else:
                control("export-close", "Button", "关闭", dialog, focusable=True)
                for identity, title in [
                    ("backup-start", "创建数据库备份"),
                    ("export-start", "保存到本地"),
                ]:
                    control(identity, "Button", title, dialog, focusable=True)
                for identity, fragment in [
                    ("backup-message", "备份完成"),
                    ("export-message", "已导出"),
                ]:
                    text_below(control(identity, "StatusBar", "", dialog), fragment)
        else:
            control("search-input", "Edit", "搜索邮件", document, focusable=True)
            tools = control("tools-button", "Button", "工具与外观", document, focusable=True)
            body = control("reader-body", "Group", "邮件正文", document, focusable=True)
            text_below(body, "Cached package restore body")
            control("reader", "Group", "Package probe", document)
            rows = [
                n
                for n in nodes
                if n["control_type"] == "ControlType.Button" and "，Package probe，" in n["name"]
            ]
            assert len(rows) == 1 and under(rows[0], document) and "正文已缓存" in rows[0]["name"]
            if stage == "reader-dark":
                assert rows[0]["name"].startswith("未读，") and tools["focused"] is True
                control("seen-button", "Button", "标为已读", document, focusable=True)
            else:
                assert rows[0]["name"].startswith("已读，") and rows[0]["focused"] is True
                control(
                    "seen-button", "Button", "标为未读", document, enabled=False, focusable=False
                )
                text_below(control("operation-state", "StatusBar", "", document), "已在本地保存")
    return {
        "native_accessibility_verified": True,
        "native_accessibility_stages": STAGES,
        "observed_window_dpi": sorted(dpis),
        "screen_reader_speech_tested": False,
        "os_ime_tested": False,
    }
