"""Offline FreePool supply comparison regressions."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "free_pool_ab.py"


def observation(slot, arm, exits):
    return dict(
        slot=slot,
        arm=arm,
        budget=10,
        attempts=8,
        duration_ms=100,
        target_ok=9,
        target_total=10,
        status="ok",
        nodes=[
            dict(
                node_id=f"node-{x}",
                exit_id=x,
                protocol="http",
                sources=["iplocate-all-uri"] if x == "new" else ["legacy"],
            )
            for x in exits
        ],
    )


class FreePoolABTest(unittest.TestCase):
    def run_report(self, rows):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory) / "observations.jsonl"
            data.write_text(
                "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
            )
            return subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(SCRIPT),
                    str(data),
                    "--interval-seconds",
                    "3600",
                ],
                capture_output=True,
                text=True,
                check=False,
            )

    def test_counts_added_lost_net_and_retained_without_exporting_identities(self):
        rows = [
            observation(slot, arm, exits)
            for slot in (0, 3600)
            for arm, exits in [("A", ["old"]), ("B", ["new"])]
        ]
        result = self.run_report(rows)
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["status"], "insufficient_evidence")
        self.assertEqual(report["protocols"]["http"]["median_net"], 0)
        self.assertEqual(report["protocols"]["http"]["median_added"], 1)
        self.assertEqual(report["protocols"]["http"]["median_lost"], 1)
        self.assertEqual(report["protocols"]["http"]["candidate_retained_nodes"], 1)
        self.assertNotIn("node-new", result.stdout)

    def test_missing_and_budget_mismatch_are_excluded(self):
        a = observation(0, "A", [])
        b = dict(observation(0, "B", []), budget=20)
        result = self.run_report([a, b, observation(3600, "A", [])])
        report = json.loads(result.stdout)
        self.assertEqual(report["excluded"], {"budget_mismatch": 1, "missing_arm": 1})
        self.assertIsNone(report["protocols"]["http"]["median_net"])

    def test_rejects_duplicate_arm_and_unknown_protocol(self):
        a = observation(0, "A", ["old"])
        self.assertNotEqual(self.run_report([a, a]).returncode, 0)
        a["nodes"][0]["protocol"] = "unknown"
        self.assertNotEqual(self.run_report([a]).returncode, 0)

    def test_target_rates_use_the_same_windows_and_weights(self) -> None:
        result = self.run_report(
            [
                dict(observation(0, "A", []), target_ok=1, target_total=1),
                dict(observation(0, "B", []), target_ok=99, target_total=100),
                dict(observation(3600, "A", []), target_ok=90, target_total=100),
                dict(observation(3600, "B", []), target_ok=0, target_total=1),
                dict(observation(7200, "A", []), target_ok=0, target_total=0),
                observation(7200, "B", []),
            ]
        )
        report = json.loads(result.stdout)
        self.assertEqual(report["target_paired_windows"], 2)
        self.assertGreater(report["target_rate_a"], report["target_rate_b"])

    def test_shared_treatment_exit_is_not_exclusive_supply(self) -> None:
        case = observation(0, "B", ["new"])
        case["nodes"].append(
            dict(
                node_id="legacy-node",
                exit_id="new",
                protocol="http",
                sources=["legacy"],
            )
        )
        report = json.loads(self.run_report([observation(0, "A", []), case]).stdout)
        self.assertEqual(report["protocols"]["http"]["candidate_contributing_days"], 0)
