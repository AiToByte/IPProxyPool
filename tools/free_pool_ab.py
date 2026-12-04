"""Compare matched FreePool observations from a local JSONL file."""

from __future__ import annotations

import argparse
import json
import math
import re
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from statistics import mean, median

PROTOCOLS = ("http", "socks4", "socks5")
CANDIDATE = "iplocate-all-uri"
REQUIRED_SECONDS = 72 * 3600
MAX_INPUT_BYTES = 128 * 1024 * 1024
MAX_LINE_BYTES = 1024 * 1024
MAX_NUMBER = 2**53 - 1
LABEL = re.compile(r"[a-zA-Z0-9_.-]{1,128}")


@dataclass(frozen=True)
class Node:
    node_id: str
    exit_id: str | None
    protocol: str
    sources: frozenset[str]


@dataclass(frozen=True)
class Observation:
    budget: int
    attempts: int
    duration_ms: int
    target_ok: int
    target_total: int
    status: str
    nodes: tuple[Node, ...]


Pair = tuple[int, Observation, Observation]
Windows = dict[int, dict[str, Observation]]


def number(row: dict, key: str) -> int:
    value = row.get(key)
    if type(value) is not int or not 0 <= value <= MAX_NUMBER:
        raise ValueError(f"invalid {key}")
    return value


def label(value: object) -> str:
    if not isinstance(value, str) or not LABEL.fullmatch(value):
        raise ValueError("invalid identity or source label")
    return value


def parse_node(row: object) -> Node:
    if not isinstance(row, dict) or row.get("protocol") not in PROTOCOLS:
        raise ValueError("invalid node or protocol")
    sources = row.get("sources")
    if not isinstance(sources, list) or not 1 <= len(sources) <= 128:
        raise ValueError("invalid sources")
    exit_id = row["exit_id"]
    return Node(
        label(row.get("node_id")),
        None if exit_id is None else label(exit_id),
        row["protocol"],
        frozenset(map(label, sources)),
    )


def parse_row(row: object, interval: int) -> tuple[int, str, Observation]:
    if not isinstance(row, dict):
        raise ValueError("expected an object")
    slot = number(row, "slot")
    arm, status = row.get("arm"), row.get("status")
    if slot % interval or arm not in ("A", "B") or status not in ("ok", "degraded"):
        raise ValueError("invalid slot, arm or status")
    if not isinstance(row.get("nodes"), list):
        raise ValueError("expected a node list")
    nodes = tuple(map(parse_node, row["nodes"]))
    if len({(node.protocol, node.node_id) for node in nodes}) != len(nodes):
        raise ValueError("duplicate node in protocol")
    if arm == "A" and any(CANDIDATE in node.sources for node in nodes):
        raise ValueError("treatment source in control arm")
    result = Observation(
        *(
            number(row, key)
            for key in (
                "budget",
                "attempts",
                "duration_ms",
                "target_ok",
                "target_total",
            )
        ),
        status,
        nodes,
    )
    if (
        not result.budget
        or result.attempts > result.budget
        or result.target_ok > result.target_total
    ):
        raise ValueError("inconsistent budget or request counters")
    return slot, arm, result


