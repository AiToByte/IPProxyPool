# FreePool Refresh And Supply Plan

## Requirements

Honor each opted-in feed's refresh interval without increasing the global node-verification budget. Expose source freshness and distinguish registry inventory from published, positive-weight supply. Keep new feeds disabled unless explicitly selected.

## Architecture

A long-lived runner per feed owns its monotonic refresh deadline, bounded retry schedule, HTTP validators, and capped last-good candidate snapshot. A separate verification loop consumes snapshots no more often than the legacy `FREE_FETCH_INTERVAL_SECS`, then runs the existing merge, intake, TCP/protocol check, FullCheck, registry TTL, and router publication flow. Both loops run under the existing supervisor and observe the same shutdown watch channel.

`free_pool_nodes_total` keeps its compatibility meaning: the registry snapshot count selected for publication, before zero-weight routing exclusion. New fields expose registry entries, positive-weight published nodes, and publication time. Per-source status distinguishes last attempt, successful check (including 304), changed representation, bounded outcome, and retained parsed rows. These are operational signals, not a guarantee for every request or destination.

## Feed Selection

The existing catalog is retained as explicit opt-in. The research evidence does not justify adding another independent feed without a current, protocol-specific endpoint check and overlap assessment. The saved endpoint evidence includes IPLocate's `all-proxies.txt`: 1,450 strict URI rows including 134 SOCKS4 rows. Its mixed-protocol URI format is supported by the existing URI adapter, which filters unsupported `https://` entries. The candidate remains disabled by default; its raw rows still require local validation and overlap/quality measurement.

## Acceptance

- Legacy feeds retain their IDs, order, and global refresh cadence.
- Catalog sources honor their configured interval, bounded concurrency, backoff, freshness TTL, and last-good semantics.
- 304 does not count as content change; transport errors never replace cached rows; empty feeds do not erase a last-good snapshot immediately.
- Source, registry, published, and positive-weight counts remain distinct and testable.
- Existing and new sources remain disabled by default except the unchanged legacy feeds when FreePool itself is enabled.
- Full gateway tests, formatting, strict lint, API/UI checks, and static FreePool contracts pass.
