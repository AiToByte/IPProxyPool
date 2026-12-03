//! Monotonic fetch scheduling and a bounded-age view of the last usable feed.

use super::{FetchOutcome, FreePoolConfig, RawNode, Source, SourceSpec};
use crate::metrics::MetricsRegistry;
use parking_lot::Mutex;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, Semaphore},
    time::Instant,
};

pub(super) const MAX_FEED_FETCHES: usize = 8;
const MAX_STARTUP_STAGGER: Duration = Duration::from_secs(2);

const MAX_INTERVAL: Duration = Duration::from_secs(86_400);
const MAX_RETRY_MULTIPLIER: u64 = 32;

pub(super) struct RefreshSchedule {
    interval: Duration,
    stagger: bool,
    threshold: u32,
    retry_every: u32,
    failures: u32,
}

impl RefreshSchedule {
    pub(super) fn new(interval: Duration, stagger: bool, threshold: u32, retry_every: u64) -> Self {
        Self {
            interval: interval.clamp(Duration::from_secs(1), MAX_INTERVAL),
            stagger,
            threshold: threshold.max(1),
            retry_every: retry_every.clamp(1, MAX_RETRY_MULTIPLIER) as u32,
            failures: 0,
        }
    }

    pub(super) fn suspended(&self) -> bool {
        self.failures >= self.threshold
    }

    pub(super) fn record(&mut self, now: Instant, healthy: bool, jitter: Duration) -> Instant {
        self.failures = if healthy {
            0
        } else {
            self.failures.saturating_add(1)
        };
        let multiplier = if self.suspended() {
            self.retry_every
        } else if self.stagger {
            (1 << self.failures.min(5)).min(self.retry_every)
        } else {
            1
        };
        let jitter = if self.stagger {
            jitter.min(self.interval / 10)
        } else {
            Duration::ZERO
        };
        now + (self.interval * multiplier + jitter).min(MAX_INTERVAL * MAX_RETRY_MULTIPLIER as u32)
    }

    pub(super) fn jitter(&self) -> Duration {
        if !self.stagger {
            return Duration::ZERO;
        }
        use rand::Rng;
        Duration::from_millis(
            rand::thread_rng().gen_range(0..=(self.interval / 10).as_millis() as u64),
        )
    }

    fn snapshot_ttl(interval: Duration) -> Duration {
        interval.clamp(Duration::from_secs(1), MAX_INTERVAL) * 3
    }
}

#[derive(Clone, Copy)]
pub(super) enum FeedOutcome {
    Updated,
    NotModified,
    MissingSnapshot,
    Empty,
    Error,
    Timeout,
}

impl FeedOutcome {
    pub(super) fn is_healthy(self) -> bool {
        matches!(self, Self::Updated | Self::NotModified)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::NotModified => "not_modified",
            Self::MissingSnapshot => "missing_snapshot",
            Self::Empty => "empty",
            Self::Error => "error",
            Self::Timeout => "timeout",
        }
    }
}

#[derive(Default)]
pub(super) struct FeedSnapshot {
    nodes: Arc<[RawNode]>,
    confirmed_at: Option<Instant>,
}

impl FeedSnapshot {
    pub(super) fn observe(
        &mut self,
        outcome: FetchOutcome,
        now: Instant,
        max_rows: usize,
    ) -> FeedOutcome {
        if outcome.not_modified {
            if self.nodes.is_empty() {
                self.confirmed_at = Some(now);
                return FeedOutcome::MissingSnapshot;
            }
            self.confirmed_at = Some(now);
            return FeedOutcome::NotModified;
        }
        if outcome.nodes.is_empty() {
            // An empty representation is not a transport failure. Keep the last
            // good snapshot until its bounded TTL expires so a transiently empty
            // feed cannot erase verified supply before the next refresh.
            return FeedOutcome::Empty;
        }
        *self = Self {
            nodes: outcome.nodes.into_iter().take(max_rows).collect(),
            confirmed_at: Some(now),
        };
        FeedOutcome::Updated
    }

