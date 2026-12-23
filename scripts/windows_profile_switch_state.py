"""Check two-profile identity and persisted isolation after all native hosts exit."""

import hashlib
import json
import ntpath
import sqlite3
from contextlib import closing


def snapshot_data(profile):
    return {
        p.relative_to(profile).as_posix(): "directory"
        if p.is_dir()
        else hashlib.sha256(p.read_bytes()).hexdigest()
        for p in profile.rglob("*")
        if p.relative_to(profile).parts[0] != "webview"
    }


def validate_profile_switch(root, gui):
    state = gui["two_profiles"]
    assert state["initial_marker"] is None and state["initial_preference"] == "system"
    assert state["reopened_marker"] == "sibling-profile" and state["reopened_preference"] == "light"
    assert state["primary_marker_restored"] is True
    assert "two_profile_isolation" in gui["completed"] and gui["runner_launches"] == 4
    names = ["Heed profile 资料", "Heed sibling 资料", "Heed sibling 资料", "Heed profile 资料"]
    observations = gui["process_observations"]
    assert len(observations) == 4 and len({o["desktop_pid"] for o in observations}) == 4
    assert [c["desktop_pid"] for c in gui["normal_closes"]] == [
        o["desktop_pid"] for o in observations
    ]
    assert all(
        c["exited"] and c["request"]["requested"] and not c["request"]["forced"]
        for c in gui["normal_closes"]
    )
    for name, observation in zip(names, observations, strict=True):
        # Windows paths are checked even when validating the fixture on Linux.
        expected = ntpath.normcase(ntpath.normpath(str(root / name)))
        assert ntpath.normcase(ntpath.normpath(observation["profile_directory"])) == expected
        native = observation["native_processes"]
        assert ntpath.normcase(ntpath.normpath(native["core"]["Arguments"][2])) == ntpath.join(
            expected, "heed.db"
        )
        assert ntpath.normcase(ntpath.normpath(native["core"]["Arguments"][3])) == ntpath.join(
            expected, "imap.json"
        )
        expected_browser = "--user-data-dir=" + ntpath.join(expected, "webview", "ebwebview")
        assert expected_browser in [ntpath.normcase(arg) for arg in native["webview"]["Arguments"]]
    assert state["primary_before_sibling"] == state["primary_after_sibling"], (
        "inactive primary data changed"
    )
    assert {"heed.db", "imap.json"} <= state["primary_before_sibling"].keys()
    assert (
        state["sibling_before_primary"]
        == state["sibling_after_primary"]
        == snapshot_data(root / names[1])
    ), "inactive sibling data changed before SQLite verification"
    accounts, commands = [], []
    for name, expected_subject, body in [
        (names[0], "Package probe", "Cached package restore body"),
        (names[1], "Sibling probe", "Sibling-only cached message"),
    ]:
        profile = root / name
        account = json.loads((profile / "imap.json").read_text(encoding="utf-8"))["account_id"]
        accounts.append(account)
        with closing(
            sqlite3.connect(f"{(profile / 'heed.db').as_uri()}?mode=ro", uri=True)
        ) as connection:
            assert connection.execute("SELECT DISTINCT account_id FROM mailboxes").fetchall() == [
                (account,)
            ]
            rows = connection.execute(
                "SELECT subject,body,uidvalidity,uid FROM mailbox_entries ORDER BY uid"
            ).fetchall()
            if name == names[1]:
                assert rows == [(expected_subject, body, 71, 17)]
            else:
                assert len(rows) == 2 and rows[0] == (expected_subject, body, 7, 1)
                assert all(row[0] != "Sibling probe" for row in rows)
            operation = connection.execute("SELECT command_id FROM operation_outbox").fetchall()
            assert len(operation) == 1
            commands.append(operation[0][0])
            assert not connection.execute(
                "SELECT 1 FROM interaction_events WHERE entry_id NOT IN (SELECT id FROM mailbox_entries)"
            ).fetchall()
    assert accounts[1] == accounts[0] + "-sibling" and len(set(commands)) == 2
    return {
        "two_profile_persistence_verified": True,
        "inactive_profile_data_unchanged": True,
        "distinct_profile_accounts_and_pending_commands": True,
    }
