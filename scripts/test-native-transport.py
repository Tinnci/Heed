#!/usr/bin/env python3
"""Run the opt-in native socket/TLS contract; every started run leaves report.json.

Fresh PEM fixtures are owned and removed by the runner. --certificates is
caller-owned input, validated before use and never deleted. No system trust edits.
"""

import argparse
import hashlib
import json
import os
import platform
import signal
import ssl
import subprocess
import sys
import tempfile
import time
import tomllib
from datetime import UTC, datetime
from pathlib import Path

from native_transport_fixtures import FixtureError, prepare, validate
from native_transport_peer import CASES, check_peers, observations, peers

ROOT = Path(__file__).resolve().parent.parent
BUILD_TIMEOUT = 600
TEST_TIMEOUT = 60
CASE_IDS = [f"{transport}/{fault}" for transport, fault in CASES]
CATEGORIES = {
    "None": "success",
    "Untrusted": "certificate_untrusted",
    "WrongHostname": "certificate_name",
    "MissingStartTls": "starttls_unavailable",
    "RejectedStartTls": "invalid_response",
}


def clean_environment():
    return {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("HEED_")
        and key not in ("SSL_CERT_FILE", "SSL_CERT_DIR", "SSLKEYLOGFILE")
    }


def run_process(command, *, timeout, env=None):
    """Bound a process and, on timeout, terminate only its owned process tree."""
    options = (
        {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
        if os.name == "nt"
        else {"start_new_session": True}
    )
    process = subprocess.Popen(
        command,
        cwd=ROOT,
        env=env or clean_environment(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        **options,
    )
    timed_out = False
    kill_exit = None
    failure = None
    stdout = stderr = b""
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            if os.name == "nt":
                killed = subprocess.run(
                    ["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
                    capture_output=True,
                    timeout=10,
                )
                kill_exit = killed.returncode
            else:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            stdout, stderr = process.communicate(timeout=10)
        except Exception as error:
            # A failed tree cleanup must never be reported as success. Still reap
            # the directly owned child where possible and retain partial output.
            failure = type(error).__name__
            kill_exit = -1
            process.kill()
            try:
                stdout, stderr = process.communicate(timeout=5)
            except subprocess.TimeoutExpired as partial:
                stdout, stderr = partial.stdout or b"", partial.stderr or b""
    return {
        "command": command,
        "pid": process.pid,
        "returncode": process.returncode,
        "timed_out": timed_out,
        "reaped": process.poll() is not None,
        "tree_termination_exit": kill_exit,
        "started": True,
        "cleanup_failure": failure,
        "stdout": stdout.decode("utf-8", errors="replace"),
        "stderr": stderr.decode("utf-8", errors="replace"),
    }


def record_process(report, artifacts, name, command, timeout, env=None):
    report["processes"][name] = {
        "command": command,
        "reaped": True,
        "tree_termination_exit": None,
        "returncode": None,
        "timed_out": False,
        "started": False,
    }
    result = run_process(command, timeout=timeout, env=env)
    for stream in ("stdout", "stderr"):
        (artifacts / f"{name}-{stream}.log").write_text(result[stream], encoding="utf-8")
    report["processes"][name] = {
        key: value for key, value in result.items() if key not in ("stdout", "stderr")
    }
    return result


def source_hashes():
    files = {
        ROOT / path
        for path in ("Cargo.toml", "Cargo.lock", "core/Cargo.toml", "desktop/src-tauri/Cargo.toml")
    }
    for directory in ("core/src", "core/tests", "vendor"):
        files.update(p for p in (ROOT / directory).rglob("*") if p.is_file())
    files.update(p for p in (ROOT / "scripts").glob("*transport*.py"))
    return {
        str(p.relative_to(ROOT)).replace("\\", "/"): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in sorted(files)
    }


def metadata(report, artifacts, source_record):
    for name, command in [("rustc", ["rustc", "-vV"]), ("cargo", ["cargo", "-V"])]:
        result = record_process(report, artifacts, name, command, 15)
        if result["returncode"] or result["timed_out"]:
            raise RuntimeError("tool_metadata_failed")
        report["tools"][name] = result["stdout"].strip()
    host = next(
        line.split(": ", 1)[1]
        for line in report["tools"]["rustc"].splitlines()
        if line.startswith("host: ")
    )
    report["rust_host"] = host
    if os.name == "nt" and not host.endswith("-windows-msvc"):
        raise RuntimeError("native_windows_msvc_required")
    report["locked_tls_versions"] = {
        p["name"]: p["version"]
        for p in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
        if p["name"] in ("native-tls", "schannel", "openssl", "openssl-sys")
    }
    report["source_before"] = source_hashes()
    if source_record:
        origin = json.loads(source_record.read_text(encoding="utf-8"))
        if origin["inputs"] != report["source_before"]:
            raise RuntimeError("snapshot_source_mismatch")
        report["source_origin"] = origin
    else:
        head = run_process(["git", "rev-parse", "HEAD"], timeout=10)
        diff = run_process(
            ["git", "diff", "--binary", "HEAD", "--", *report["source_before"]], timeout=10
        )
        if head["returncode"] or diff["returncode"]:
            raise RuntimeError("snapshot_requires_source_record")
        report["source_origin"] = {
            "head": head["stdout"].strip(),
            "diff": diff["stdout"],
            "note": "Untracked inputs are covered by source_before hashes.",
        }


def build_binary(report, artifacts):
    command = [
        "cargo",
        "test",
        "--locked",
        "-p",
        "heed-core",
        "--lib",
        "--no-run",
        "--message-format=json",
    ]
    build = record_process(report, artifacts, "build", command, BUILD_TIMEOUT)
    if build["returncode"] or build["timed_out"]:
        raise RuntimeError("build_failed")
    targets = [
        item["executable"]
        for line in build["stdout"].splitlines()
        if (item := json.loads(line)).get("reason") == "compiler-artifact"
        and item.get("executable")
        and item["target"]["name"] == "heed_core"
        and item["profile"]["test"]
    ]
    if len(targets) != 1:
        raise RuntimeError("expected_one_test_executable")
    return Path(targets[0])


def test_command(binary):
    return [
        str(binary),
        "imap_transport::socket_tests::native_socket_tls_contract",
        "--exact",
        "--ignored",
        "--nocapture",
    ]


def parse_cases(output, cases=None):
    cases = [] if cases is None else cases
    for line in output.splitlines():
        if not line.startswith("transport_result="):
            continue
        case = json.loads(line.removeprefix("transport_result="))
        if case["case"] not in CASE_IDS or case["case"] in [c["case"] for c in cases]:
            raise ValueError("unexpected_or_duplicate_case")
        expected = CATEGORIES.get(case["case"].split("/")[1], "timeout")
        if case["expected_category"] != expected or not isinstance(case["passed"], bool):
            raise ValueError("invalid_case_diagnostic")
        if case["passed"] and (
            case["category"] != expected
            or (expected == "timeout" and not 500 <= case["elapsed_ms"] < 5000)
        ):
            raise ValueError("false_case_success")
        cases.append(case)
    return cases


def execute(artifacts, certificates=None, openssl="openssl", source_record=None):
    started = time.monotonic()
    report = {
        "format_version": 2,
        "started_utc": datetime.now(UTC).isoformat(),
        "platform": platform.platform(),
        "native_windows": os.name == "nt",
        "tools": {"python": sys.version, "peer_openssl": ssl.OPENSSL_VERSION},
        "processes": {},
        "passed": False,
        "failure_stage": None,
        "cases": [],
        "peer_observations": [],
        "peer_contract_passed": False,
        "expected_cases": CASE_IDS,
        "completed_cases": [],
        "unfinished_cases": CASE_IDS.copy(),
        "cleanup": {
            "caller_fixtures_preserved": certificates is not None,
            "owned_fixtures_removed": None,
            "peers_stopped": True,
            "children_reaped": True,
            "errors": [],
        },
        "trust_scope": {
            "system_trust_modified": False,
            "server_private_keys_imported_to_windows": False,
            "basis": "reviewed process-local connector and Python PEM peer code paths; not a system-wide audit",
        },
        "real_account": False,
        "packaged_gui_tested": False,
    }
    stage = "metadata"
    temporary = None
    servers = []
    test_output = ""
    try:
        metadata(report, artifacts, source_record)
        stage = "fixture_prepare"
        if certificates is None:
            temporary = tempfile.TemporaryDirectory(prefix="heed-native-transport-")
            certificates = Path(temporary.name) / "certificates"
            prepare(certificates, openssl)
        stage = "fixture_validate"
        report["fixtures"] = validate(certificates)
        report["ca_sha256"] = report["fixtures"]["ca_sha256"]
        stage = "build"
        binary = build_binary(report, artifacts)
        report["test_binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
        env = clean_environment()
        env.update(
            HEED_TRANSPORT_TEST_OPT_IN="1", HEED_TRANSPORT_TEST_CERTIFICATES=str(certificates)
        )
        stage = "peer_start"
        with peers(certificates) as servers:
            env["HEED_TRANSPORT_TEST_CASES"] = json.dumps(
                [
                    {"transport": s.transport, "fault": s.fault, "port": s.server_address[1]}
                    for s in servers
                ]
            )
            stage = "test"
            result = record_process(
                report, artifacts, "test", test_command(binary), TEST_TIMEOUT, env
            )
            test_output = result["stdout"]
        report["binary_unchanged"] = (
            hashlib.sha256(binary.read_bytes()).hexdigest() == report["test_binary_sha256"]
        )
        if result["timed_out"]:
            stage = "test_timeout"
            raise RuntimeError("test_timeout")
        if result["returncode"]:
            stage = "test_exit"
            raise RuntimeError("test_nonzero_exit")
        stage = "test_output"
        cases = parse_cases(test_output)
        if [c["case"] for c in cases] != CASE_IDS or not all(c["passed"] for c in cases):
            raise RuntimeError("incomplete_or_failed_cases")
        stage = "peer_contract"
        check_peers(servers)
        report["peer_contract_passed"] = True
        if not report["binary_unchanged"]:
            raise RuntimeError("test_binary_changed")
        report["passed"] = True
    except Exception as error:
        report["failure_stage"] = stage
        report["failure_type"] = type(error).__name__
        if isinstance(error, FixtureError):
            report["failure_diagnostic"] = error.diagnostic
        if isinstance(error, (subprocess.CalledProcessError, subprocess.TimeoutExpired)):
            # subprocess.run has already waited for (or killed/waited for) its
            # child. Its exceptions do not expose full process-tree metadata;
            # keep these diagnostics separate from record_process results.
            report["failed_subprocess"] = {
                "command": error.cmd,
                "returncode": getattr(error, "returncode", None),
                "timed_out": isinstance(error, subprocess.TimeoutExpired),
                "timeout_seconds": getattr(error, "timeout", None),
            }
        # Exception text from arbitrary caller fixtures is not needed in evidence.
        (artifacts / "failure.log").write_text(
            f"{stage}: {type(error).__name__}\n", encoding="utf-8"
        )
        for stream in ("stdout", "stderr"):
            output = getattr(error, stream, None)
            if output:
                (artifacts / f"failure-{stream}.log").write_text(
                    output.decode("utf-8", errors="replace")
                    if isinstance(output, bytes)
                    else output,
                    encoding="utf-8",
                )
    finally:
        report["peer_observations"] = observations(servers)
        report["cleanup"]["peers_stopped"] = all(s.cleaned for s in servers)
        if temporary is not None:
            owned = Path(temporary.name)
            try:
                temporary.cleanup()
                report["cleanup"]["owned_fixtures_removed"] = not owned.exists()
            except Exception as error:
                report["cleanup"]["errors"].append("fixtures:" + type(error).__name__)
        report["cleanup"]["children_reaped"] = all(
            p["reaped"] and p["tree_termination_exit"] in (None, 0)
            for p in report["processes"].values()
        )
        if not test_output and (artifacts / "test-stdout.log").exists():
            test_output = (artifacts / "test-stdout.log").read_text(encoding="utf-8")
        try:
            parse_cases(test_output, report["cases"])
        except ValueError, KeyError, TypeError:
            report["passed"] = False
            report["failure_stage"] = report["failure_stage"] or "test_output"
        report["completed_cases"] = [c["case"] for c in report["cases"]]
        report["unfinished_cases"] = [c for c in CASE_IDS if c not in report["completed_cases"]]
        for case in report["cases"]:
            peer = next((p for p in servers if f"{p.transport}/{p.fault}" == case["case"]), None)
            case["client_passed"] = case["passed"]
            case["peer_passed"] = False
            if peer:
                try:
                    check_peers([peer])
                    case["peer_passed"] = True
                except AssertionError:
                    pass
                observed = observations([peer])[0]
                case["expected_stage"] = observed["expected_stage"]
                case["actual_stages"] = observed["actual_stages"]
            case["passed"] = case["client_passed"] and case["peer_passed"]
        report["passed_cases"] = sum(c["passed"] for c in report["cases"])
        try:
            report["source_after"] = source_hashes()
            report["source_unchanged"] = report.get("source_before") == report["source_after"]
            if not report["source_unchanged"]:
                report["passed"] = False
                report["failure_stage"] = report["failure_stage"] or "source_changed"
        except Exception as error:
            report["cleanup"]["errors"].append("source_postcheck:" + type(error).__name__)
        cleanup = report["cleanup"]
        if (
            cleanup["errors"]
            or not cleanup["peers_stopped"]
            or not cleanup["children_reaped"]
            or cleanup["owned_fixtures_removed"] is False
        ):
            report["passed"] = False
            report["failure_stage"] = report["failure_stage"] or "cleanup"
        report["seconds"] = round(time.monotonic() - started, 3)
        (artifacts / "report.json").write_text(
            json.dumps(report, indent=2) + "\n", encoding="utf-8"
        )
        print(test_output, end="")
        print(json.dumps(report), flush=True)
    return 0 if report["passed"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--openssl", default="openssl")
    parser.add_argument(
        "--prepare-only",
        type=Path,
        help="create fresh caller-owned fixtures at a new path and exit",
    )
    parser.add_argument(
        "--certificates",
        type=Path,
        help="validate and use caller-owned fixtures, never delete them",
    )
    parser.add_argument(
        "--source-record",
        type=Path,
        help="snapshot origin JSON with head/diff/inputs when no Git checkout exists",
    )
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()
    if args.prepare_only:
        if args.certificates or args.artifacts or args.source_record:
            parser.error("--prepare-only cannot be combined with run options")
        prepare(args.prepare_only.resolve(), args.openssl)
        print("Disposable TLS fixtures generated; caller owns cleanup; no system trust changes.")
        return 0
    if args.artifacts is None:
        parser.error("--artifacts is required")
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    return execute(
        artifacts,
        args.certificates.resolve() if args.certificates else None,
        args.openssl,
        args.source_record,
    )


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    raise SystemExit(main())
