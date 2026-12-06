"""Exercise the saved four-window physical Linux benchmark contract."""

import json
from pathlib import Path
import subprocess
import sys

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "g5_setup_evidence.py"


@pytest.fixture
def evidence(tmp_path: Path) -> Path:
    for number, (ops, p99) in enumerate([(100, 4), (104, 3), (102, 4), (102, 6)], 1):
        sample = {"case": "setup", "seconds": 14, "count": ops * 14, "ops_s": ops, "p99_ms": p99}
        (tmp_path / f"{number}-setup.json").write_text(json.dumps(sample), encoding="utf-8")
        for moment in ("before", "after"):
            (tmp_path / f"{number}-gateway.cpu-{moment}").write_text(
                "usage_usec 100\nnr_throttled 2\n", encoding="utf-8"
            )
    return tmp_path


def summarize(evidence_dir: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), str(evidence_dir)],
        capture_output=True, text=True, check=False,
    )


def test_uses_true_medians_of_unpooled_abba_samples(evidence: Path) -> None:
    result = summarize(evidence)
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert report["successful_operations"] == 5712
    assert report["throughput"]["baseline"] == 101
    assert report["p99_ms"]["candidate"] == 3.5
    assert report["status"] == "within_thresholds"


def test_reports_throttling_as_insufficient_evidence(evidence: Path) -> None:
    (evidence / "3-gateway.cpu-after").write_text("nr_throttled 3\n", encoding="utf-8")
    result = summarize(evidence)
    assert result.returncode == 1, result.stderr
    report = json.loads(result.stdout)
    assert report["gateway_throttled_deltas"] == [0, 0, 1, 0]
    assert report["status"] == "insufficient_evidence"


def test_missing_cpu_evidence_retains_metrics_without_passing(evidence: Path) -> None:
    (evidence / "3-gateway.cpu-after").unlink()
    result = summarize(evidence)
    assert result.returncode == 1, result.stderr
    report = json.loads(result.stdout)
    assert report["status"] == "insufficient_evidence"
    assert report["throughput"]["baseline"] == 101
    assert report["gateway_throttled_deltas"] == [0, 0, None, 0]


@pytest.mark.parametrize("replacement", [
    b"nr_throttled 1\n", b"usage_usec 5\n", b"nr_throttled 2\nnr_throttled 2\n",
    b"nr_throttled 2\nnr_throttled 3 trailing\n", b"\xff",
])
def test_rejects_invalid_cpu_evidence(evidence: Path, replacement: bytes) -> None:
    counter = evidence / "3-gateway.cpu-after"
    counter.write_bytes(replacement)
    result = summarize(evidence)
    assert result.returncode == 2
    assert counter.name in result.stderr


def test_rejects_a_throughput_value_inconsistent_with_count(evidence: Path) -> None:
    sample_path = evidence / "1-setup.json"
    sample = json.loads(sample_path.read_text(encoding="utf-8"))
    sample_path.write_text(json.dumps({**sample, "count": 100}), encoding="utf-8")
    result = summarize(evidence)
    assert result.returncode == 2
    assert "1-setup.json" in result.stderr


@pytest.mark.parametrize(
    ("ops", "p99", "status"),
    [(97, 105, "within_thresholds"), (96, 105, "outside_thresholds"),
     (97, 105.001, "outside_thresholds")],
)
def test_release_thresholds_are_inclusive(
    evidence: Path, ops: int, p99: float, status: str
) -> None:
    for index in range(1, 5):
        rate, latency = (ops, p99) if index in (2, 3) else (100, 100)
        sample = {"case": "setup", "seconds": 14, "count": rate * 14,
                  "ops_s": rate, "p99_ms": latency}
        (evidence / f"{index}-setup.json").write_text(json.dumps(sample), encoding="utf-8")
    result = summarize(evidence)
    assert result.returncode == (0 if status == "within_thresholds" else 1)
    assert json.loads(result.stdout)["status"] == status


@pytest.mark.parametrize("changes", [{"seconds": 2, "count": 200},
                                      {"p99_ms": True}, {"p99_ms": 1e308}])
def test_rejects_noncomparable_samples(evidence: Path, changes: dict[str, object]) -> None:
    sample_path = evidence / "1-setup.json"
    sample = json.loads(sample_path.read_text(encoding="utf-8"))
    sample_path.write_text(json.dumps({**sample, **changes}), encoding="utf-8")
    result = summarize(evidence)
    assert result.returncode == 2
    assert sample_path.name in result.stderr


def test_rejects_non_utf8_sample(evidence: Path) -> None:
    sample_path = evidence / "1-setup.json"
    sample_path.write_bytes(b"\xff")
    result = summarize(evidence)
    assert result.returncode == 2
    assert sample_path.name in result.stderr
    assert "Traceback" not in result.stderr


def test_reports_valid_performance_beyond_threshold(evidence: Path) -> None:
    for index in (2, 3):
        sample_path = evidence / f"{index}-setup.json"
        sample = json.loads(sample_path.read_text(encoding="utf-8"))
        sample_path.write_text(json.dumps({**sample, "p99_ms": 6}), encoding="utf-8")
    result = summarize(evidence)
    assert result.returncode == 1
    assert json.loads(result.stdout)["status"] == "outside_thresholds"
