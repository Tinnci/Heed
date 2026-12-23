"""Bound the helper process; a timeout leaves input state unknown, never retries.

This module does not select a target or establish isolation. The future native
scenario must supply both and stop the entire scenario on any nonzero outcome.
"""

import json
import subprocess


def run_key(command, *, run=subprocess.run):
    try:
        result = run(command, capture_output=True, text=True, encoding="utf-8", timeout=10)
    except subprocess.TimeoutExpired:
        # run kills/waits for the child. It cannot recover an unknown insertion
        # count. Do not launch a speculative release helper.
        return {"passed": False, "state_known": False, "stage": "helper-timeout"}
    except OSError:
        return {"passed": False, "state_known": False, "stage": "helper-launch"}
    record = {
        "passed": False,
        "state_known": False,
        "stage": "helper-result",
        "exit_code": result.returncode,
        "stdout": result.stdout,
        "stderr": result.stderr,
    }
    try:
        body = json.loads(result.stdout)
        record["helper"] = body
        record["state_known"] = body.get("StateKnown") is True
        record["passed"] = (
            result.returncode == 0
            and body.get("Passed") is True
            and record["state_known"]
            and body.get("Stage") == "complete"
        )
    except ValueError, AttributeError:
        pass
    return record
