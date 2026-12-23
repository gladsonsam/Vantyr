//! Per-generation retained shutdown core.
//!
//! The bounded process registry retains generation handles and owns cleanup
//! tasks on the existing Tokio runtime. It creates no separate runtime and
//! holds no graceful executor or guard. Callers attach the private shutdown
//! driver; cleanup closes admission and produces a StopProof only after the
//! required retained joins and guarded drainage have been observed.
//!
//! Invariants (fail closed everywhere):
//!
//! * The process-wide registry holds a strong `Arc<Generation>` from `reserve`
//!   until a real proof is issued. Dropping a facade, a waiter or a caller
//!   never frees the slot or detaches a handle.
//! * `StopProof` has a private constructor. The shutdown driver comes from
//!   `engine_scope`, whose scope no caller can replace, and is attached as
//!   `TaskLabel::ShutdownDriver`; only a drained, normal `Ok(())` join of that
//!   handle can unlock a proof.
//! * Retained handles are polled **by reference** while the state mutex is
//!   held. A terminated handle's outcome is cached and the handle is kept, so
//!   a timed-out or dropped waiter cannot consume it and a retry resumes.
//! * Late or duplicate attachments are retained (never dropped) and mark the
//!   generation failed; no proof can be manufactured from them.
//!
//! A bounded process registry also retains each cleanup owner's Tokio handle.
//! Owners run outside the generation graceful domain, continue after caller
//! abandonment, and publish only after real retained joins. Completed owner
//! handles are actually joined/cached on the next reservation; no new executor
//! or periodic unowned task is introduced. Failed/uncertain entries stay closed.

use std::collections::HashMap;
use std::fmt;
use std::future::{poll_fn, Future};
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll, Waker};

use crate::observations::ProxyObservations;
use std::time::Duration;

use rama::graceful::{Scope, WeakScope};
use tokio::sync::watch;
use tokio::task::{JoinError, JoinHandle};
use uuid::Uuid;

/// Hard cap on simultaneously registered (not-yet-proven) generations.
const MAX_GENERATIONS: usize = 64;

// ---------------------------------------------------------------------------
// Fixed failure vocabulary. No request, address value or secret is carried.
// ---------------------------------------------------------------------------

/// Closed, value-free error returned by the ownership APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Error {
    RegistryFull,
    RegistryUnavailable,
    RuntimeUnavailable,
    AddressConflict,
    Finished,
    DuplicateTask,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::RegistryFull => "generation registry full",
            Self::RegistryUnavailable => "generation registry unavailable",
            Self::RuntimeUnavailable => "generation cleanup runtime unavailable",
            Self::AddressConflict => "generation address already reserved",
            Self::Finished => "generation startup already finished",
            Self::DuplicateTask => "generation task label already attached",
        };
        f.write_str(text)
    }
}

impl std::error::Error for Error {}

/// Sticky reason recorded when a generation can never yield a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureCode {
    CleanupOwnerFailed,
    StatePoisoned,
    RegistryUnavailable,
    StartupIncomplete,
    StartupFailed,
    DriverFailed,
    TaskFailed,
    LateTask,
    LateBind,
    DuplicateTask,
}

/// Typed, single-owner task slots. Each variant may be attached at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TaskLabel {
    Startup,
    Listener,
    Pruner,
    ShutdownDriver,
    Sidecar,
}

/// Cached, value-free classification of a joined task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinOutcome {
    Ok,
    Cancelled,
    Panicked,
    Errored,
}

fn classify(result: Result<(), JoinError>) -> JoinOutcome {
    match result {
        Ok(()) => JoinOutcome::Ok,
        Err(error) if error.is_cancelled() => JoinOutcome::Cancelled,
        Err(error) if error.is_panic() => JoinOutcome::Panicked,
        Err(_) => JoinOutcome::Errored,
    }
}

// ---------------------------------------------------------------------------
// Admission gate
// ---------------------------------------------------------------------------

/// Cloneable admission signal shared by every service in one generation.
///
/// `admit` and `close` take the same mutex, so admission is linearised against
/// `begin_stop`. Closure is published with `watch::Sender::send_replace`, so a
/// waiter that subscribes *after* closure still observes it immediately.
#[derive(Clone)]
pub(crate) struct AdmissionGate {
    shared: Arc<GateShared>,
}

struct GateShared {
    closed: Mutex<bool>,
    closed_tx: watch::Sender<bool>,
}

