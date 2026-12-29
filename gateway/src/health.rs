//! Runtime health facts and readiness decision model.
//!
//! The evaluator is pure and has no dependency I/O. Runtime facts are updated by
//! startup/shutdown wiring and bounded local health observers, then consumed by
//! HTTP handlers to return stable, low-cardinality probe responses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

/// Shared runtime facts for health handlers and startup/shutdown wiring.
///
/// `config_valid` and `required_listener_ready` start false: process creation or
/// listener registration alone must never imply readiness. Dependency policy is
/// provided by `RuntimeFacts` snapshots so this state stays free of I/O.
pub(crate) struct RuntimeHealthState {
    config_valid: AtomicBool,
    required_listener_ready: AtomicBool,
    required_dependency_ready: AtomicBool,
    tenant_store_requires_redis: AtomicBool,
    optional_dependencies_ready: AtomicBool,
    redis_monitor_ready: AtomicBool,
    telemetry_worker_ready: AtomicBool,
    drain_requested: AtomicBool,
    stopped: AtomicBool,
    admission: Mutex<AdmissionState>,
    quiesced: Arc<Notify>,
}

struct AdmissionState {
    accepting: bool,
    active: usize,
}

pub(crate) struct AdmissionLease {
    state: Arc<RuntimeHealthState>,
}

impl Drop for AdmissionLease {
    fn drop(&mut self) {
        let notify = self.state.quiesced.clone();
        let mut admission = self
            .state
            .admission
            .lock()
            .expect("admission mutex poisoned");
        admission.active = admission.active.saturating_sub(1);
        if admission.active == 0 {
            notify.notify_waiters();
        }
    }
}

