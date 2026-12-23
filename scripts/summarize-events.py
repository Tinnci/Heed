#!/usr/bin/env python3
"""Validate one Heed v1 JSONL export and print counts without message identifiers.

Reads only the supplied file; never opens a profile, connects to IMAP, or modifies
events. Counts do not establish real-account provenance or milestone completion.
"""

import argparse
import hashlib
import json
import re
import sys
from collections import Counter
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path

KINDS = ("shown", "opened", "priority_up", "priority_down")
FIELDS = {"format_version", "sequence", "occurred_at", "entry_id", "kind"}
MAX_LINE_BYTES = 16 * 1024
EPOCH = datetime(1970, 1, 1, tzinfo=UTC)


class InvalidExport(ValueError):
    pass


def utc_offset(value):
    """A fixed offset works without an OS timezone database (including Windows)."""
    if not re.fullmatch(r"[+-][0-9]{2}:[0-9]{2}", value):
        raise argparse.ArgumentTypeError("use a fixed UTC offset such as +08:00")
    hours, minutes = int(value[1:3]), int(value[4:6])
    if hours > 14 or minutes > 59 or (hours == 14 and minutes):
        raise argparse.ArgumentTypeError("UTC offset must be within -14:00 to +14:00")
    total = (hours * 60 + minutes) * (-1 if value[0] == "-" else 1)
    return timezone(timedelta(minutes=total))


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise InvalidExport("duplicate JSON field")
        result[key] = value
    return result


def decode_event(raw, previous_sequence):
    try:
        event = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_object)
    except InvalidExport:
        raise
    except (ValueError, RecursionError) as error:
        raise InvalidExport("invalid UTF-8 JSON record") from error
    if not isinstance(event, dict) or set(event) != FIELDS:
        raise InvalidExport("expected exactly the five v1 event fields")
    if type(event["format_version"]) is not int or event["format_version"] != 1:
        raise InvalidExport("unsupported event format version")
    sequence = event["sequence"]
    if type(sequence) is not int or not 1 <= sequence <= 2**63 - 1:
        raise InvalidExport("sequence must be a positive signed 64-bit integer")
    if sequence <= previous_sequence:
        raise InvalidExport("sequences must strictly increase; do not combine full exports")
    if type(event["occurred_at"]) is not int:
        raise InvalidExport("occurred_at must be integer Unix milliseconds")
    if not isinstance(event["entry_id"], str) or not event["entry_id"].strip():
        raise InvalidExport("entry_id must be a nonempty string")
    if event["kind"] not in KINDS:
        raise InvalidExport("unsupported event kind")
    return event


def summarize(stream, offset):
    digest = hashlib.sha256()
    totals = Counter()
    dates = {}
    first_sequence = None
    previous_sequence = 0
    previous_time = None
    regressions = 0
    line = 0
    while True:
        raw = stream.readline(MAX_LINE_BYTES + 1)
        if not raw:
            break
        line += 1
        try:
            if len(raw) > MAX_LINE_BYTES:
                raise InvalidExport("record exceeds the 16 KiB line limit")
            event = decode_event(raw, previous_sequence)
            try:
                instant = EPOCH + timedelta(milliseconds=event["occurred_at"])
                day = instant.astimezone(offset).date().isoformat()
            except (ValueError, OverflowError) as error:
                raise InvalidExport(
                    "occurred_at is outside the supported calendar range"
                ) from error
        except InvalidExport as error:
            # Never echo raw JSON, IDs, extra field names or values into diagnostics.
            raise InvalidExport(f"line {line}: {error}") from error
        digest.update(raw)
        totals[event["kind"]] += 1
        dates.setdefault(day, Counter())[event["kind"]] += 1
        if first_sequence is None:
            first_sequence = event["sequence"]
        if previous_time is not None and event["occurred_at"] < previous_time:
            regressions += 1
        previous_time = event["occurred_at"]
        previous_sequence = event["sequence"]

    offset_text = EPOCH.astimezone(offset).strftime("%z")
    return {
        "summary_version": 1,
        "event_format_version": 1,
        "source_sha256": digest.hexdigest(),
        "utc_offset": offset_text[:3] + ":" + offset_text[3:],
        "records": line,
        "counts": {kind: totals[kind] for kind in KINDS},
        "first_sequence": first_sequence,
        "last_sequence": previous_sequence if line else None,
        "dates_with_events": len(dates),
        "dates_with_opened": sum(counts["opened"] > 0 for counts in dates.values()),
        "timestamp_regressions": regressions,
        "daily": [
            {"date": day, "counts": {kind: dates[day][kind] for kind in KINDS}}
            for day in sorted(dates)
        ],
        "provenance": "not_determined",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("export", type=Path, help="one completed UTF-8 JSONL export")
    parser.add_argument(
        "--utc-offset",
        type=utc_offset,
        default="+00:00",
        help="fixed daily grouping offset (default +00:00; e.g. +08:00)",
    )
    args = parser.parse_args()
    try:
        with args.export.open("rb") as stream:
            report = summarize(stream, args.utc_offset)
    except InvalidExport as error:
        print(f"Invalid event export: {error}", file=sys.stderr)
        return 1
    except OSError:
        print("Could not read event export file.", file=sys.stderr)
        return 1
    # Publish only after the entire input validates; a bad suffix emits no report.
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
