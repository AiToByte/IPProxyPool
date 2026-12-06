"""Summarize the fixed four-window Linux CONNECT setup evidence to stdout."""

from __future__ import annotations

from fractions import Fraction
import json
from pathlib import Path
import statistics
import sys
from typing import NamedTuple

ORDER = ("2f768f2", "bf15d3c", "bf15d3c", "2f768f2")
WINDOW_SECONDS = 14
MAX_THROUGHPUT_DROP_PCT = 3
MAX_P99_INCREASE_PCT = 5


class EvidenceError(ValueError):
    """Saved benchmark data does not meet the capture contract."""


class Sample(NamedTuple):
    count: int
    p99_ms: Fraction


def read_sample(root: Path, index: int) -> Sample:
    path = root / f"{index}-setup.json"
    try:
        row = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise EvidenceError(f"{path.name}: cannot read JSON sample: {exc}") from exc
    if not isinstance(row, dict) or row.get("case") != "setup":
        raise EvidenceError(f"{path.name}: expected a CONNECT setup sample")
    if row.get("seconds") != WINDOW_SECONDS:
        raise EvidenceError(f"{path.name}: expected a {WINDOW_SECONDS}-second window")
    count = row.get("count")
    if type(count) is not int or count <= 0:
        raise EvidenceError(f"{path.name}: count must be a positive integer")
    throughput = positive_number(row.get("ops_s"), path, "ops_s")
    expected = Fraction(count, WINDOW_SECONDS)
    if abs(throughput - expected) > expected / 1_000_000:
        raise EvidenceError(f"{path.name}: ops_s does not match count/seconds")
    p99 = positive_number(row.get("p99_ms"), path, "p99_ms")
    if p99 > WINDOW_SECONDS * 1000:
        raise EvidenceError(f"{path.name}: p99_ms exceeds the sampling window")
    return Sample(count, p99)


def positive_number(value: object, path: Path, field: str) -> Fraction:
    if type(value) not in (int, float):
        raise EvidenceError(f"{path.name}: {field} must be a positive finite number")
    try:
        number = Fraction(str(value))
    except ValueError as exc:
        raise EvidenceError(f"{path.name}: {field} must be finite") from exc
    if number <= 0:
        raise EvidenceError(f"{path.name}: {field} must be positive")
    return number


def read_counter(path: Path) -> int | None:
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return None
    except (OSError, UnicodeError) as exc:
        raise EvidenceError(f"{path.name}: cannot read CPU evidence: {exc}") from exc
    counters = [fields for line in lines if (fields := line.split())[:1] == ["nr_throttled"]]
    if len(counters) != 1 or len(counters[0]) != 2:
        raise EvidenceError(f"{path.name}: expected exactly one two-field nr_throttled counter")
    try:
        value = int(counters[0][1])
    except ValueError as exc:
        raise EvidenceError(f"{path.name}: nr_throttled is not an integer") from exc
    if value < 0:
        raise EvidenceError(f"{path.name}: nr_throttled cannot be negative")
    return value


def read_throttle_delta(root: Path, index: int) -> int | None:
    before = read_counter(root / f"{index}-gateway.cpu-before")
    after = read_counter(root / f"{index}-gateway.cpu-after")
    if before is None or after is None:
        return None
    if after < before:
        raise EvidenceError(f"{index}-gateway.cpu-after: throttle counter decreased")
    return after - before


def compare(values: list[Fraction]) -> dict[str, Fraction]:
    baseline = statistics.median((values[0], values[3]))
    candidate = statistics.median((values[1], values[2]))
    return {
        "baseline": baseline,
        "candidate": candidate,
        "change_pct": (candidate / baseline - 1) * 100,
    }


def summarize(root: Path) -> dict[str, object]:
    rows = [read_sample(root, index) for index in range(1, 5)]
    throttled = [read_throttle_delta(root, index) for index in range(1, 5)]
    throughput = compare([Fraction(row.count, WINDOW_SECONDS) for row in rows])
    latency = compare([row.p99_ms for row in rows])
    if any(delta != 0 for delta in throttled):
        status = "insufficient_evidence"
    elif (
        throughput["change_pct"] < -MAX_THROUGHPUT_DROP_PCT
        or latency["change_pct"] > MAX_P99_INCREASE_PCT
    ):
        status = "outside_thresholds"
    else:
        status = "within_thresholds"
    return {
        "status": status,
        "revisions_in_order": ORDER,
        "successful_operations": sum(row.count for row in rows),
        "throughput": {key: float(value) for key, value in throughput.items()},
        "p99_ms": {key: float(value) for key, value in latency.items()},
        "gateway_throttled_deltas": throttled,
        "thresholds": {
            "maximum_throughput_drop_pct": MAX_THROUGHPUT_DROP_PCT,
            "maximum_p99_increase_pct": MAX_P99_INCREASE_PCT,
        },
    }


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if len(args) != 1:
        print(f"usage: {Path(sys.argv[0]).name} <four-window-evidence-directory>", file=sys.stderr)
        return 2
    try:
        report = summarize(Path(args[0]))
        rendered = json.dumps(report, indent=2, sort_keys=True, allow_nan=False)
    except (ValueError, OverflowError) as exc:
        print(f"[g5-evidence] invalid evidence: {exc}", file=sys.stderr)
        return 2
    print(rendered)
    return 0 if report["status"] == "within_thresholds" else 1


if __name__ == "__main__":
    raise SystemExit(main())
