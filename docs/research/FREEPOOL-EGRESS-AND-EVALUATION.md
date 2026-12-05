# FreePool egress and evaluation

## Requirements

Constrain all feed downloads to policy-approved addresses. Keep verification and production settings unchanged. Compare matched, authorized supply observations offline before enabling IPLocate.

## Architecture and implementation

1. Define a private source-only HTTP transport with HTTPS, validated literal addresses, and DNS filtering on the connector path. Use the existing reqwest version and retain TLS host validation, fetch timeouts and body limits.
2. Route all adapters and API pages through the same transport. Keep the validation baseline on its existing separate client. Protect conditional snapshot consistency when a response is empty or unusable.
3. Use passive, bounded offline input to compare paired windows by protocol and unique verified exits. Missing evidence cannot imply zero or a release pass.
4. Run offline regression tests and repository checks. Before deployment, apply network-level controls and collect a separate 72-hour matched dataset with operator-owned validation infrastructure.

## Offline report input

Run `python -I tools/free_pool_ab.py observations.jsonl --interval-seconds 600`.
The report reads a local file and writes aggregate JSON to stdout. Provide one
record per arm per UTC window after excluding the predeclared warmup period.

| Field | Meaning |
| --- | --- |
| `slot`, `arm` | Window start in Unix seconds aligned to `--interval-seconds`, and `A` for control or `B` for treatment |
| `status` | `ok` or `degraded`. Mark partial or unreliable observation windows as degraded |
| `budget`, `attempts`, `duration_ms` | Candidate verification limit, attempts and elapsed verification time for the window |
| `target_ok`, `target_total` | Success and attempt counts for the same authorized target workload and primary protocol in both arms |
| `nodes` | Published positive-weight nodes with a successful full check in the window. Each entry contains `node_id`, `exit_id`, `protocol`, and `sources` |

Provide a stable pseudonym for each node and each observed exit, using the same
mapping for both arms and all windows. Use `null` for an unknown exit. Supported
protocol labels are `http`, `socks4`, and `socks5`. `sources` lists every source
contributing that address and protocol in the window. The current admin node
list only exposes primary attribution. It cannot supply all the fields above or
establish full-check freshness, so the report requires a separate authorized
observation export. A synthetic dataset may exercise the report without serving
as operational evidence.

The opt-in `free_pool_evidence` log records the committed routing generation,
effective weights and the last successful FullCheck for each entry. Use it for
local auditing. A lightweight renewal can republish older evidence, so check
the FullCheck timestamp against the observation window. The log uses
entry-local pseudonyms and omits exit identifiers, matching budgets and target
measurements. The paired report still requires a separate authorized export.

Keep the binary, baseline source selection, verification limits, primary target
workload, and network policy identical between arms. B adds `iplocate-all-uri`.
Track the exact run boundaries, configuration fingerprint, and excluded windows
in the experiment record. Target rates use equal weights over windows with
samples from both arms. Exit contribution excludes exits already supplied by
another source in B. Retention counts candidate-exclusive nodes observed in
adjacent valid windows. An unknown exit is excluded from unique-exit counts and
reported separately.

`ready_for_review` requires 72 contiguous hours of matched observations with
matching budgets and target samples in every window. It is a data completeness
check. Review the predeclared supply and resource thresholds, target non-inferiority
and its uncertainty before taking an enablement decision. Keep the candidate
opt-in while evidence is incomplete.