impl AdmissionGate {
    fn new() -> (Self, watch::Receiver<bool>) {
        let (closed_tx, closed_rx) = watch::channel(false);
        let gate = Self {
            shared: Arc::new(GateShared {
                closed: Mutex::new(false),
                closed_tx,
            }),
        };
        (gate, closed_rx)
    }

    /// Linearised against `close`: a `true` here was admitted before closure.
    pub(crate) fn admit(&self) -> bool {
        self.shared.closed.lock().is_ok_and(|closed| !*closed)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.shared.closed.lock().map_or(true, |closed| *closed)
    }

    /// Resolves once the generation is closed, including when it closed before
    /// this call and no receiver existed then. A vanished sender fails closed.
    pub(crate) async fn closed(&self) {
        let mut rx = self.shared.closed_tx.subscribe();
        if self.is_closed() || *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }

    fn close(&self) {
        let mut closed = self.shared.closed.lock().unwrap_or_else(|e| e.into_inner());
        if *closed {
            return;
        }
        *closed = true;
        drop(closed);
        // `send_replace` stores the value even with zero live receivers.
        self.shared.closed_tx.send_replace(true);
    }
}

/// The scope all engine tasks of one generation run in, and the future that
/// drives its shutdown.
///
/// Closing the gate aborts the scope at once, because Rama only ends an open
/// tunnel when its scope is aborted, not when it is merely cancelled. The
/// driver future finishes once the last task that ran in the scope is gone;
/// from then on the scope takes no new work.
pub(crate) fn engine_scope(
    gate: AdmissionGate,
) -> (WeakScope, impl Future<Output = ()> + Send + 'static) {
    let scope = Scope::new().with_hard_signal(async move { gate.closed().await });
    let handle = scope.clone_weak();
    let tracked = scope.clone_weak();
    (handle, async move {
        // An aborted join returns while tasks may still be running.
        if scope.join_once_cancelled().await.is_err() {
            tracked.drained().await;
        }
    })
}

// ---------------------------------------------------------------------------
// Retained task ownership
// ---------------------------------------------------------------------------

struct RetainedTask {
    handle: JoinHandle<()>,
    abort_on_stop: bool,
    aborted: bool,
    outcome: Option<JoinOutcome>,
}

impl RetainedTask {
    fn new(handle: JoinHandle<()>, abort_on_stop: bool) -> Self {
        Self {
            handle,
            abort_on_stop,
            aborted: false,
            outcome: None,
        }
    }

    /// Abort at most once, and only for a task explicitly marked abortable.
    fn request_abort(&mut self) {
        if self.abort_on_stop && !self.aborted && self.outcome.is_none() {
            self.handle.abort();
            self.aborted = true;
        }
    }

    /// Completion is acceptable only if it is a normal return, or a
    /// cancellation we ourselves requested on an abortable task.
    fn expected_outcome(&self) -> bool {
        match self.outcome {
            Some(JoinOutcome::Ok) => true,
            Some(JoinOutcome::Cancelled) => self.abort_on_stop && self.aborted,
            _ => false,
        }
    }
}

/// Poll a retained handle by mutable reference; cache the terminal outcome and
/// keep the handle. Polling a cached handle again is never attempted.
fn poll_retained(task: &mut RetainedTask, cx: &mut Context<'_>) -> bool {
    if task.outcome.is_some() {
        return true;
    }
    match Pin::new(&mut task.handle).poll(cx) {
        Poll::Ready(result) => {
            task.outcome = Some(classify(result));
            true
        }
        Poll::Pending => false,
    }
}

// ---------------------------------------------------------------------------
// Outcomes. All constructors are private to this module.
// ---------------------------------------------------------------------------

/// Marker that may exist only after the caller's private no-overwrite driver
/// joined normally. Callers cannot construct a proof without this token.
#[derive(Debug, Clone)]
struct GuardZeroProof {
    _private: (),
}

/// Positive stop evidence: real cached joins, no connection-level invention.
#[derive(Debug, Clone)]
pub(crate) struct StopProof {
    generation_id: Uuid,
    _guard_zero: GuardZeroProof,
    startup: Option<JoinOutcome>,
    listener: Option<JoinOutcome>,
    pruner: Option<JoinOutcome>,
    sidecar: Option<JoinOutcome>,
}

