"""Private real-account reading trial. Only the GUI may change remote flags.

No raw IMAP/GUI data is emitted. The caller owns credential lifetime and errors.
The recovery journal stays in the caller's private directory, never artifacts.
"""

import imaplib
import json
import os
import re
import sqlite3
import ssl
import uuid
from contextlib import closing


def require(value, code):
    if not value:
        raise RuntimeError(code)


def parse_flags(data):
    result = {}
    for item in data:
        if not isinstance(item, bytes):
            raise RuntimeError("oracle_invalid_flags")
        uid = re.search(rb"\bUID ([1-9][0-9]*)\b", item)
        flags = re.search(rb"\bFLAGS \(([^()]*)\)", item)
        require(uid and flags, "oracle_invalid_flags")
        number = int(uid[1])
        require(number not in result, "oracle_duplicate_uid")
        # Recent is session-local, not a persisted flag changed by this trial.
        result[number] = {flag.lower() for flag in flags[1].split() if flag.lower() != b"\\recent"}
    return result


class ReadOnlyOracle:
    def __init__(self, settings, password):
        self.settings, self.password = settings, password
        self.examined = False
        self.connect()

    def connect(self):
        settings, password = self.settings, self.password
        self.connection = imaplib.IMAP4_SSL(
            settings["host"], settings["port"], ssl_context=ssl.create_default_context(), timeout=20
        )
        try:
            self.connection.login(settings["username"], password)
            status, capabilities = self.connection.capability()
            require(status == "OK", "oracle_capability_failed")
            if b"ID" in b" ".join(capabilities).upper().split():
                imaplib.Commands["ID"] = ("AUTH", "SELECTED")
                status, _ = self.connection._simple_command(
                    "ID", '("name" "Heed" "version" "0.1.0")'
                )
                require(status == "OK", "oracle_id_failed")
        except Exception:
            self.close()
            raise

    def close(self):
        try:
            self.connection.logout()
        except Exception:
            self.connection.shutdown()

    def snapshot(self, epoch):
        # Some providers retain a selected-session flags snapshot even after a
        # repeated EXAMINE. A post-STORE oracle must authenticate a NEW connection.
        if self.examined:
            self.close()
            self.connect()
        self.examined = True
        status, _ = self.connection.select("INBOX", readonly=True)
        require(status == "OK", "oracle_examine_failed")
        _, validity = self.connection.response("UIDVALIDITY")
        require(
            validity and len(validity) == 1 and validity[0] == str(epoch).encode(),
            "oracle_epoch_changed",
        )
        status, data = self.connection.uid("SEARCH", None, "ALL")
        require(
            status == "OK" and len(data) == 1 and isinstance(data[0], bytes), "oracle_search_failed"
        )
        uids = data[0].split()
        require(all(re.fullmatch(rb"[1-9][0-9]*", uid) for uid in uids), "oracle_invalid_uid")
        require(len(uids) == len(set(uids)), "oracle_duplicate_uid")
        if not uids:
            return {}
        # This dedicated small-account trial deliberately avoids a broad FETCH.
        require(len(uids) <= 100, "oracle_small_account_limit")
        status, data = self.connection.uid("FETCH", b",".join(uids), "(UID FLAGS)")
        require(status == "OK", "oracle_flags_failed")
        flags = parse_flags(data)
        require(set(flags) == {int(uid) for uid in uids}, "oracle_flags_incomplete")
        return flags

    def body(self, uid):
        status, data = self.connection.uid("FETCH", str(uid), "(UID BODY.PEEK[])")
        require(status == "OK", "oracle_body_failed")
        literals = [item for item in data if isinstance(item, tuple)]
        require(len(literals) == 1 and len(literals[0]) == 2, "oracle_body_incomplete")
        header, raw = literals[0]
        match = re.search(rb"\bUID ([1-9][0-9]*)\b", header)
        length = re.search(rb"BODY\[\] \{([0-9]+)\}$", header)
        require(
            match and int(match[1]) == uid and length and int(length[1]) == len(raw),
            "oracle_body_identity",
        )
        return raw


