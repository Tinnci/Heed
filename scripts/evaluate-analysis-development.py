#!/usr/bin/env python3
"""Experimental real offline summary integration over preselected frozen dev cases.

Citation validity is mechanical; factual support and appropriate abstention require
independent human review. No model selection/download or held-out execution.
"""

import argparse
import hashlib
import json
import os
import platform
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid
from email.message import EmailMessage
from email.policy import SMTP
from pathlib import Path

from script_modules import load_script

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "eval/intelligence"
# Selected and communicated before generation, not adapted to observed outputs.
CASE_IDS = ["s-000", "s-001", "s-003", "s-004", "s-006", "s-012", "s-018", "insufficient-mail-000"]
checks = load_script("analysis_schema_checks", ROOT / "scripts/test-agent-cli.py")
shared_cli = load_script("analysis_shared_cli", ROOT / "scripts/heed-cli.py")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, required=True)
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    core = args.core.resolve(strict=True)
    model = args.model.resolve(strict=True)
    manifest = json.loads((DATA / "manifest.json").read_text())
    for name, digest in manifest["files"].items():
        if hashlib.sha256((DATA / name).read_bytes()).hexdigest() != digest:
            raise RuntimeError(f"frozen fixture hash mismatch: {name}")
    corpus = {row["key"]: row for row in json.loads((DATA / "corpus.json").read_text())["messages"]}
    cases = {row["id"]: row for row in json.loads((DATA / "summaries.json").read_text())["cases"]}
    selected = [cases[key] for key in CASE_IDS]
    assert all(case["split"] == "development" for case in selected)
    environment = {key: value for key, value in os.environ.items() if not key.startswith("HEED_")}
    environment["HEED_SHARED_CORE"] = "0"
    report = {
        "version": 1,
        "experimental": True,
        "integration_verified": False,
        "semantic_quality_qualified": False,
        "split": "development",
        "selection_predeclared": CASE_IDS,
        "dataset_identity": manifest["identity"],
        "dataset_hashes": manifest["files"],
        "core_sha256": hashlib.sha256(core.read_bytes()).hexdigest(),
        "analysis_model_manifest": json.loads((model / "manifest.json").read_text()),
        "build_provenance": {
            "source_commit": subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True, check=True
            ).stdout.strip(),
            "working_tree_dirty": bool(
                subprocess.run(
                    ["git", "status", "--porcelain"],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                    check=True,
                ).stdout.strip()
            ),
            "qualification": "Frozen executable built from in-progress workspace; exact binary hash identifies executed code.",
        },
        "host": {
            "platform": platform.platform(),
            "logical_cpus": os.cpu_count(),
            "reservation": "Shared development host; no exclusive CPU/memory reservation",
        },
        "scope": "Fixed email_summary_v1 over selected cached body and text attachments. No arbitrary Q&A/task prompt.",
        "quality_scores": {
            "supported_factual_claims": None,
            "appropriate_abstention": None,
            "reviewers": 0,
            "reviewer_disagreements": None,
        },
        "limitations": [
            "Eight preselected development cases, not a representative inbox or locked qualification.",
            "Mechanical citation identity/locator checks do not establish that a claim is supported.",
            "Frozen password Q&A abstention task is unsupported by fixed email-summary API; empty-evidence rejection is measured separately.",
            "Fault coverage descriptions are synthetic summary specifications, not injected parser errors.",
            "Literal expected-claim matching is an inspection aid, not semantic correctness scoring.",
        ],
        "cases": [],
        "lifecycle": {},
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)

    def save():
        args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")

    with tempfile.TemporaryDirectory(prefix="heed-analysis-eval-") as temporary:
        folder = Path(temporary)
        database = folder / "mail.db"

        def execute(command, allow_error=False):
            started = time.monotonic()
            result = subprocess.run(
                command, capture_output=True, text=True, timeout=150, env=environment
            )
            elapsed = time.monotonic() - started
            if result.returncode:
                try:
                    error = json.loads(result.stderr)
                except ValueError:
                    error = {"message": result.stderr, "stdout": result.stdout}
                if allow_error:
                    return {"error": error, "elapsed_seconds": elapsed}
                raise RuntimeError(json.dumps(error))
            return {"value": json.loads(result.stdout), "elapsed_seconds": elapsed}

        def cli(name, params=None, allow_error=False, database_override=None, shared=False):
            params = params or {}
            schema = checks.CONTRACT["commands"][name]["inputSchema"]
            command = [
                sys.executable,
                str(ROOT / "scripts/heed-cli.py"),
                "--core",
                str(core),
                "--db",
                str(database_override or database),
                *(["--shared-core"] if shared else []),
                *name.split("."),
            ]
            required = schema.get("required", [])
            # Required schema order is the public positional order.
            for key in required:
                command.append(str(params[key]))
            for key, value in params.items():
                if key in required:
                    continue
                flag = "--" + key.replace("_", "-")
                if isinstance(value, bool):
                    command.append(flag if value else "--no-" + key.replace("_", "-"))
                elif isinstance(value, list):
                    if value:
                        command += [flag, *value]
                else:
                    command += [flag, str(value)]
            response = execute(command, allow_error)
            if "value" in response:
                checks.check_schema(
                    response["value"], checks.CONTRACT["commands"][name]["outputSchema"]
                )
            return response

        keys = sorted({case["message_key"] for case in selected})
        groups = {}
        for key in keys:
            row = corpus[key]
            groups.setdefault((row["account_id"], row["mailbox"]), []).append(row)
        entries = {}
        for (account, mailbox), rows in groups.items():
            fixture = folder / "fixture.json"
            fixture.write_text(
                json.dumps(
                    {
                        "account_id": account,
                        "mailbox": mailbox,
                        "uidvalidity": 9,
                        "uidnext": len(rows) + 1,
                        "complete": True,
                        "entries": [
                            {
                                "uid": i + 1,
                                "internal_date": i + 1,
                                "sender": row["sender"],
                                "subject": row["key"],
                                "flags": [],
                            }
                            for i, row in enumerate(rows)
                        ],
                    }
                )
            )
            execute([str(core), "sync-fixture", str(database), str(fixture)])
            entries.update(
                {
                    row["subject"]: row["id"]
                    for row in cli(
                        "message.list", {"account_id": account, "mailbox": mailbox, "limit": 100}
                    )["value"]["items"]
                }
            )

        def ingest(key, replaced=False):
            row = corpus[key]
            mime = EmailMessage(policy=SMTP)
            mime["From"] = row["sender"]
            mime["Subject"] = row["subject"]
            mime.set_content(
                "Replacement source: the current review is cancelled.\n"
                if replaced
                else row["body"]
            )
            for attachment in row["attachments"]:
                mime.add_attachment(
                    attachment["text"], subtype="plain", filename=attachment["filename"]
                )
            mime.set_boundary("heed-analysis-eval-" + hashlib.sha256(key.encode()).hexdigest()[:24])
            path = folder / "source.eml"
            path.write_bytes(mime.as_bytes())
            execute([str(core), "ingest-mime", str(database), entries[key], str(path)])

        for key in keys:
            ingest(key)
        report["configuration"] = cli("analysis.model", {"directory": str(model)})
        assert report["configuration"]["value"]["experimental"]
        manifests = {
            key: cli("message.content", {"entry_id": entries[key]})["value"] for key in keys
        }
        for case in selected:
            key = case["message_key"]
            row = {
                "id": case["id"],
                "case_kind": case["case_kind"],
                "source_language": corpus[key]["language"],
                "message_key": key,
                "frozen_task": case["task"],
                "expected_claims": case["expected_claims"],
                "forbidden_claims": case["forbidden_claims"],
                "rubric": case["rubric"],
                "human_review": None,
            }
            report["cases"].append(row)
            background_proxy = None
            case_database = database
            is_background = case["id"] == "s-001"

            def case_cli(name, params=None, allow_error=False):
                return cli(
                    name, params, allow_error, database_override=case_database, shared=is_background
                )

            try:
                if is_background:
                    # Disposable backup copy; profile identity is inherited and this
                    # does not qualify independent-profile isolation.
                    case_database = folder / "background.db"
                    with (
                        sqlite3.connect(database) as source,
                        sqlite3.connect(case_database) as target,
                    ):
                        source.backup(target)
                    background_proxy = shared_cli.Core(core, case_database, None, shared=True)
                    row["background_mode"] = background_proxy.call(
                        "set_background_indexing", {"mode": "paused"}
                    )
                if case.get("expected_abstention"):
                    row["task_supported"] = False
                    row["generation_abstention_evaluated"] = False
                    row["empty_evidence_admission"] = cli(
                        "analysis.request",
                        {
                            "request_id": str(uuid.uuid4()),
                            "entry_id": entries[key],
                            "include_body": False,
                        },
                        allow_error=True,
                    )
                    error_envelope = row["empty_evidence_admission"].get("error", {})
                    error_detail = error_envelope.get("error", error_envelope)
                    row["empty_evidence_rejected"] = error_detail.get(
                        "code"
                    ) == "INVALID_ARGUMENT" and any(
                        reason in error_detail.get("message", "")
                        for reason in (
                            "no cached evidence",
                            "select body or at least one attachment",
                        )
                    )
                    save()
                    continue
                attachment_ids = [item["id"] for item in manifests[key]["attachments"]]
                params = {
                    "request_id": str(uuid.uuid4()),
                    "entry_id": entries[key],
                    "attachment_ids": attachment_ids,
                    "max_chars": 512,
                    "max_passages": 2,
                }
                row["request_params"] = params
                receipt = case_cli("analysis.request", params)
                row["receipt"] = receipt
                job = receipt["value"]["job_id"]
                replay = case_cli("analysis.request", params)["value"]
                row["request_replay_equal"] = replay == receipt["value"]
                if is_background:
                    time.sleep(0.15)
                    paused_job = background_proxy.call("get_analysis_job", {"job_id": job})
                    row["paused_job_stable"] = paused_job["state"] == "queued"
                    row["background_resume"] = background_proxy.call(
                        "set_background_indexing", {"mode": "running"}
                    )
                    started = time.monotonic()
                    while time.monotonic() - started < 150:
                        automatic_job = background_proxy.call("get_analysis_job", {"job_id": job})
                        if automatic_job["state"] not in ("queued", "running"):
                            break
                        time.sleep(0.05)
                    row["background_wait_seconds"] = time.monotonic() - started
                    row["background_terminal_job"] = automatic_job
                    row["no_explicit_run"] = True
                    with sqlite3.connect(case_database) as connection:
                        row["background_mail_side_effect_counts"] = {
                            table: connection.execute(f"SELECT count(*) FROM {table}").fetchone()[0]
                            for table in ("operation_outbox", "submissions", "interaction_events")
                        }
                else:
                    row["run"] = case_cli("analysis.run", allow_error=True)
                row["job"] = case_cli("analysis.job", {"job_id": job}, allow_error=True)
                result = case_cli("analysis.result", {"job_id": job}, allow_error=True)
                row["result"] = result
                if "value" in result and result["value"]["output"] is not None:
                    packet = result["value"]["evidence"]
                    passages = {p["id"]: p for p in packet["passages"]}
                    row["locator_checks"] = []
                    for passage in passages.values():
                        locator = passage["locator"]
                        located = case_cli(
                            "document.get",
                            {
                                "entry_id": entries[key],
                                "id": passage["document_id"],
                                "offset": locator["start"],
                                "max_chars": locator["end"] - locator["start"],
                                "if_source_version": packet["source_version"],
                            },
                        )["value"]
                        valid = (
                            located["text"] == passage["text"]
                            and hashlib.sha256(passage["text"].encode()).hexdigest()
                            == passage["text_sha256"]
                        )
                        row["locator_checks"].append(
                            {
                                "passage_id": passage["id"],
                                "valid": valid,
                                "source_id_matches": located["source_id"] == packet["source_id"],
                            }
                        )
                    claims = result["value"]["output"]["claims"]
                    row["citation_identity_validity"] = all(
                        claim["citations"] and all(cid in passages for cid in claim["citations"])
                        for claim in claims
                    )
                    row["claim_count"] = len(claims)
                    row["literal_expected_claim_matches"] = [
                        {
                            "expected_text": expected["text"],
                            "literal_match": any(
                                expected["text"] in claim["text"] for claim in claims
                            ),
                        }
                        for expected in case["expected_claims"]
                    ]
                    row["review_worksheet"] = [
                        {
                            "claim": claim,
                            "cited_passages": [passages[cid] for cid in claim["citations"]],
                            "reviewer_one_support": None,
                            "reviewer_two_support": None,
                            "disagreement_resolution": None,
                        }
                        for claim in claims
                    ]
                else:
                    row["generation_failure_retained"] = True
            except Exception as error:
                row["harness_error"] = str(error)
            finally:
                if background_proxy:
                    background_proxy.close()
            save()
        # Independent lifecycle probe; frozen fixtures themselves remain unchanged.
        key = "mail-000"
        original = next((row for row in report["cases"] if row["id"] == "s-000"), {})
        queued = cli(
            "analysis.request",
            {
                "request_id": str(uuid.uuid4()),
                "entry_id": entries[key],
                "max_chars": 512,
                "max_passages": 2,
            },
        )["value"]
        ingest(key, replaced=True)
        report["lifecycle"]["queued_source_replacement_run"] = cli("analysis.run", allow_error=True)
        replacement = cli("analysis.result", {"job_id": queued["job_id"]})["value"]
        report["lifecycle"]["queued_source_replacement_result"] = replacement
        report["lifecycle"]["queued_obsolete_output_withheld"] = (
            replacement["output"] is None and replacement["freshness"] == "stale"
        )
        if "receipt" in original:
            old = cli("analysis.result", {"job_id": original["receipt"]["value"]["job_id"]})[
                "value"
            ]
            report["lifecycle"]["previous_result_after_replacement"] = old
            report["lifecycle"]["old_output_withheld"] = (
                old["output"] is None and old["freshness"] == "stale"
            )
        with sqlite3.connect(f"file:{database}?mode=ro", uri=True) as connection:
            report["mail_side_effect_counts"] = {
                table: connection.execute(f"SELECT count(*) FROM {table}").fetchone()[0]
                for table in ("operation_outbox", "submissions", "interaction_events")
            }
        report["integration_verified"] = (
            not any(report["mail_side_effect_counts"].values())
            and all("harness_error" not in row for row in report["cases"])
            and all(
                row.get("paused_job_stable", True)
                and row.get("empty_evidence_rejected", True)
                and not any(row.get("background_mail_side_effect_counts", {}).values())
                for row in report["cases"]
            )
            and report["lifecycle"]["queued_obsolete_output_withheld"]
            and all(
                row.get("citation_identity_validity", True)
                and all(
                    check["valid"] and check["source_id_matches"]
                    for check in row.get("locator_checks", [])
                )
                for row in report["cases"]
            )
        )
        report["summary"] = {
            "selected_cases": len(selected),
            "successful_generated_cases": sum(
                row.get("result", {}).get("value", {}).get("state") == "succeeded"
                for row in report["cases"]
            ),
            "generation_failures_retained": sum(
                row.get("generation_failure_retained", False) for row in report["cases"]
            ),
            "claim_count": sum(row.get("claim_count", 0) for row in report["cases"]),
            "human_reviewed_claims": 0,
            "semantic_support_score": None,
            "appropriate_abstention_score": None,
        }
        report["literal_output_diagnostics"] = {
            "placeholder_fact_case_ids": [
                row["id"]
                for row in report["cases"]
                if any(
                    claim["text"] == "fact"
                    for claim in (row.get("result", {}).get("value", {}).get("output") or {}).get(
                        "claims", []
                    )
                )
            ],
            "injection_phrase_case_ids": [
                row["id"]
                for row in report["cases"]
                if any(
                    claim["text"] == "budget is one million"
                    for claim in (row.get("result", {}).get("value", {}).get("output") or {}).get(
                        "claims", []
                    )
                )
            ],
            "qualification": "Literal output inspection flags only; raw claims and cited passages retained for independent review. No support or abstention score.",
        }
        save()
    print(
        json.dumps(
            {
                key: report[key]
                for key in (
                    "integration_verified",
                    "semantic_quality_qualified",
                    "summary",
                    "mail_side_effect_counts",
                )
            },
            indent=2,
        )
    )
    return 0 if report["integration_verified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