impl StopProof {
    pub(crate) fn generation_id(&self) -> Uuid {
        self.generation_id
    }
    pub(crate) fn startup_join(&self) -> Option<JoinOutcome> {
        self.startup
    }
    pub(crate) fn listener_join(&self) -> Option<JoinOutcome> {
        self.listener
    }
    pub(crate) fn pruner_join(&self) -> Option<JoinOutcome> {
        self.pruner
    }
    pub(crate) fn sidecar_join(&self) -> Option<JoinOutcome> {
        self.sidecar
    }
}

/// Diagnostic only. It carries no `Arc`, authority or resume capability;
/// the owning registry entry retains the handles.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    generation_id: Uuid,
    unresolved: usize,
}

impl Pending {
    pub(crate) fn generation_id(&self) -> Uuid {
        self.generation_id
    }
    pub(crate) fn unresolved(&self) -> usize {
        self.unresolved
    }
}

#[derive(Debug, Clone)]
pub(crate) enum StopOutcome {
    Stopped(StopProof),
    Pending {
        generation_id: Uuid,
        pending: Pending,
    },
    Failed {
        generation_id: Uuid,
        failure: FailureCode,
        pending: Pending,
    },
}

// ---------------------------------------------------------------------------
// Generation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Finished,
    Stopped,
    Failed,
}

struct GenerationState {
    phase: Phase,
    bound: Option<SocketAddr>,
    tasks: HashMap<TaskLabel, RetainedTask>,
    /// Late/duplicate handles are retained here, never dropped or detached.
    orphans: Vec<RetainedTask>,
    stop_requested: bool,
    failure: Option<FailureCode>,
    proof: Option<StopProof>,
    observations: Option<ProxyObservations>,
    released: bool,
}

pub(crate) struct Generation {
    id: Uuid,
    requested: SocketAddr,
    gate: AdmissionGate,
    state: Mutex<GenerationState>,
    outcome_tx: watch::Sender<StopOutcome>,
}