def unique_object(items: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in items:
        if key in result:
            raise ValueError("duplicate JSON key")
        result[key] = value
    return result


def parse_file(path: Path, interval: int) -> Windows:
    windows: Windows = {}
    total = 0
    with path.open("rb") as stream:
        lines = iter(lambda: stream.readline(MAX_LINE_BYTES + 1), b"")
        for line_no, line in enumerate(lines, 1):
            total += len(line)
            if len(line) > MAX_LINE_BYTES or total > MAX_INPUT_BYTES:
                raise ValueError("input exceeds report size limit")
            if not line.strip():
                continue
            try:
                slot, arm, observation = parse_row(
                    json.loads(line, object_pairs_hook=unique_object), interval
                )
                arms = windows.setdefault(slot, {})
                if arm in arms:
                    raise ValueError("duplicate arm in slot")
                arms[arm] = observation
            except (KeyError, RecursionError, UnicodeError) as error:
                raise ValueError(f"line {line_no}: malformed observation") from error
            except ValueError as error:
                raise ValueError(f"line {line_no}: {error}") from error
    return windows


def pair_windows(windows: Windows) -> tuple[list[Pair], Counter[str]]:
    paired: list[Pair] = []
    excluded: Counter[str] = Counter()
    for slot, arms in sorted(windows.items()):
        a, b = arms.get("A"), arms.get("B")
        if a is None or b is None:
            excluded["missing_arm"] += 1
        elif a.status != "ok" or b.status != "ok":
            excluded["degraded"] += 1
        elif a.budget != b.budget:
            excluded["budget_mismatch"] += 1
        else:
            paired.append((slot, a, b))
    return paired, excluded


def percentile(values: list[int], fraction: float) -> int | None:
    return sorted(values)[math.ceil(len(values) * fraction) - 1] if values else None


def protocol_report(pairs: list[Pair], protocol: str, interval: int) -> dict:
    control, treatment, added, lost, net = [], [], [], [], []
    previous: set[str] = set()
    retained: set[str] = set()
    previous_slot = None
    contributing_days: set[int] = set()
    unknown_control = unknown_treatment = 0
    for slot, a, b in pairs:
        left = [node for node in a.nodes if node.protocol == protocol]
        right = [node for node in b.nodes if node.protocol == protocol]
        left_exits = {node.exit_id for node in left if node.exit_id is not None}
        right_exits = {node.exit_id for node in right if node.exit_id is not None}
        unknown_control += sum(node.exit_id is None for node in left)
        unknown_treatment += sum(node.exit_id is None for node in right)
        new_exits = right_exits - left_exits
        shared_exits = {node.exit_id for node in right if node.sources != {CANDIDATE}}
        exclusive = new_exits - shared_exits
        candidates = {
            node.node_id
            for node in right
            if node.exit_id in exclusive and node.sources == {CANDIDATE}
        }
        if candidates:
            contributing_days.add(slot // 86400)
        if previous_slot is not None and slot - previous_slot == interval:
            retained.update(previous & candidates)
        previous, previous_slot = candidates, slot
        control.append(len(left_exits))
        treatment.append(len(right_exits))
        added.append(len(new_exits))
        lost.append(len(left_exits - right_exits))
        net.append(len(right_exits) - len(left_exits))
    series = dict(control=control, treatment=treatment, added=added, lost=lost, net=net)
    return dict(
        **{
            f"median_{key}": median(values) if values else None
            for key, values in series.items()
        },
        p10_control=percentile(control, 0.10),
        p10_treatment=percentile(treatment, 0.10),
        unknown_exit_observations_a=unknown_control,
        unknown_exit_observations_b=unknown_treatment,
        candidate_contributing_days=len(contributing_days),
        candidate_retained_nodes=len(retained),
    )


def summarize(windows: Windows, interval: int) -> dict:
    pairs, excluded = pair_windows(windows)
    if windows:
        gaps = (max(windows) - min(windows)) // interval + 1 - len(windows)
        if gaps:
            excluded["missing_slot"] = gaps
    paired_seconds = len(pairs) * interval
    target_pairs = [(a, b) for _, a, b in pairs if a.target_total and b.target_total]
    complete = (
        paired_seconds >= REQUIRED_SECONDS
        and not excluded
        and len(target_pairs) == len(pairs)
    )
    summary = {"target_paired_windows": len(target_pairs)}
    for index, arm in enumerate(("a", "b"), 1):
        observations = [pair[index] for pair in pairs]
        target_rows = [pair[index - 1] for pair in target_pairs]
        summary[f"attempts_{arm}"] = sum(row.attempts for row in observations)
        summary[f"duration_p95_ms_{arm}"] = percentile(
            [row.duration_ms for row in observations], 0.95
        )
        summary[f"target_samples_{arm}"] = sum(row.target_total for row in target_rows)
        summary[f"target_rate_{arm}"] = (
            mean(row.target_ok / row.target_total for row in target_rows)
            if target_rows
            else None
        )
    return dict(
        status="ready_for_review" if complete else "insufficient_evidence",
        paired_windows=len(pairs),
        paired_seconds=paired_seconds,
        excluded=dict(excluded),
        **summary,
        protocols={
            protocol: protocol_report(pairs, protocol, interval)
            for protocol in PROTOCOLS
        },
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observations", type=Path)
    parser.add_argument("--interval-seconds", type=int, required=True)
    args = parser.parse_args()
    if not 1 <= args.interval_seconds <= 3600:
        parser.error("interval must be between 1 and 3600 seconds")
    try:
        report = summarize(
            parse_file(args.observations, args.interval_seconds), args.interval_seconds
        )
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(report, sort_keys=True, allow_nan=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