def reading_trial(
    database,
    root,
    settings,
    password,
    report,
    *,
    get,
    click,
    fill,
    execute,
    wait,
    capture,
    oracle_factory=ReadOnlyOracle,
):
    facts = report["reading_seen"] = {
        "completed": False,
        "original_flags_restored": False,
        "gui_toggle_requests": 0,
        "independent_oracle_read_only": True,
    }

    def rows(sql, values=()):
        with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
            return db.execute(sql, values).fetchall()

    def visible_ids():
        return execute(
            'return [...document.querySelectorAll(".message-row")].map(e=>e.dataset.messageId)'
        )

    require(
        not rows(
            "SELECT 1 FROM operation_outbox WHERE status IN ('pending','in_flight','outcome_unknown')"
        ),
        "reading_existing_pending_operation",
    )
    candidates = rows(
        """SELECT e.id,e.uid,e.uidvalidity FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id
        WHERE e.active=1 AND m.account_id=? AND m.server_name='INBOX' AND e.body IS NULL
        AND NOT EXISTS (SELECT 1 FROM message_content c WHERE c.entry_id=e.id)
        ORDER BY e.internal_date DESC,e.id DESC""",
        (settings["account_id"],),
    )
    visible = wait(visible_ids, "reading_list_timeout")
    selected = next((row for row in candidates if row[0] in visible), None)
    require(selected, "reading_requires_visible_uncached_message")
    entry, uid, epoch = selected
    # IDs come from core; ensure they cannot alter a CSS selector.
    require(re.fullmatch(r"[a-zA-Z0-9_-]+", entry), "reading_invalid_local_id")
    selector = f'.message-row[data-message-id="{entry}"]'
    journal = root / "reading-recovery.json"
    require(
        not journal.exists()
        or json.loads(journal.read_text()).get("original_flags_restored") is True,
        "reading_previous_trial_needs_review",
    )
    oracle = oracle_factory(settings, password)
    original = None
    try:
        original = oracle.snapshot(epoch)
        require(uid in original, "reading_remote_message_missing")
        local_flags = json.loads(
            rows("SELECT flags FROM mailbox_entries WHERE id=?", (entry,))[0][0]
        )
        original_seen = b"\\seen" in original[uid]
        require(
            original_seen == any(flag.lower() == "\\seen" for flag in local_flags),
            "reading_local_flags_stale",
        )
        recovery = {
            "entry_id": entry,
            "uid": uid,
            "uidvalidity": epoch,
            "original_seen": original_seen,
            "original_flags_restored": False,
            "gui_toggle_requests": 0,
        }

        def save_recovery():
            temporary = journal.with_suffix(".tmp")
            # O_EXCL prevents reuse of a stale/symlink recovery temporary file.
            fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as output:
                json.dump(recovery, output)
                output.flush()
                os.fsync(output.fileno())
            os.replace(temporary, journal)

        save_recovery()
        opened_before = rows(
            "SELECT count(*) FROM interaction_events WHERE entry_id=? AND kind='opened'", (entry,)
        )[0][0]
        click(selector)

        def cached():
            found = rows(
                "SELECT c.raw_mime,e.body FROM message_content c JOIN mailbox_entries e ON e.id=c.entry_id WHERE e.id=?",
                (entry,),
            )
            return found[0] if found and found[0][1] else None

        raw, body = wait(cached, "reading_body_cache_timeout")
        wait(lambda: get("#reader-body") == body, "reading_render_timeout")
        require(raw == oracle.body(uid), "reading_mime_mismatch")
        require(oracle.snapshot(epoch) == original, "reading_peek_changed_flags")
        wait(
            lambda: (
                rows(
                    "SELECT count(*) FROM interaction_events WHERE entry_id=? AND kind='opened'",
                    (entry,),
                )[0][0]
                > opened_before
            ),
            "reading_opened_event_timeout",
        )
        facts.update(
            on_demand_cache_created=True,
            independent_raw_mime_matches=True,
            rendered_body_matches_cache=True,
            reading_preserved_all_flags=True,
            opened_event_recorded=True,
        )
        capture("reading-private.png")

        # Require a body-only FTS token, so matching a subject cannot pass this check.
        header = rows("SELECT subject,sender FROM mailbox_entries WHERE id=?", (entry,))[0]
        header_tokens = set(re.findall(r"[^\W_]+", " ".join(header).casefold()))
        search_sql = """SELECT e.id FROM entries_fts JOIN mailbox_entries e ON e.rowid=entries_fts.rowid
                        WHERE entries_fts MATCH ? AND e.active=1"""
        query = None
        for word in dict.fromkeys(re.findall(r"[^\W_]{4,64}", body)):
            if word.casefold() in header_tokens:
                continue
            candidate = '"' + word + '"'
            expected = rows(search_sql, (candidate,))
            headers_only = rows(search_sql, ("{subject sender} : " + candidate,))
            if entry in {row[0] for row in expected} and entry not in {
                row[0] for row in headers_only
            }:
                query = candidate
                break
        require(query, "reading_no_body_only_search_token")
        cache_before = rows(
            "SELECT entry_id,raw_mime,fetched_at FROM message_content ORDER BY entry_id"
        )
        negative = "heed_no_match_" + uuid.uuid4().hex
        fill("#search-input", negative)
        click("#search-form button")
        wait(
            lambda: not visible_ids() and "没有找到" in get("#list-message"),
            "reading_negative_search_timeout",
        )
        fill("#search-input", query)
        click("#search-form button")
        wait(
            lambda: set(visible_ids()) == {row[0] for row in expected},
            "reading_cached_search_timeout",
        )
        click(selector)
        wait(
            lambda: get("#reader-body") == body and get("#seen-button", "enabled"),
            "reading_cached_reopen_timeout",
        )
        require(
            rows("SELECT entry_id,raw_mime,fetched_at FROM message_content ORDER BY entry_id")
            == cache_before,
            "reading_search_changed_cache",
        )
        facts.update(
            body_only_cached_search_matches=True,
            negative_search_empty=True,
            cached_reopen_unchanged=True,
        )
        capture("search-private.png")
        fill("#search-input", "")
        click("#search-form button")
        wait(lambda: visible_ids() == visible, "reading_clear_search_timeout")
        facts["clear_search_restored_list"] = True

        changed = original
        for desired in (not original_seen, original_seen):
            require(
                oracle.snapshot(epoch)
                == (original if facts["gui_toggle_requests"] == 0 else changed),
                "reading_flags_changed_before_toggle",
            )
            wait(lambda: get("#seen-button", "enabled"), "reading_seen_button_timeout")
            require(
                get("#seen-button") == ("标为已读" if desired else "标为未读"),
                "reading_seen_button_stale",
            )
            watermark = rows("SELECT coalesce(max(rowid),0) FROM operation_outbox")[0][0]
            # Persist intent BEFORE submitting: a lost WebDriver reply must not be retried blindly.
            facts["gui_toggle_requests"] += 1
            recovery["gui_toggle_requests"] = facts["gui_toggle_requests"]
            save_recovery()
            click("#seen-button")

            def confirmed():
                operations = rows(
                    "SELECT entry_id,desired_state,status FROM operation_outbox WHERE rowid>?",
                    (watermark,),
                )
                require(len(operations) <= 1, "reading_multiple_operations")
                return operations == [(entry, "seen" if desired else "unseen", "remote_confirmed")]

            wait(confirmed, "reading_remote_confirmation_timeout", seconds=90)
            wait(
                lambda: (
                    "服务器已确认" in get("#operation-state") and get("#seen-button", "enabled")
                ),
                "reading_confirmation_ui_timeout",
            )
            changed = {key: set(flags) for key, flags in original.items()}
            if desired:
                changed[uid].add(b"\\seen")
            else:
                changed[uid].discard(b"\\seen")
            require(oracle.snapshot(epoch) == changed, "reading_remote_flags_mismatch")
            facts["confirmed_toggles"] = facts.get("confirmed_toggles", 0) + 1
            capture("seen-private.png" if desired else "unseen-private.png")
        facts.update(single_message_only=True, completed=True)
    finally:
        try:
            if original is not None:
                facts["original_flags_restored"] = oracle.snapshot(epoch) == original
                facts["recovery_review_required"] = (
                    not facts["original_flags_restored"] or not facts["completed"]
                )
                if "recovery" in locals():
                    recovery["original_flags_restored"] = (
                        facts["original_flags_restored"] and facts["completed"]
                    )
                    save_recovery()
        finally:
            oracle.close()