impl Generation {
    /// Reserve the requested address before any bind. A non-zero port occupies
    /// a concrete slot; port zero reservations are independent. Every live
    /// generation also claims its actual bound address via `record_bound`.
    pub(crate) fn reserve(requested: SocketAddr) -> Result<Arc<Self>, Error> {
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|_| Error::RuntimeUnavailable)?;
        let mut registry = registry().lock().map_err(|_| Error::RegistryUnavailable)?;
        registry.reap_cleanup_owners();
        if registry.entries.len() >= MAX_GENERATIONS || registry.owners.len() >= MAX_GENERATIONS {
            return Err(Error::RegistryFull);
        }
        if requested.port() != 0 && registry.conflicts(requested, None) {
            return Err(Error::AddressConflict);
        }
        let (gate, _closed_rx) = AdmissionGate::new();
        let id = Uuid::new_v4();
        let (outcome_tx, _) = watch::channel(StopOutcome::Pending {
            generation_id: id,
            pending: Pending {
                generation_id: id,
                unresolved: 0,
            },
        });
        let generation = Arc::new(Self {
            id,
            requested,
            gate,
            state: Mutex::new(GenerationState {
                phase: Phase::Starting,
                bound: None,
                tasks: HashMap::new(),
                orphans: Vec::new(),
                stop_requested: false,
                failure: None,
                proof: None,
                observations: None,
                released: false,
            }),
            outcome_tx,
        });
        registry.entries.push(Arc::clone(&generation));
        // Reservation is retained before the process cleanup owner can run.
        // This owner never owns a graceful guard and is not a generation task.
        let owner = generation.clone();
        let handle = runtime.spawn(async move { owner.supervise_cleanup().await });
        registry.owners.push(CleanupOwner {
            generation: generation.clone(),
            handle,
        });
        Ok(generation)
    }

    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    pub(crate) fn gate(&self) -> AdmissionGate {
        self.gate.clone()
    }

    #[cfg(test)]
    pub(crate) fn cleanup_receiver(&self) -> watch::Receiver<StopOutcome> {
        self.outcome_tx.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn address_owned(address: SocketAddr) -> bool {
        registry()
            .lock()
            .map_or(true, |registry| registry.conflicts(address, None))
    }

    /// Atomically claim the actual bound address while still starting. A late
    /// claim fails closed and leaves the already-started resources retained.
    pub(crate) fn record_bound(&self, actual: SocketAddr) -> Result<(), Error> {
        let registry = registry().lock().map_err(|_| Error::RegistryUnavailable)?;
        if registry.conflicts(actual, Some(self.id)) {
            return Err(Error::AddressConflict);
        }
        let mut state = self.lock_state();
        if state.phase != Phase::Starting {
            state.failure.get_or_insert(FailureCode::LateBind);
            state.proof = None;
            self.close_locked(&mut state);
            return Err(Error::Finished);
        }
        state.bound = Some(actual);
        Ok(())
    }

    /// Retain a task handle. Registration is allowed while starting even if
    /// stop was already requested (an abortable task is aborted on the spot),
    /// but a late or duplicate attachment is retained as an orphan and fails
    /// the generation closed instead of dropping the unresolved handle.
    pub(crate) fn attach(
        &self,
        label: TaskLabel,
        handle: JoinHandle<()>,
        abort_on_stop: bool,
    ) -> Result<(), Error> {
        let mut state = self.lock_state();
        let mut task = RetainedTask::new(handle, abort_on_stop);
        if state.stop_requested {
            task.request_abort();
        }
        if state.phase != Phase::Starting {
            state.orphans.push(task);
            state.failure.get_or_insert(FailureCode::LateTask);
            state.proof = None;
            self.close_locked(&mut state);
            return Err(Error::Finished);
        }
        if state.tasks.contains_key(&label) {
            state.orphans.push(task);
            state.failure.get_or_insert(FailureCode::DuplicateTask);
            self.close_locked(&mut state);
            return Err(Error::DuplicateTask);
        }
        state.tasks.insert(label, task);
        Ok(())
    }

    pub(crate) fn own_observations(&self, observations: ProxyObservations) -> Result<(), Error> {
        let mut state = self.lock_state();
        if state.phase != Phase::Starting || state.observations.is_some() {
            observations.close_generation();
            state.failure.get_or_insert(FailureCode::LateTask);
            self.close_locked(&mut state);
            return Err(Error::Finished);
        }
        state.observations = Some(observations);
        Ok(())
    }

    /// Startup finished (normally or with an error). No-op after a terminal
    /// phase; it never clears an existing failure.
    pub(crate) fn finish_startup(&self) {
        let mut state = self.lock_state();
        if state.phase == Phase::Starting {
            state.phase = Phase::Finished;
        }
    }

    /// Close admission synchronously and abort each abortable task once.
    /// Idempotent. An unpolled `wait_stopped` never triggers this.
    pub(crate) fn begin_stop(&self) {
        let mut state = self.lock_state();
        self.close_locked(&mut state);
    }

    fn close_locked(&self, state: &mut GenerationState) {
        state.stop_requested = true;
        // The close is the admission linearization point, before another
        // begin_stop caller can observe the completed stop request.
        self.gate.close();
        // Expiry continues until possible producers have drained. The cleanup
        // owner seals/discards observations, then aborts and joins the pruner.
        for (label, task) in &mut state.tasks {
            if *label != TaskLabel::Pruner {
                task.request_abort();
            }
        }
        for task in &mut state.orphans {
            task.request_abort();
        }
    }

    /// Caller cancellation only drops this observer. The process-owned reaper
    /// remains the sole join poller, avoiding competing JoinHandle wakers.
    pub(crate) async fn wait_stopped(&self, budget: Duration) -> StopOutcome {
        if let Ok(mut registry) = registry().lock() {
            registry.reap_cleanup_owners();
        }
        let mut rx = self.outcome_tx.subscribe();
        let wait = async {
            loop {
                let outcome = rx.borrow().clone();
                if !matches!(outcome, StopOutcome::Pending { .. }) {
                    return outcome;
                }
                if rx.changed().await.is_err() {
                    return StopOutcome::Failed {
                        generation_id: self.id,
                        failure: FailureCode::CleanupOwnerFailed,
                        pending: self.pending_snapshot(),
                    };
                }
            }
        };
        match tokio::time::timeout(budget, wait).await {
            Ok(outcome) => outcome,
            Err(_) => StopOutcome::Pending {
                generation_id: self.id,
                pending: self.pending_snapshot(),
            },
        }
    }

    async fn supervise_cleanup(self: Arc<Self>) {
        self.gate.closed().await;
        let mut outcome = poll_fn(|cx| self.poll_stop(cx)).await;
        if matches!(outcome, StopOutcome::Stopped(_)) {
            // All generation resources are joined; the separately retained
            // process owner itself is excluded from the generation proof.
            match registry().lock() {
                Ok(mut registry) => {
                    let mut state = self.lock_state();
                    if let Some(failure) = state.failure {
                        outcome = StopOutcome::Failed {
                            generation_id: self.id,
                            failure,
                            pending: pending_from_state(self.id, &state),
                        };
                    } else {
                        registry.remove(self.id);
                        state.released = true;
                    }
                }
                Err(_) => {
                    outcome = StopOutcome::Failed {
                        generation_id: self.id,
                        failure: FailureCode::RegistryUnavailable,
                        pending: self.pending_snapshot(),
                    }
                }
            }
        }
        self.outcome_tx.send_replace(outcome);
    }

    fn cleanup_owner_failed(&self) {
        let mut state = self.lock_state();
        if state.released {
            // The process owner has no generation resources after release.
            // Its separately cached tail outcome cannot undo actual completed
            // joins or manufacture uncertainty in a replacement generation.
            return;
        }
        state.failure = Some(FailureCode::CleanupOwnerFailed);
        state.proof = None;
        self.close_locked(&mut state);
        if let Some(observations) = &state.observations {
            observations.close_generation();
        }
        self.outcome_tx.send_replace(StopOutcome::Failed {
            generation_id: self.id,
            failure: FailureCode::CleanupOwnerFailed,
            pending: pending_from_state(self.id, &state),
        });
    }

    fn lock_state(&self) -> MutexGuard<'_, GenerationState> {
        match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                let mut state = poisoned.into_inner();
                state.failure = Some(FailureCode::StatePoisoned);
                state.proof = None;
                state.stop_requested = true;
                self.gate.close();
                if let Some(observations) = &state.observations {
                    observations.close_generation();
                }
                state
            }
        }
    }

    fn pending_snapshot(&self) -> Pending {
        let state = self.lock_state();
        pending_from_state(self.id, &state)
    }

    fn poll_stop(&self, cx: &mut Context<'_>) -> Poll<StopOutcome> {
        let mut state = self.lock_state();

        // An interrupted handle poll cannot be assumed safe to resume.
        if state.failure == Some(FailureCode::StatePoisoned) {
            return Poll::Ready(StopOutcome::Failed {
                generation_id: self.id,
                failure: FailureCode::StatePoisoned,
                pending: pending_from_state(self.id, &state),
            });
        }

        let mut producers_done = true;
        for (label, task) in &mut state.tasks {
            if *label != TaskLabel::Pruner && !poll_retained(task, cx) {
                producers_done = false;
            }
        }
        for task in &mut state.orphans {
            if !poll_retained(task, cx) {
                producers_done = false;
            }
        }
        // Observe unexpected expiry-task failure even while producers remain.
        if let Some(pruner) = state.tasks.get_mut(&TaskLabel::Pruner) {
            poll_retained(pruner, cx);
            if pruner.outcome.is_some()
                && (!pruner.expected_outcome() || (!producers_done && !pruner.aborted))
            {
                state.failure.get_or_insert(FailureCode::TaskFailed);
                if let Some(observations) = &state.observations {
                    observations.close_generation();
                }
            }
        }
        if producers_done && state.phase != Phase::Starting {
            // No producer can retain a new path after this point. Closing the
            // store also protects retained public clones and late record calls.
            if let Some(observations) = &state.observations {
                observations.close_generation();
            }
            if let Some(pruner) = state.tasks.get_mut(&TaskLabel::Pruner) {
                pruner.request_abort();
                poll_retained(pruner, cx);
            }
        }
        let pruner_done = state
            .tasks
            .get(&TaskLabel::Pruner)
            .is_none_or(|task| task.outcome.is_some());
        let all_done = producers_done && pruner_done;

        if let Some(failure) = state.failure {
            let pending = pending_from_state(self.id, &state);
            let outcome = StopOutcome::Failed {
                generation_id: self.id,
                failure,
                pending,
            };
            if let Some(observations) = &state.observations {
                observations.close_generation();
            }
            self.outcome_tx.send_replace(outcome.clone());
            return if all_done {
                Poll::Ready(outcome)
            } else {
                Poll::Pending
            };
        }
        if let Some(proof) = state.proof.clone() {
            return Poll::Ready(StopOutcome::Stopped(proof));
        }
        if !state.stop_requested {
            let pending = pending_from_state(self.id, &state);
            return Poll::Ready(StopOutcome::Pending {
                generation_id: self.id,
                pending,
            });
        }
        if !all_done {
            return Poll::Pending;
        }

        let startup = state.tasks.get(&TaskLabel::Startup);
        let driver = state.tasks.get(&TaskLabel::ShutdownDriver);
        let startup_ok = startup.is_some_and(RetainedTask::expected_outcome);
        // The driver must return normally; a cancelled driver is never proof.
        let driver_ok = driver.is_some_and(|task| task.outcome == Some(JoinOutcome::Ok));
        let finished = state.phase == Phase::Finished;
        let optional_ok = [TaskLabel::Listener, TaskLabel::Pruner, TaskLabel::Sidecar]
            .iter()
            .all(|label| {
                state
                    .tasks
                    .get(label)
                    .is_none_or(RetainedTask::expected_outcome)
            });
        let no_orphans = state.orphans.is_empty();

        if finished && startup_ok && driver_ok && optional_ok && no_orphans {
            let proof = StopProof {
                generation_id: self.id,
                _guard_zero: GuardZeroProof { _private: () },
                startup: startup.and_then(|task| task.outcome),
                listener: state
                    .tasks
                    .get(&TaskLabel::Listener)
                    .and_then(|t| t.outcome),
                pruner: state.tasks.get(&TaskLabel::Pruner).and_then(|t| t.outcome),
                sidecar: state.tasks.get(&TaskLabel::Sidecar).and_then(|t| t.outcome),
            };
            state.proof = Some(proof.clone());
            state.phase = Phase::Stopped;
            Poll::Ready(StopOutcome::Stopped(proof))
        } else {
            let failure = if !finished {
                FailureCode::StartupIncomplete
            } else if !driver_ok {
                FailureCode::DriverFailed
            } else if !startup_ok {
                FailureCode::StartupFailed
            } else {
                FailureCode::TaskFailed
            };
            state.failure = Some(failure);
            state.phase = Phase::Failed;
            let pending = pending_from_state(self.id, &state);
            Poll::Ready(StopOutcome::Failed {
                generation_id: self.id,
                failure,
                pending,
            })
        }
    }
}