impl RuntimeHealthState {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            config_valid: AtomicBool::new(false),
            required_listener_ready: AtomicBool::new(false),
            required_dependency_ready: AtomicBool::new(false),
            tenant_store_requires_redis: AtomicBool::new(false),
            optional_dependencies_ready: AtomicBool::new(true),
            redis_monitor_ready: AtomicBool::new(true),
            telemetry_worker_ready: AtomicBool::new(true),
            drain_requested: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            admission: Mutex::new(AdmissionState {
                accepting: true,
                active: 0,
            }),
            quiesced: Arc::new(Notify::new()),
        })
    }

    pub(crate) fn set_config_valid(&self, ready: bool) {
        self.config_valid.store(ready, Ordering::Release);
    }

    #[allow(dead_code)]
    pub(crate) fn set_required_listener_ready(&self, ready: bool) {
        self.required_listener_ready.store(ready, Ordering::Release);
    }

    #[allow(dead_code)]
    pub(crate) fn set_required_dependency_ready(&self, ready: bool) {
        self.required_dependency_ready
            .store(ready, Ordering::Release);
    }

    #[allow(dead_code)]
    pub(crate) fn set_tenant_store_requires_redis(&self, required: bool) {
        self.tenant_store_requires_redis
            .store(required, Ordering::Release);
    }

    #[allow(dead_code)]
    pub(crate) fn set_optional_dependencies_ready(&self, ready: bool) {
        self.optional_dependencies_ready
            .store(ready, Ordering::Release);
    }

    pub(crate) fn set_redis_monitor_ready(&self, ready: bool) {
        self.redis_monitor_ready.store(ready, Ordering::Release);
        self.refresh_optional_dependencies_ready();
    }

    fn refresh_optional_dependencies_ready(&self) {
        let ready = self.redis_monitor_ready.load(Ordering::Acquire)
            && self.telemetry_worker_ready.load(Ordering::Acquire);
        self.optional_dependencies_ready
            .store(ready, Ordering::Release);
    }

    #[allow(dead_code)]
    pub(crate) fn set_telemetry_worker_ready(&self, ready: bool) {
        self.telemetry_worker_ready.store(ready, Ordering::Release);
        self.refresh_optional_dependencies_ready();
    }

    #[allow(dead_code)]
    pub(crate) fn request_drain(&self) {
        self.drain_requested.store(true, Ordering::Release);
        let mut admission = self.admission.lock().expect("admission mutex poisoned");
        admission.accepting = false;
    }

    #[allow(dead_code)]
    pub(crate) fn mark_stopped(&self) {
        self.stopped.store(true, Ordering::Release);
        let mut admission = self.admission.lock().expect("admission mutex poisoned");
        admission.accepting = false;
    }

    pub(crate) fn try_admit(self: &Arc<Self>) -> Option<AdmissionLease> {
        if !self.accepts_new_requests() {
            return None;
        }
        let mut admission = self.admission.lock().expect("admission mutex poisoned");
        if !admission.accepting || !self.policy_allows_admission() {
            return None;
        }
        admission.active += 1;
        Some(AdmissionLease {
            state: Arc::clone(self),
        })
    }

    pub(crate) async fn wait_for_quiescence(&self, timeout: Duration) -> bool {
        let notified = self.quiesced.notified();
        tokio::pin!(notified);
        loop {
            if self.active_admissions() == 0 {
                return true;
            }
            notified.as_mut().enable();
            if self.active_admissions() == 0 {
                return true;
            }
            if tokio::time::timeout(timeout, notified.as_mut())
                .await
                .is_err()
            {
                return false;
            }
        }
    }

    pub(crate) fn active_admissions(&self) -> usize {
        self.admission
            .lock()
            .expect("admission mutex poisoned")
            .active
    }

    fn policy_allows_admission(&self) -> bool {
        !self.drain_requested.load(Ordering::Acquire)
            && !self.stopped.load(Ordering::Acquire)
            && (!self.tenant_store_requires_redis.load(Ordering::Acquire)
                || self.required_dependency_ready.load(Ordering::Acquire))
    }

    pub(crate) fn accepts_new_requests(&self) -> bool {
        self.policy_allows_admission()
    }

    pub(crate) fn evaluate(&self) -> ReadinessDecision {
        evaluate_readiness(RuntimeFacts {
            config_valid: self.config_valid.load(Ordering::Acquire),
            required_listener_ready: self.required_listener_ready.load(Ordering::Acquire),
            required_dependency_ready: self.required_dependency_ready.load(Ordering::Acquire),
            optional_dependencies_ready: self.optional_dependencies_ready.load(Ordering::Acquire),
            drain_requested: self.drain_requested.load(Ordering::Acquire),
            stopped: self.stopped.load(Ordering::Acquire),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimePhase {
    Starting,
    Ready,
    Degraded,
    Draining,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadinessReason {
    Starting,
    Ready,
    OptionalDependencyDegraded,
    RequiredDependencyUnavailable,
    ListenerUnavailable,
    Draining,
    Stopped,
}

impl RuntimePhase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Degraded => "degraded",
            Self::Draining => "draining",
            Self::Stopped => "stopped",
        }
    }
}

impl ReadinessReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::OptionalDependencyDegraded => "optional_dependency_degraded",
            Self::RequiredDependencyUnavailable => "required_dependency_unavailable",
            Self::ListenerUnavailable => "listener_unavailable",
            Self::Draining => "draining",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RuntimeFacts {
    pub(crate) config_valid: bool,
    pub(crate) required_listener_ready: bool,
    pub(crate) required_dependency_ready: bool,
    pub(crate) optional_dependencies_ready: bool,
    pub(crate) drain_requested: bool,
    pub(crate) stopped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadinessDecision {
    pub(crate) phase: RuntimePhase,
    pub(crate) ready: bool,
    pub(crate) reason: ReadinessReason,
}

pub(crate) fn redis_dependency_facts(
    tenant_store_requires_redis: bool,
    redis_available: bool,
) -> (bool, bool) {
    (
        !tenant_store_requires_redis || redis_available,
        redis_available,
    )
}

pub(crate) fn evaluate_readiness(facts: RuntimeFacts) -> ReadinessDecision {
    if facts.stopped {
        return ReadinessDecision {
            phase: RuntimePhase::Stopped,
            ready: false,
            reason: ReadinessReason::Stopped,
        };
    }
    if facts.drain_requested {
        return ReadinessDecision {
            phase: RuntimePhase::Draining,
            ready: false,
            reason: ReadinessReason::Draining,
        };
    }
    if !facts.config_valid {
        return ReadinessDecision {
            phase: RuntimePhase::Starting,
            ready: false,
            reason: ReadinessReason::Starting,
        };
    }
    if !facts.required_listener_ready {
        return ReadinessDecision {
            phase: RuntimePhase::Starting,
            ready: false,
            reason: ReadinessReason::ListenerUnavailable,
        };
    }
    if !facts.required_dependency_ready {
        return ReadinessDecision {
            phase: RuntimePhase::Degraded,
            ready: false,
            reason: ReadinessReason::RequiredDependencyUnavailable,
        };
    }
    if !facts.optional_dependencies_ready {
        return ReadinessDecision {
            phase: RuntimePhase::Degraded,
            ready: true,
            reason: ReadinessReason::OptionalDependencyDegraded,
        };
    }
    ReadinessDecision {
        phase: RuntimePhase::Ready,
        ready: true,
        reason: ReadinessReason::Ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_facts() -> RuntimeFacts {
        RuntimeFacts {
            config_valid: true,
            required_listener_ready: true,
            required_dependency_ready: true,
            optional_dependencies_ready: true,
            drain_requested: false,
            stopped: false,
        }
    }

    #[test]
    fn starting_is_not_ready_before_config_or_listener() {
        let mut facts = ready_facts();
        facts.config_valid = false;
        assert_eq!(evaluate_readiness(facts).reason, ReadinessReason::Starting);
        facts.config_valid = true;
        facts.required_listener_ready = false;
        assert!(!evaluate_readiness(facts).ready);
        assert_eq!(
            evaluate_readiness(facts).reason,
            ReadinessReason::ListenerUnavailable
        );
    }

    #[test]
    fn required_dependency_failure_is_not_ready() {
        let mut facts = ready_facts();
        facts.required_dependency_ready = false;
        let decision = evaluate_readiness(facts);
        assert_eq!(decision.phase, RuntimePhase::Degraded);
        assert!(!decision.ready);
        assert_eq!(
            decision.reason,
            ReadinessReason::RequiredDependencyUnavailable
        );
    }

    #[test]
    fn optional_dependency_failure_is_degraded_but_ready() {
        let mut facts = ready_facts();
        facts.optional_dependencies_ready = false;
        let decision = evaluate_readiness(facts);
        assert_eq!(decision.phase, RuntimePhase::Degraded);
        assert!(decision.ready);
        assert_eq!(decision.reason, ReadinessReason::OptionalDependencyDegraded);
    }

    #[test]
    fn drain_and_stop_override_all_other_facts() {
        let mut facts = ready_facts();
        facts.drain_requested = true;
        assert_eq!(evaluate_readiness(facts).phase, RuntimePhase::Draining);
        assert!(!evaluate_readiness(facts).ready);
        facts.stopped = true;
        assert_eq!(evaluate_readiness(facts).phase, RuntimePhase::Stopped);
        assert_eq!(evaluate_readiness(facts).reason, ReadinessReason::Stopped);
    }

    #[test]
    fn state_precedence_is_stopped_then_draining_then_startup_then_dependencies() {
        let facts = RuntimeFacts {
            config_valid: false,
            required_listener_ready: false,
            required_dependency_ready: false,
            optional_dependencies_ready: false,
            drain_requested: true,
            stopped: true,
        };
        let stopped = evaluate_readiness(facts);
        assert_eq!(stopped.phase, RuntimePhase::Stopped);
        assert_eq!(stopped.reason, ReadinessReason::Stopped);
        assert!(!stopped.ready);

        let draining = evaluate_readiness(RuntimeFacts {
            stopped: false,
            ..facts
        });
        assert_eq!(draining.phase, RuntimePhase::Draining);
        assert_eq!(draining.reason, ReadinessReason::Draining);
        assert!(!draining.ready);

        let listener_blocked = evaluate_readiness(RuntimeFacts {
            stopped: false,
            drain_requested: false,
            config_valid: true,
            required_listener_ready: false,
            required_dependency_ready: false,
            optional_dependencies_ready: false,
        });
        assert_eq!(
            listener_blocked.reason,
            ReadinessReason::ListenerUnavailable
        );
        assert!(!listener_blocked.ready);

        let required_dependency_blocked = evaluate_readiness(RuntimeFacts {
            stopped: false,
            drain_requested: false,
            config_valid: true,
            required_listener_ready: true,
            required_dependency_ready: false,
            optional_dependencies_ready: false,
        });
        assert_eq!(
            required_dependency_blocked.reason,
            ReadinessReason::RequiredDependencyUnavailable
        );
        assert!(!required_dependency_blocked.ready);
    }

    #[test]
    fn shared_state_starts_unready_and_changes_with_lifecycle_facts() {
        let state = RuntimeHealthState::new();
        let starting = state.evaluate();
        assert_eq!(starting.phase, RuntimePhase::Starting);
        assert!(!starting.ready);

        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        let ready = state.evaluate();
        assert_eq!(ready.phase, RuntimePhase::Ready);
        assert!(ready.ready);

        state.request_drain();
        let draining = state.evaluate();
        assert_eq!(draining.phase, RuntimePhase::Draining);
        assert!(!draining.ready);
    }

    #[test]
    fn draining_state_closes_new_admission_without_affecting_readiness_facts() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);

        assert!(state.accepts_new_requests());
        assert!(state.evaluate().ready);

        state.request_drain();

        assert!(!state.accepts_new_requests());
        assert_eq!(state.evaluate().phase, RuntimePhase::Draining);
        assert!(!state.evaluate().ready);
    }

    #[test]
    fn required_redis_outage_closes_new_admission() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_tenant_store_requires_redis(true);
        state.set_required_dependency_ready(true);
        assert!(state.accepts_new_requests());

        state.set_required_dependency_ready(false);

        assert!(!state.accepts_new_requests());
        assert_eq!(
            state.evaluate().reason,
            ReadinessReason::RequiredDependencyUnavailable
        );
    }

    #[test]
    fn optional_redis_outage_keeps_admission_open() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        state.set_redis_monitor_ready(false);

        assert!(state.accepts_new_requests());
        assert_eq!(state.evaluate().phase, RuntimePhase::Degraded);
    }

    #[test]
    fn redis_recovery_does_not_reopen_admission_after_drain() {
        let state = RuntimeHealthState::new();
        state.set_required_dependency_ready(true);
        state.request_drain();
        state.set_required_dependency_ready(false);
        state.set_required_dependency_ready(true);

        assert!(!state.accepts_new_requests());
        assert_eq!(state.evaluate().phase, RuntimePhase::Draining);
    }

    #[test]
    fn admission_lease_linearizes_drain_and_releases_active_count() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);

        let lease = state.try_admit().expect("first request admitted");
        assert_eq!(state.active_admissions(), 1);

        state.request_drain();

        assert!(
            state.try_admit().is_none(),
            "drain must close new admission"
        );
        assert_eq!(state.active_admissions(), 1);
        drop(lease);
        assert_eq!(state.active_admissions(), 0);
    }

    #[test]
    fn required_dependency_outage_blocks_try_admit_but_optional_degradation_does_not() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        state.set_tenant_store_requires_redis(true);

        let required_lease = state.try_admit().expect("healthy required Redis admits");
        drop(required_lease);
        state.set_required_dependency_ready(false);
        assert!(state.try_admit().is_none());

        state.set_tenant_store_requires_redis(false);
        state.set_redis_monitor_ready(false);
        assert!(state.try_admit().is_some());
    }

    #[tokio::test]
    async fn telemetry_worker_exit_marks_optional_dependency_degraded() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        state.set_redis_monitor_ready(true);
        state.set_telemetry_worker_ready(false);

        let decision = state.evaluate();
        assert!(decision.ready);
        assert_eq!(decision.phase, RuntimePhase::Degraded);
        assert_eq!(decision.reason, ReadinessReason::OptionalDependencyDegraded);
    }

    #[test]
    fn redis_recovery_does_not_mask_terminal_telemetry_failure() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        state.set_redis_monitor_ready(true);
        state.set_telemetry_worker_ready(false);
        state.set_redis_monitor_ready(true);

        assert_eq!(state.evaluate().phase, RuntimePhase::Degraded);
        assert_eq!(
            state.evaluate().reason,
            ReadinessReason::OptionalDependencyDegraded
        );
    }

    #[test]
    fn telemetry_recovery_does_not_mask_redis_degradation() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        state.set_redis_monitor_ready(false);
        state.set_telemetry_worker_ready(false);
        state.set_telemetry_worker_ready(true);

        assert_eq!(state.evaluate().phase, RuntimePhase::Degraded);
        assert_eq!(
            state.evaluate().reason,
            ReadinessReason::OptionalDependencyDegraded
        );
    }

    #[tokio::test]
    async fn quiescence_wait_completes_only_after_last_lease_is_dropped() {
        use std::future::{poll_fn, Future};
        use std::task::Poll;

        let state = RuntimeHealthState::new();
        let lease = state.try_admit().expect("admitted request");
        let wait = state.wait_for_quiescence(Duration::from_secs(1));
        tokio::pin!(wait);
        assert!(poll_fn(|cx| Poll::Ready(wait.as_mut().poll(cx).is_pending())).await);

        drop(lease);

        assert!(wait.await);
        assert_eq!(state.active_admissions(), 0);
    }

    #[tokio::test]
    async fn quiescence_wait_times_out_while_admission_lease_is_active() {
        let state = RuntimeHealthState::new();
        let _lease = state.try_admit().expect("admitted request");

        assert!(!state.wait_for_quiescence(Duration::ZERO).await);
    }

    #[test]
    fn stopped_state_blocks_try_admit_even_without_drain() {
        let state = RuntimeHealthState::new();
        state.set_config_valid(true);
        state.set_required_listener_ready(true);
        state.set_required_dependency_ready(true);
        state.mark_stopped();

        assert!(state.try_admit().is_none());
    }

    #[test]
    fn redis_dependency_policy_separates_required_and_optional_modes() {
        assert_eq!(redis_dependency_facts(true, true), (true, true));
        assert_eq!(redis_dependency_facts(true, false), (false, false));
        assert_eq!(redis_dependency_facts(false, true), (true, true));
        assert_eq!(redis_dependency_facts(false, false), (true, false));
    }

    #[test]
    fn all_ready_facts_produce_ready() {
        let decision = evaluate_readiness(ready_facts());
        assert_eq!(decision.phase, RuntimePhase::Ready);
        assert!(decision.ready);
        assert_eq!(decision.reason, ReadinessReason::Ready);
    }
}
