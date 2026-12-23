#!/usr/bin/env python3
"""Relocated source CLI against a framed-RPC stub (not server evidence)."""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    args = parser.parse_args()
    args.artifacts.mkdir(parents=True, exist_ok=False)
    contract = json.loads((ROOT / "shared/sync-errors.json").read_text())
    cases = []
    with tempfile.TemporaryDirectory(prefix="heed-cli-contract-") as temp:
        root = Path(temp)
        (root / "scripts").mkdir()
        (root / "shared").mkdir()
        shutil.copyfile(ROOT / "scripts/heed-cli.py", root / "scripts/heed-cli.py")
        shutil.copyfile(ROOT / "shared/sync-errors.json", root / "shared/sync-errors.json")
        stub = root / "core-stub"
        stub.write_text("""#!/usr/bin/env python3
import json,struct,sys
assert len(sys.argv)==3 and sys.argv[1]=='serve', 'status must not supply config to core'
while header:=sys.stdin.buffer.read(4):
    request=json.loads(sys.stdin.buffer.read(struct.unpack('>I',header)[0]))
    assert request['method'] in ['hello','get_sync_status']
    result=({'protocol_version':1,'schema_version':7} if request['method']=='hello'
            else json.load(open(sys.argv[2])))
    data=json.dumps({'jsonrpc':'2.0','id':request['id'],'result':result}).encode()
    sys.stdout.buffer.write(struct.pack('>I',len(data))+data)
    sys.stdout.buffer.flush()
""")
        stub.chmod(0o700)
        database, config = root / "stub-status.json", root / "config.json"
        config.write_text(json.dumps({"account_id": "synthetic", "mailbox": "INBOX"}))
        states = [None]
        for phase in ["error", "interrupted", "running", "idle", "future"]:
            for code in [
                "imap_login_rejected",
                "imap_sync_failed",
                "process_interrupted",
                "future",
                "constructor",
                "__proto__",
                "",
                None,
            ]:
                states.append(
                    {"phase": phase, "error_code": code, "future_field": {"preserved": True}}
                )
            states.append({"phase": phase})  # An older status may omit error_code.
        for state in states:
            database.write_text(json.dumps(state))
            command = [
                "python3",
                str(root / "scripts/heed-cli.py"),
                "--core",
                str(stub),
                "--db",
                str(database),
                "--config",
                str(config),
                "status",
            ]
            outputs = []
            for options in [[], ["--explain"]]:
                result = subprocess.run(
                    command + options,
                    cwd=temp,
                    text=True,
                    capture_output=True,
                    env={**os.environ, "HEED_IMAP_PASSWORD": "unused-synthetic-password"},
                    timeout=10,
                )
                assert result.returncode == 0, result.stderr
                assert not result.stderr
                outputs.append(json.loads(result.stdout))
            expected = (
                contract["errors"].get(state.get("error_code"), contract["unknown"])
                if state and state["phase"] in ["error", "interrupted"]
                else None
            )
            assert outputs == [state, {"status": state, "meaning_version": 1, "meaning": expected}]
            cases.append({"status": state, "meaning": expected})
    report = {
        "rpc_stub": True,
        "real_account": False,
        "relocated_source_cli": True,
        "only_offline_serve_and_queries": True,
        "temporary_resources_cleaned": True,
        "cases": cases,
    }
    (args.artifacts / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"cases": len(cases), "passed": True}))


if __name__ == "__main__":
    main()