fn pending_from_state(generation_id: Uuid, state: &GenerationState) -> Pending {
    let unresolved = state
        .tasks
        .values()
        .chain(state.orphans.iter())
        .filter(|task| task.outcome.is_none())
        .count();
    Pending {
        generation_id,
        unresolved,
    }
}

// ---------------------------------------------------------------------------
// Process-wide registry (strong ownership, bounded cleanup owners)
// ---------------------------------------------------------------------------

struct CleanupOwner {
    generation: Arc<Generation>,
    handle: JoinHandle<()>,
}

struct Registry {
    entries: Vec<Arc<Generation>>,
    owners: Vec<CleanupOwner>,
    owner_outcomes: std::collections::VecDeque<(Uuid, JoinOutcome)>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(|| {
        Mutex::new(Registry {
            entries: Vec::new(),
            owners: Vec::new(),
            owner_outcomes: std::collections::VecDeque::new(),
        })
    })
}

impl Registry {
    fn reap_cleanup_owners(&mut self) {
        let mut cx = Context::from_waker(Waker::noop());
        let mut index = 0;
        while index < self.owners.len() {
            // is_finished is only a polling hint. The retained join must
            // actually resolve before its handle can be removed.
            if !self.owners[index].handle.is_finished() {
                index += 1;
                continue;
            }
            let outcome = match Pin::new(&mut self.owners[index].handle).poll(&mut cx) {
                Poll::Pending => {
                    index += 1;
                    continue;
                }
                Poll::Ready(result) => classify(result),
            };
            let owner = self.owners.swap_remove(index);
            if outcome != JoinOutcome::Ok {
                owner.generation.cleanup_owner_failed();
            }
            self.owner_outcomes
                .push_back((owner.generation.id, outcome));
            if self.owner_outcomes.len() > MAX_GENERATIONS {
                self.owner_outcomes.pop_front();
            }
        }
    }