def restore_trial_seen(
    database, root, settings, password, report, *, get, click, wait, capture, **unused
):
    """Explicit recovery of one confirmed trial toggle, never an unknown retry."""
    journal = root / "reading-recovery.json"
    recovery = json.loads(journal.read_text())
    require(
        recovery.get("gui_toggle_requests") == 1 and not recovery.get("restore_requested"),
        "restore_requires_one_unrestored_trial_toggle",
    )
    entry, uid, epoch = recovery["entry_id"], recovery["uid"], recovery["uidvalidity"]
    require(re.fullmatch(r"[a-zA-Z0-9_-]+", entry), "restore_invalid_local_id")

    def rows(sql, values=()):
        with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
            return db.execute(sql, values).fetchall()

    require(
        not rows(
            "SELECT 1 FROM operation_outbox WHERE status IN ('pending','in_flight','outcome_unknown')"
        ),
        "restore_existing_pending_operation",
    )
    require(
        rows(
            """SELECT e.uid,e.uidvalidity FROM mailbox_entries e JOIN mailboxes m ON m.id=e.mailbox_id
        WHERE e.id=? AND e.active=1 AND m.account_id=? AND m.server_name='INBOX' """,
            (entry, settings["account_id"]),
        )
        == [(uid, epoch)],
        "restore_identity_changed",
    )
    desired = recovery["original_seen"]
    require(type(desired) is bool, "restore_invalid_original_seen")
    require(
        rows(
            "SELECT desired_state,status FROM operation_outbox WHERE entry_id=? ORDER BY rowid DESC LIMIT 1",
            (entry,),
        )
        == [("unseen" if desired else "seen", "remote_confirmed")],
        "restore_prior_not_confirmed",
    )
    facts = report["restore_seen"] = {"completed": False, "gui_toggle_requests": 0}
    with closing(ReadOnlyOracle(settings, password)) as oracle:
        before = oracle.snapshot(epoch)
        require(
            uid in before and (b"\\seen" in before[uid]) != desired,
            "restore_remote_not_changed_state",
        )
        click(f'.message-row[data-message-id="{entry}"]')
        wait(lambda: get("#seen-button", "enabled"), "restore_button_timeout")
        require(
            get("#seen-button") == ("标为已读" if desired else "标为未读"), "restore_button_stale"
        )
        watermark = rows("SELECT coalesce(max(rowid),0) FROM operation_outbox")[0][0]
        recovery["restore_requested"] = True
        # The existing private journal is fsynced before the sole GUI request.
        with journal.open("w") as output:
            json.dump(recovery, output)
            output.flush()
            os.fsync(output.fileno())
        facts["gui_toggle_requests"] = 1
        click("#seen-button")
        wait(
            lambda: (
                rows(
                    "SELECT entry_id,desired_state,status FROM operation_outbox WHERE rowid>?",
                    (watermark,),
                )
                == [(entry, "seen" if desired else "unseen", "remote_confirmed")]
            ),
            "restore_confirmation_timeout",
            seconds=90,
        )
        expected = {key: set(flags) for key, flags in before.items()}
        if desired:
            expected[uid].add(b"\\seen")
        else:
            expected[uid].discard(b"\\seen")
        require(oracle.snapshot(epoch) == expected, "restore_remote_flags_mismatch")
        wait(lambda: "服务器已确认" in get("#operation-state"), "restore_ui_timeout")
        facts.update(
            completed=True,
            original_seen_restored=True,
            other_flags_unchanged=True,
            fresh_connection_verified=True,
        )
        recovery["original_flags_restored"] = True
        with journal.open("w") as output:
            json.dump(recovery, output)
            output.flush()
            os.fsync(output.fileno())
        capture("restored-private.png")