    pub(super) fn fresh_nodes(&self, now: Instant, ttl: Duration) -> Arc<[RawNode]> {
        if self
            .confirmed_at
            .is_some_and(|at| now.saturating_duration_since(at) < ttl)
        {
            Arc::clone(&self.nodes)
        } else {
            Arc::default()
        }
    }
}

pub(super) struct SourceRuntime {
    pub(super) spec: SourceSpec,
    pub(super) source: Arc<dyn Source>,
    pub(super) snapshot: Mutex<FeedSnapshot>,
    pub(super) max_snapshot_rows: usize,
}

impl SourceRuntime {
    pub(super) fn fresh_nodes(&self, now: Instant) -> Arc<[RawNode]> {
        self.snapshot.lock().fresh_nodes(
            now,
            RefreshSchedule::snapshot_ttl(self.spec.refresh_interval),
        )
    }
}

pub(super) struct FeedRunner<'a> {
    runtime: &'a SourceRuntime,
    client: &'a reqwest::Client,
    metrics: &'a MetricsRegistry,
    slots: &'a Semaphore,
    timeout: Duration,
    schedule: RefreshSchedule,
}

impl<'a> FeedRunner<'a> {
    pub(super) fn new(
        runtime: &'a SourceRuntime,
        client: &'a reqwest::Client,
        metrics: &'a MetricsRegistry,
        slots: &'a Semaphore,
        config: &FreePoolConfig,
    ) -> Self {
        let schedule = RefreshSchedule::new(
            runtime.spec.refresh_interval,
            runtime.spec.publisher != "legacy",
            config.max_zero_cycles,
            config.suspend_retry_every,
        );
        Self {
            runtime,
            client,
            metrics,
            slots,
            timeout: config.fetch_timeout,
            schedule,
        }
    }

    #[allow(dead_code)]
    pub(super) async fn run(
        mut self,
        ready: mpsc::UnboundedSender<()>,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let work = async {
            tokio::time::sleep(self.schedule.jitter().min(MAX_STARTUP_STAGGER)).await;
            let mut next = self.refresh().await;
            let _ = ready.send(());
            loop {
                tokio::time::sleep_until(next).await;
                next = self.refresh().await;
            }
        };
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopping| *stopping) => {},
            _ = work => {},
        }
    }

    pub(super) async fn first_refresh(&mut self, ready: mpsc::UnboundedSender<()>) -> Instant {
        tokio::time::sleep(self.schedule.jitter().min(MAX_STARTUP_STAGGER)).await;
        let next = self.refresh().await;
        let _ = ready.send(());
        next
    }

    #[cfg(test)]
    pub(super) async fn refresh_if_due(
        &mut self,
        now: Instant,
        deadline: Instant,
    ) -> Option<Instant> {
        if now < deadline {
            return None;
        }
        Some(self.refresh().await)
    }

    pub(super) async fn refresh(&mut self) -> Instant {
        let permit = self
            .slots
            .acquire()
            .await
            .expect("private fetch semaphore is never closed");
        let started = Instant::now();
        let result =
            tokio::time::timeout(self.timeout, self.runtime.source.fetch(self.client)).await;
        drop(permit);
        let finished = Instant::now();
        let (outcome, rows) = {
            let mut snapshot = self.runtime.snapshot.lock();
            let outcome = match result {
                Ok(Ok(response)) => {
                    snapshot.observe(response, finished, self.runtime.max_snapshot_rows)
                }
                Ok(Err(_)) => FeedOutcome::Error,
                Err(_) => FeedOutcome::Timeout,
            };
            (outcome, snapshot.nodes.len() as u64)
        };
        let healthy = outcome.is_healthy();
        let next = self
            .schedule
            .record(finished, healthy, self.schedule.jitter());
        let name = self.runtime.source.name();
        self.metrics
            .note_free_source_fetch(name, finished.duration_since(started));
        if matches!(outcome, FeedOutcome::Updated) {
            self.metrics.record_free_source_yield(name, rows);
        }
        self.metrics
            .record_free_source_refresh(name, outcome.label(), healthy, rows);
        self.metrics
            .set_free_source_suspended(name, self.schedule.suspended());
        if !healthy {
            log::warn!("[FreePool] source={name} refresh={}", outcome.label());
        }
        next
    }
}