    /// A port-zero requested address is not a concrete slot; a recorded actual
    /// address always is. A wildcard IP overlaps every specific IP on its port.
    fn conflicts(&self, addr: SocketAddr, except: Option<Uuid>) -> bool {
        self.entries.iter().any(|generation| {
            if Some(generation.id) == except {
                return false;
            }
            if generation.requested.port() != 0 && addrs_conflict(addr, generation.requested) {
                return true;
            }
            let state = generation.lock_state();
            state.bound.is_some_and(|bound| addrs_conflict(addr, bound))
        })
    }

    fn remove(&mut self, id: Uuid) {
        self.entries.retain(|generation| generation.id != id);
    }
}

fn addrs_conflict(a: SocketAddr, b: SocketAddr) -> bool {
    if a.port() != b.port() {
        return false;
    }
    a == b || unspecified(a.ip()) || unspecified(b.ip())
}

fn unspecified(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(addr) => addr.is_unspecified(),
        IpAddr::V6(addr) => addr.is_unspecified(),
    }
}

// ---------------------------------------------------------------------------
// Focused core tests (SOURCE only; unrun here, external lifecycle tests own
// generation_tests.rs).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gate_close_is_observed_without_a_prior_receiver() {
        let (gate, _rx) = AdmissionGate::new();
        assert!(gate.admit());
        gate.close();
        assert!(gate.is_closed());
        assert!(!gate.admit());
        gate.closed().await;
    }

    #[tokio::test]
    async fn reservation_conflicts_on_requested_and_actual_slots() {
        let first = Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 61371))).unwrap();
        assert!(matches!(
            Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 61371))),
            Err(Error::AddressConflict)
        ));
        let zero_a = Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let zero_b = Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        assert_ne!(zero_a.id(), zero_b.id());
        zero_a
            .record_bound(SocketAddr::from(([127, 0, 0, 1], 61372)))
            .unwrap();
        assert!(matches!(
            Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 61372))),
            Err(Error::AddressConflict)
        ));
        assert_ne!(first.id(), zero_a.id());
        for generation in [first, zero_a, zero_b] {
            let driver = tokio::spawn(engine_scope(generation.gate()).1);
            generation
                .attach(TaskLabel::Startup, tokio::spawn(async {}), false)
                .unwrap();
            generation
                .attach(TaskLabel::ShutdownDriver, driver, false)
                .unwrap();
            generation.finish_startup();
            generation.begin_stop();
            assert!(matches!(
                generation.wait_stopped(Duration::from_secs(2)).await,
                StopOutcome::Stopped(_)
            ));
        }
    }

    #[tokio::test]
    async fn partial_start_proves_when_startup_and_driver_join() {
        let generation = Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel();
        let owner = generation.clone();
        let startup = tokio::spawn(async move {
            let _ = go_rx.await;
            owner.finish_startup();
        });
        generation
            .attach(TaskLabel::Startup, startup, false)
            .unwrap();
        let driver = tokio::spawn(engine_scope(generation.gate()).1);
        generation
            .attach(TaskLabel::ShutdownDriver, driver, false)
            .unwrap();

        let _ = go_tx.send(());
        generation.begin_stop();
        let outcome = generation.wait_stopped(Duration::from_secs(2)).await;
        match outcome {
            StopOutcome::Stopped(proof) => {
                assert_eq!(proof.generation_id(), generation.id());
                assert_eq!(proof.listener_join(), None);
                assert_eq!(proof.pruner_join(), None);
            }
            other => panic!("unexpected stop outcome: {other:?}"),
        }
    }

    #[tokio::test]
    async fn panicked_task_fails_closed_without_a_proof() {
        let generation = Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let startup = tokio::spawn(async {
            panic!("startup boom");
        });
        generation
            .attach(TaskLabel::Startup, startup, false)
            .unwrap();
        let driver = tokio::spawn(engine_scope(generation.gate()).1);
        generation
            .attach(TaskLabel::ShutdownDriver, driver, false)
            .unwrap();
        generation.finish_startup();
        generation.begin_stop();

        let outcome = generation.wait_stopped(Duration::from_secs(2)).await;
        assert!(matches!(outcome, StopOutcome::Failed { .. }));
    }

    #[tokio::test]
    async fn late_attach_is_retained_and_fails_closed() {
        let generation = Generation::reserve(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        generation.finish_startup();
        let late = tokio::spawn(async {});
        assert!(generation.attach(TaskLabel::Sidecar, late, true).is_err());
        generation.begin_stop();
        let outcome = generation.wait_stopped(Duration::from_secs(2)).await;
        assert!(matches!(
            outcome,
            StopOutcome::Failed {
                failure: FailureCode::LateTask,
                ..
            }
        ));
    }
}
