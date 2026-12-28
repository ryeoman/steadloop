pub mod event_hub;
pub mod scheduler;

use chrono::{DateTime, Utc};
use event_hub::{EventHub, SubscriptionInit};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use steadloop_core::{
    AgentEvent, AgentEventKind, BlockedReason, CheckKind, CheckOutcome, CheckRun, Checkpoint,
    CheckpointId, CheckpointProgress, CriterionState, ExecutionId, ExecutionRecord,
    ExecutionStatus, FailureKind, IntegrationCheck, IntegrationResult, IntegrationStrategy,
    LiveSessionSnapshot, ProjectRecord, ProviderHealthRecord, ProviderId, ProviderState, Result,
    SessionPhase, SteadloopConfig, SteadloopError, StreamPayload, SyncSnapshot, TaskConflictInfo,
    TaskId, TaskRecord, TaskSpec, TaskState, TestOutcome, TestSummary, UsageMetadata,
    WorktreeCleanupResult, failed_check_note, judge_check, keep_end, progress_from_events,
    progress_note_instructions, redact_secrets, truncate_utf8, unconfirmed_criteria_note,
};
use steadloop_providers::project_command::ProjectCommand;
use steadloop_providers::{AgentProvider, ExecutionRequest, ProviderStreamEvent};
use steadloop_router::TaskRouter;
use steadloop_storage::Storage;
use steadloop_worktree::{WorktreeManager, WorktreeSnapshot, check_copyable, copy_ignored_file};
use tokio::sync::{RwLock, broadcast, mpsc, watch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreemptionIntent {
    Cancel,
    PauseAndCheckpoint,
    HandoffTo {
        target: Option<ProviderId>,
        reason: Option<String>,
    },
    ShutdownHandoff,
}

struct ActiveRun {
    cancel_tx: watch::Sender<bool>,
    intent: Option<PreemptionIntent>,
}

pub struct RuntimeEngine {
    pub config: SteadloopConfig,
    pub storage: Storage,
    pub worktrees: WorktreeManager,
    pub router: TaskRouter,
    pub event_hub: EventHub,
    providers: HashMap<ProviderId, Arc<dyn AgentProvider>>,
    worker_id: String,
    worktree_lock: tokio::sync::Mutex<()>,
    commit_publish_lock: std::sync::Mutex<()>,
    active_runs: std::sync::Mutex<HashMap<TaskId, ActiveRun>>,
    in_flight_executions: std::sync::Mutex<HashSet<TaskId>>,
    runs_drained_notify: Arc<tokio::sync::Notify>,
    scheduler_notify: Arc<tokio::sync::Notify>,
    shutting_down: std::sync::atomic::AtomicBool,
    pending_overrides: std::sync::Mutex<HashMap<TaskId, ProviderId>>,
    bypass_max_handoffs: std::sync::Mutex<HashSet<TaskId>>,
    live_sessions: Arc<RwLock<HashMap<TaskId, LiveSessionSnapshot>>>,
    event_bus: broadcast::Sender<AgentEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyStatus {
    Ready,
    Waiting(Vec<TaskId>),
    BlockedByFailed(TaskId),
}

impl RuntimeEngine {
    pub fn new(
        config: SteadloopConfig,
        storage: Storage,
        providers: Vec<Arc<dyn AgentProvider>>,
    ) -> Self {
        let mut map = HashMap::new();
        for p in providers {
            map.insert(p.id(), p);
        }
        let without_commands = map.values().filter(|p| !p.can_run_commands());
        let router = TaskRouter::with_models(config.models.clone())
            .without_commands(without_commands.map(|p| p.id()));
        let event_hub = EventHub::new(config.sse_ring_buffer_size.max(1));
        let (event_bus, _) = broadcast::channel(512);
        Self {
            config,
            storage,
            worktrees: WorktreeManager::new(),
            router,
            event_hub,
            providers: map,
            worker_id: format!("steadloopd-{}", std::process::id()),
            worktree_lock: tokio::sync::Mutex::new(()),
            commit_publish_lock: std::sync::Mutex::new(()),
            active_runs: std::sync::Mutex::new(HashMap::new()),
            in_flight_executions: std::sync::Mutex::new(HashSet::new()),
            runs_drained_notify: Arc::new(tokio::sync::Notify::new()),
            scheduler_notify: Arc::new(tokio::sync::Notify::new()),
            shutting_down: std::sync::atomic::AtomicBool::new(false),
            pending_overrides: std::sync::Mutex::new(HashMap::new()),
            bypass_max_handoffs: std::sync::Mutex::new(HashSet::new()),
            live_sessions: Arc::new(RwLock::new(HashMap::new())),
            event_bus,
        }
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<AgentEvent> {
        self.event_bus.subscribe()
    }

    pub fn subscribe_stream_from(&self, last_event_id: Option<&str>) -> SubscriptionInit {
        self.event_hub.subscribe_from(last_event_id)
    }

    pub fn notify_scheduler(&self) {
        self.scheduler_notify.notify_one();
    }

    pub async fn graceful_shutdown(&self, mut force_now_rx: tokio::sync::oneshot::Receiver<()>) {
        use std::sync::atomic::Ordering;

        self.shutting_down.store(true, Ordering::SeqCst);
        self.event_hub.publish_daemon_shutting_down();

        let has_in_flight = || {
            !self
                .in_flight_executions
                .lock()
                .expect("in_flight_executions poisoned")
                .is_empty()
        };

        let mut forced = false;
        if has_in_flight() {
            let phase1_deadline =
                tokio::time::Instant::now() + Duration::from_secs(self.config.shutdown_drain_secs);
            loop {
                if !has_in_flight() {
                    return;
                }
                let notified = self.runs_drained_notify.notified();
                tokio::select! {
                    _ = notified => {}
                    _ = tokio::time::sleep_until(phase1_deadline) => {
                        break;
                    }
                    _ = &mut force_now_rx => {
                        forced = true;
                        break;
                    }
                }
            }
        }

        if !has_in_flight() {
            return;
        }

        let _ = forced;
        let active_ids: Vec<TaskId> = self
            .active_runs
            .lock()
            .expect("active_runs poisoned")
            .keys()
            .cloned()
            .collect();
        for id in active_ids {
            let _ = self.request_preemption(&id, PreemptionIntent::ShutdownHandoff);
        }

        let phase2_deadline =
            tokio::time::Instant::now() + Duration::from_secs(self.config.cancel_grace_secs + 2);
        while has_in_flight() {
            let notified = self.runs_drained_notify.notified();
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep_until(phase2_deadline) => {
                    break;
                }
            }
        }
    }

    pub async fn get_live_session(&self, task_id: &TaskId) -> Option<LiveSessionSnapshot> {
        self.live_sessions.read().await.get(task_id).cloned()
    }

    pub async fn list_active_sessions(&self) -> HashMap<String, LiveSessionSnapshot> {
        self.live_sessions
            .read()
            .await
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.clone()))
            .collect()
    }

    /// Drops the health of agents that are no longer set up, so that they don't show up in the app
    /// or get picked for a task.
    pub fn forget_removed_providers(&self) -> Result<()> {
        for record in self.storage.list_provider_health()? {
            if !self.providers.contains_key(&record.provider) {
                self.storage.delete_provider_health(&record.provider)?;
            }
        }
        Ok(())
    }

    pub async fn refresh_provider_health(&self) -> Result<Vec<ProviderHealthRecord>> {
        let mut probed = Vec::with_capacity(self.providers.len());
        for (pid, provider) in &self.providers {
            probed.push((pid.clone(), provider.health().await));
        }

        let out = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            let mut out = Vec::with_capacity(probed.len());
            for (pid, mut fresh) in probed {
                if let Some(existing) = self.storage.get_provider_health(&pid)? {
                    fresh.manually_disabled = existing.manually_disabled;
                    if existing.manually_disabled {
                        fresh.state = ProviderState::Unavailable;
                    } else if existing.state == ProviderState::RateLimited
                        && let Some(until) = existing.cooldown_until
                        && until > Utc::now()
                    {
                        fresh.state = ProviderState::RateLimited;
                        fresh.cooldown_until = Some(until);
                        fresh.last_error = existing.last_error.clone();
                    } else if existing.state == ProviderState::AuthRequired {
                        fresh.state = ProviderState::AuthRequired;
                        fresh.authenticated = false;
                        fresh.last_error = existing.last_error.clone();
                    } else if existing.state == ProviderState::Unavailable
                        // A CLI that was missing counts as available once it is found.
                        && existing.installed
                        && existing
                            .last_error
                            .as_deref()
                            .is_some_and(|e| !e.is_empty())
                    {
                        fresh.state = ProviderState::Unavailable;
                        fresh.last_error = existing.last_error.clone();
                    }
                }
                self.storage.upsert_provider_health(&fresh)?;
                out.push(fresh);
            }
            let all_health = self.storage.list_provider_health()?;
            self.event_hub
                .publish(StreamPayload::ProviderHealthUpdated(all_health));
            out
        };
        Ok(out)
    }

    pub async fn reset_provider_health(&self, pid: &ProviderId) -> Result<ProviderHealthRecord> {
        let mut fresh = if let Some(provider) = self.providers.get(pid) {
            provider.health().await
        } else {
            ProviderHealthRecord::unknown(pid.clone())
        };
        fresh.manually_disabled = false;
        fresh.cooldown_until = None;
        fresh.last_error = None;
        fresh.consecutive_failures = 0;
        {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            self.storage.upsert_provider_health(&fresh)?;
            let all_health = self.storage.list_provider_health()?;
            self.event_hub
                .publish(StreamPayload::ProviderHealthUpdated(all_health));
        }
        self.notify_scheduler();
        Ok(fresh)
    }

    pub fn set_provider_disabled(&self, pid: &ProviderId, disabled: bool) -> Result<()> {
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let mut record = self
            .storage
            .get_provider_health(pid)?
            .unwrap_or_else(|| ProviderHealthRecord::unknown(pid.clone()));
        record.manually_disabled = disabled;
        if disabled {
            record.state = ProviderState::Unavailable;
        } else {
            record.last_error = None;
            record.cooldown_until = None;
            record.consecutive_failures = 0;
            if matches!(
                record.state,
                ProviderState::Unavailable | ProviderState::AuthRequired
            ) {
                record.state = if record.authenticated {
                    ProviderState::Available
                } else {
                    ProviderState::Unknown
                };
            }
        }
        self.storage.upsert_provider_health(&record)?;
        let all_health = self.storage.list_provider_health()?;
        self.event_hub
            .publish(StreamPayload::ProviderHealthUpdated(all_health));
        if !disabled {
            self.notify_scheduler();
        }
        Ok(())
    }

    fn should_emit_conflicts_for_state(state: TaskState) -> bool {
        state.is_terminal()
            || matches!(
                state,
                TaskState::ReviewRequired | TaskState::Handoff | TaskState::Blocked
            )
    }

    fn publish_conflicts_updated(&self) {
        if let Ok(conflicts) = self.compute_task_conflicts() {
            self.event_hub
                .publish(StreamPayload::ConflictsUpdated(conflicts));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transition_and_publish(
        &self,
        id: &TaskId,
        new_state: TaskState,
        provider: Option<&ProviderId>,
        model: Option<&str>,
        error: Option<&str>,
        increment_attempt: bool,
        increment_handoff: bool,
    ) -> Result<TaskRecord> {
        let updated = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            let updated = self.storage.transition_task(
                id,
                new_state,
                provider,
                model,
                error,
                increment_attempt,
                increment_handoff,
            )?;
            self.event_hub
                .publish(StreamPayload::TaskUpdated(updated.clone()));
            updated
        };
        if Self::should_emit_conflicts_for_state(updated.state) {
            self.publish_conflicts_updated();
        }
        Ok(updated)
    }

    pub fn submit_task(&self, spec: &TaskSpec) -> Result<TaskRecord> {
        let task = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            let task = self.storage.create_task(spec)?;
            self.storage
                .append_audit_log("task_submitted", Some(task.id.as_str()), &task.title)?;
            self.event_hub
                .publish(StreamPayload::TaskUpdated(task.clone()));
            task
        };
        self.notify_scheduler();
        Ok(task)
    }

    fn request_preemption(&self, id: &TaskId, intent: PreemptionIntent) -> bool {
        let mut runs = self.active_runs.lock().expect("active_runs poisoned");
        if let Some(active) = runs.get_mut(id) {
            if !matches!(active.intent, Some(PreemptionIntent::Cancel)) {
                active.intent = Some(intent);
            }
            let _ = active.cancel_tx.send(true);
            true
        } else {
            false
        }
    }

    pub fn is_task_active(&self, id: &TaskId) -> bool {
        self.active_runs
            .lock()
            .expect("active_runs poisoned")
            .contains_key(id)
    }

    fn block_task_with_reason(
        &self,
        id: &TaskId,
        reason: BlockedReason,
        error: Option<&str>,
    ) -> Result<TaskRecord> {
        let updated = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            self.storage.transition_task(
                id,
                TaskState::Blocked,
                None,
                None,
                error,
                false,
                false,
            )?;
            self.storage.set_task_blocked_reason(id, Some(reason))?;
            let updated = self.storage.get_task(id)?;
            self.event_hub
                .publish(StreamPayload::TaskUpdated(updated.clone()));
            updated
        };
        self.publish_conflicts_updated();
        Ok(updated)
    }

    pub fn cancel_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let _ = self.request_preemption(id, PreemptionIntent::Cancel);
        self.transition_and_publish(
            id,
            TaskState::Cancelled,
            None,
            None,
            Some("cancelled by user"),
            false,
            false,
        )
    }

    pub fn pause_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if task.state.is_terminal() || task.state == TaskState::ReviewRequired {
            return Err(SteadloopError::InvalidStateTransition {
                from: task.state.to_string(),
                to: TaskState::Blocked.to_string(),
            });
        }
        if task.state == TaskState::Blocked {
            let updated = self.block_task_with_reason(
                id,
                BlockedReason::ManualPause,
                task.last_error.as_deref().or(Some("paused by user")),
            )?;
            self.storage
                .append_audit_log("task_paused", Some(id.as_str()), &updated.title)?;
            return Ok(updated);
        }
        if self.request_preemption(id, PreemptionIntent::PauseAndCheckpoint) {
            self.storage
                .append_audit_log("task_paused", Some(id.as_str()), &task.title)?;
            return Ok(task);
        }
        let updated =
            self.block_task_with_reason(id, BlockedReason::ManualPause, Some("paused by user"))?;
        self.storage
            .append_audit_log("task_paused", Some(id.as_str()), &updated.title)?;
        Ok(updated)
    }

    pub fn handoff_task(
        &self,
        id: &TaskId,
        target: Option<&str>,
        reason: Option<&str>,
    ) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if task.state.is_terminal() || task.state == TaskState::ReviewRequired {
            return Err(SteadloopError::InvalidStateTransition {
                from: task.state.to_string(),
                to: TaskState::Handoff.to_string(),
            });
        }
        let target_provider = target.map(ProviderId::parse);
        if let Some(ref pid) = target_provider {
            let health_records = self.storage.list_provider_health()?;
            let _ = self.router.select_provider_with_override(
                &task,
                &health_records,
                &[],
                Some(pid),
            )?;
        }

        if self.request_preemption(
            id,
            PreemptionIntent::HandoffTo {
                target: target_provider.clone(),
                reason: reason.map(str::to_string),
            },
        ) {
            let detail = reason.unwrap_or(&task.title);
            self.storage
                .append_audit_log("task_manual_handoff", Some(id.as_str()), detail)?;
            return Ok(task);
        }

        let next_state = match task.state {
            TaskState::Blocked
            | TaskState::Checkpointing
            | TaskState::Assigned
            | TaskState::Handoff => TaskState::Handoff,
            TaskState::Pending => TaskState::Pending,
            TaskState::Planning | TaskState::Running => TaskState::Blocked,
            TaskState::ReviewRequired
            | TaskState::Completed
            | TaskState::Failed
            | TaskState::Cancelled => unreachable!("rejected above"),
        };

        let updated = self.transition_and_publish(
            id,
            next_state,
            target_provider.as_ref(),
            None,
            reason,
            false,
            false,
        )?;
        let _ = self.storage.reset_cooldown_retry(id);

        self.bypass_max_handoffs
            .lock()
            .expect("bypass_max_handoffs poisoned")
            .insert(id.clone());
        if let Some(ref pid) = target_provider {
            self.pending_overrides
                .lock()
                .expect("pending_overrides poisoned")
                .insert(id.clone(), pid.clone());
        } else {
            self.pending_overrides
                .lock()
                .expect("pending_overrides poisoned")
                .remove(id);
        }

        let detail = reason.unwrap_or(&updated.title);
        self.storage
            .append_audit_log("task_manual_handoff", Some(id.as_str()), detail)?;

        Ok(updated)
    }

    pub fn resume_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if matches!(
            task.state,
            TaskState::Blocked | TaskState::Failed | TaskState::Cancelled
        ) {
            self.bypass_max_handoffs
                .lock()
                .expect("bypass_max_handoffs poisoned")
                .insert(id.clone());
            let _ = self.storage.reset_cooldown_retry(id);
            let updated = self.transition_and_publish(
                id,
                TaskState::Pending,
                None,
                None,
                None,
                false,
                false,
            )?;
            self.notify_scheduler();
            return Ok(updated);
        }
        Ok(task)
    }

    pub fn approve_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if task.state != TaskState::ReviewRequired {
            return Err(SteadloopError::InvalidStateTransition {
                from: task.state.to_string(),
                to: TaskState::Completed.to_string(),
            });
        }
        let updated =
            self.transition_and_publish(id, TaskState::Completed, None, None, None, false, false)?;
        self.append_task_log(id, "Task approved and marked Completed.");
        self.storage
            .append_audit_log("task_approved", Some(id.as_str()), &updated.title)?;
        self.notify_scheduler();
        Ok(updated)
    }

    pub fn integration_check(&self, id: &TaskId) -> Result<IntegrationCheck> {
        let task = self.storage.get_task(id)?;
        let wt = task
            .worktree_path
            .as_ref()
            .ok_or_else(|| SteadloopError::Worktree(format!("task {} has no worktree_path", id)))?;
        let mut check =
            self.worktrees
                .integration_check(&task.repo_path, wt, task.base_branch.as_deref())?;
        if self.worktrees.has_unmerged_start(
            &task.repo_path,
            &task.id,
            task.base_branch.as_deref(),
        )? {
            let titles: Vec<String> = self
                .dependencies_in_same_repo(&task)?
                .into_iter()
                .map(|d| format!("'{}'", d.title))
                .collect();
            check.warnings.push(format!(
                "Merging this also merges work it was built on that is not in {} yet, from {}.",
                check.base_branch,
                titles.join(", ")
            ));
        }
        Ok(check)
    }

    pub fn integrate_task(
        &self,
        id: &TaskId,
        strategy: IntegrationStrategy,
        approve_on_success: bool,
        commit_message: Option<&str>,
    ) -> Result<IntegrationResult> {
        let task = self.storage.get_task(id)?;
        if !matches!(task.state, TaskState::ReviewRequired | TaskState::Completed) {
            return Err(SteadloopError::Conflict(format!(
                "cannot integrate task {} in state {}; must be REVIEW_REQUIRED or COMPLETED",
                id, task.state
            )));
        }
        let wt = task
            .worktree_path
            .as_ref()
            .ok_or_else(|| SteadloopError::Worktree(format!("task {} has no worktree_path", id)))?;

        let pre_check_dirty = self
            .worktrees
            .integration_check(&task.repo_path, wt, task.base_branch.as_deref())
            .map(|c| c.worktree_dirty)
            .unwrap_or(false);

        let mut result = self.worktrees.integrate_worktree(
            &task.repo_path,
            wt,
            task.base_branch.as_deref(),
            strategy,
            commit_message,
        )?;

        if pre_check_dirty && result.merged {
            self.publish_conflicts_updated();
        }

        self.storage.append_audit_log(
            "task_integrated",
            Some(id.as_str()),
            &format!("{strategy:?}"),
        )?;

        if approve_on_success
            && task.state == TaskState::ReviewRequired
            && strategy != IntegrationStrategy::ExportPatch
        {
            self.approve_task(id)?;
            result.approved = true;
        }

        Ok(result)
    }

    pub fn cleanup_task_worktree(
        &self,
        id: &TaskId,
        delete_branch: bool,
    ) -> Result<WorktreeCleanupResult> {
        let task = self.storage.get_task(id)?;
        if !task.state.is_terminal() {
            return Err(SteadloopError::Conflict(format!(
                "cannot cleanup worktree for task {} in non-terminal state {}",
                id, task.state
            )));
        }

        let expected_parent = task.repo_path.join(".steadloop").join("worktrees");
        let fallback_wt = expected_parent.join(id.as_str());
        let wt = task.worktree_path.as_deref().unwrap_or(&fallback_wt);

        if wt.exists() {
            let canon_parent = expected_parent.canonicalize().map_err(|e| {
                SteadloopError::Worktree(format!(
                    "failed to canonicalize worktrees directory {}: {e}",
                    expected_parent.display()
                ))
            })?;
            let canon_wt = wt.canonicalize().map_err(|e| {
                SteadloopError::Worktree(format!(
                    "failed to canonicalize worktree path {}: {e}",
                    wt.display()
                ))
            })?;
            if !canon_wt.starts_with(&canon_parent) || canon_wt == canon_parent {
                return Err(SteadloopError::Worktree(format!(
                    "refusing to clean up worktree outside {}: {}",
                    expected_parent.display(),
                    wt.display()
                )));
            }
        }

        let res = self.worktrees.cleanup_worktree(
            &task.repo_path,
            wt,
            task.branch_name.as_deref(),
            delete_branch,
        )?;

        let updated = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            let updated = self.storage.clear_task_worktree(id, res.deleted_branch)?;
            self.event_hub
                .publish(StreamPayload::TaskUpdated(updated.clone()));
            updated
        };
        self.publish_conflicts_updated();

        self.storage
            .append_audit_log("worktree_cleaned", Some(id.as_str()), &updated.title)?;
        Ok(res)
    }

    pub fn request_changes(&self, id: &TaskId, feedback: &str) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if task.state != TaskState::ReviewRequired {
            return Err(SteadloopError::InvalidStateTransition {
                from: task.state.to_string(),
                to: TaskState::Pending.to_string(),
            });
        }
        self.follow_up_task(id, feedback)
    }

    pub fn follow_up_task(&self, id: &TaskId, message: &str) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if !matches!(
            task.state,
            TaskState::ReviewRequired
                | TaskState::Completed
                | TaskState::Blocked
                | TaskState::Failed
                | TaskState::Cancelled
        ) {
            return Err(SteadloopError::InvalidStateTransition {
                from: task.state.to_string(),
                to: TaskState::Pending.to_string(),
            });
        }
        let trimmed = message.trim();
        self.storage.append_task_feedback(id, trimmed)?;
        let updated =
            self.transition_and_publish(id, TaskState::Pending, None, None, None, false, false)?;
        if !trimmed.is_empty() {
            let clean_text = clean_field(trimmed);
            let prov = task
                .assigned_provider
                .clone()
                .unwrap_or(ProviderId::ClaudeCode);
            if let Ok(ev) = self.storage.append_execution_event(
                id,
                &ExecutionId::new(),
                task.attempt_count + 1,
                &prov,
                &AgentEventKind::UserMessage { text: clean_text },
            ) {
                let _ = self.event_bus.send(ev.clone());
                self.event_hub.publish(StreamPayload::AgentEvent(ev));
            }
            self.append_task_log(id, &format!("Follow-up: {trimmed}"));
        }
        self.storage
            .append_audit_log("task_follow_up", Some(id.as_str()), trimmed)?;
        self.notify_scheduler();
        Ok(updated)
    }

    pub fn archive_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let task = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            let task = self.storage.set_task_archived(id, Some(Utc::now()))?;
            self.event_hub
                .publish(StreamPayload::TaskUpdated(task.clone()));
            task
        };
        self.publish_conflicts_updated();
        Ok(task)
    }

    pub fn unarchive_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let task = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            let task = self.storage.set_task_archived(id, None)?;
            self.event_hub
                .publish(StreamPayload::TaskUpdated(task.clone()));
            task
        };
        self.publish_conflicts_updated();
        Ok(task)
    }

    pub fn add_project(
        &self,
        name: &str,
        repo_path: &Path,
        default_branch: Option<&str>,
    ) -> Result<ProjectRecord> {
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let proj = self.storage.add_project(name, repo_path, default_branch)?;
        self.event_hub
            .publish(StreamPayload::ProjectUpdated(proj.clone()));
        Ok(proj)
    }

    pub fn remove_project(&self, id_or_name: &str) -> Result<bool> {
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let existing = self
            .storage
            .list_projects()?
            .into_iter()
            .find(|p| p.id.as_str() == id_or_name || p.name == id_or_name);
        let removed = self.storage.remove_project(id_or_name)?;
        if removed && let Some(proj) = existing {
            self.event_hub.publish(StreamPayload::ProjectRemoved {
                id: proj.id.to_string(),
                repo_path: proj.repo_path,
            });
        }
        Ok(removed)
    }

    pub fn set_project_run_command(
        &self,
        id_or_name: &str,
        run_command: Option<&str>,
    ) -> Result<ProjectRecord> {
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let proj = self
            .storage
            .set_project_run_command(id_or_name, run_command)?;
        self.event_hub
            .publish(StreamPayload::ProjectUpdated(proj.clone()));
        Ok(proj)
    }

    /// Changes the setup and check commands that are given. A blank one is removed.
    pub fn set_project_checks(
        &self,
        id: &str,
        setup_command: Option<&str>,
        check_command: Option<&str>,
    ) -> Result<ProjectRecord> {
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let proj = self
            .storage
            .set_project_checks(id, setup_command, check_command)?;
        self.event_hub
            .publish(StreamPayload::ProjectUpdated(proj.clone()));
        Ok(proj)
    }

    /// Replaces the list of ignored files that task worktrees get a copy of.
    pub fn set_project_copy_files(&self, id: &str, files: &[String]) -> Result<ProjectRecord> {
        let mut wanted: Vec<String> = Vec::new();
        for file in files.iter().map(|f| f.trim()).filter(|f| !f.is_empty()) {
            if !wanted.iter().any(|w| w == file) {
                wanted.push(file.to_string());
            }
        }
        let project = self
            .storage
            .list_projects()?
            .into_iter()
            .find(|p| p.id.as_str() == id)
            .ok_or_else(|| SteadloopError::NotFound(format!("project {id}")))?;
        for file in &wanted {
            check_copyable(&project.repo_path, file)?;
        }
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let proj = self.storage.set_project_copy_files(id, &wanted)?;
        self.event_hub
            .publish(StreamPayload::ProjectUpdated(proj.clone()));
        Ok(proj)
    }

    pub fn compute_task_conflicts(&self) -> Result<HashMap<String, TaskConflictInfo>> {
        let tasks = self.storage.list_tasks(None)?;
        let mut by_repo: HashMap<PathBuf, Vec<(String, Vec<String>)>> = HashMap::new();

        for t in tasks {
            if t.archived_at.is_some() || t.state.is_terminal() {
                continue;
            }
            let Some(ref wt) = t.worktree_path else {
                continue;
            };
            let Ok(snap) = self.worktrees.inspect_worktree(wt) else {
                continue;
            };
            if snap.changed_files.is_empty() {
                continue;
            }
            let norm_repo = std::fs::canonicalize(&t.repo_path).unwrap_or(t.repo_path);
            let changed: Vec<String> = snap
                .changed_files
                .into_iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            by_repo
                .entry(norm_repo)
                .or_default()
                .push((t.id.to_string(), changed));
        }

        let mut out: HashMap<String, TaskConflictInfo> = HashMap::new();
        for entries in by_repo.values() {
            for i in 0..entries.len() {
                for j in (i + 1)..entries.len() {
                    let (id_a, files_a) = &entries[i];
                    let (id_b, files_b) = &entries[j];
                    let overlap: Vec<String> = files_a
                        .iter()
                        .filter(|f| files_b.contains(f))
                        .cloned()
                        .collect();
                    if overlap.is_empty() {
                        continue;
                    }
                    for (self_id, other_id) in [(id_a, id_b), (id_b, id_a)] {
                        let info = out
                            .entry(self_id.clone())
                            .or_insert_with(|| TaskConflictInfo {
                                conflicting_task_ids: Vec::new(),
                                overlapping_files: Vec::new(),
                            });
                        if !info.conflicting_task_ids.contains(other_id) {
                            info.conflicting_task_ids.push(other_id.clone());
                        }
                        for f in &overlap {
                            if !info.overlapping_files.contains(f) {
                                info.overlapping_files.push(f.clone());
                            }
                        }
                        info.overlapping_files.sort();
                    }
                }
            }
        }

        Ok(out)
    }

    pub async fn sync_snapshot(&self) -> Result<SyncSnapshot> {
        let (epoch, stream_seq, tasks, projects, providers) = {
            let _guard = self
                .commit_publish_lock
                .lock()
                .expect("commit_publish_lock poisoned");
            (
                self.event_hub.epoch().to_string(),
                self.event_hub.current_seq(),
                self.storage.list_tasks(None)?,
                self.storage.list_projects()?,
                self.storage.list_provider_health()?,
            )
        };
        let active_sessions = self.list_active_sessions().await;
        let conflicts = self.compute_task_conflicts()?;
        Ok(SyncSnapshot {
            epoch,
            stream_seq,
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            tasks,
            projects,
            providers,
            active_sessions,
            conflicts,
        })
    }

    pub fn task_log_path(&self, task_id: &TaskId) -> PathBuf {
        self.config
            .home_dir
            .join("logs")
            .join(format!("{}.log", task_id.as_str()))
    }

    fn append_task_log(&self, task_id: &TaskId, line: &str) {
        use std::io::Write;
        let path = self.task_log_path(task_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let ts = Utc::now().format("%H:%M:%S");
            let _ = writeln!(file, "[{ts}] {line}");
        }
    }

    pub fn read_task_logs(&self, task_id: &TaskId, offset: usize) -> Result<(String, usize)> {
        let path = self.task_log_path(task_id);
        if !path.exists() {
            return Ok((String::new(), 0));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| SteadloopError::Storage(format!("failed to read task log: {e}")))?;
        let total = bytes.len();
        let start = offset.min(total);
        let chunk = String::from_utf8_lossy(&bytes[start..]).to_string();
        Ok((chunk, total))
    }

    /// Scans SQLite on daemon startup for orphaned RUNNING/CHECKPOINTING tasks,
    /// snapshots their Git worktrees, and transitions them to HANDOFF or BLOCKED.
    pub fn reconcile_on_startup(&self) -> Result<Vec<TaskRecord>> {
        let orphans = self.storage.find_orphaned_running_tasks()?;
        let mut reconciled = Vec::new();

        for task in orphans {
            self.storage.clear_lease_force(&task.id)?;
            self.storage.mark_running_executions_interrupted(&task.id)?;
            if let Some(prov) = task.assigned_provider.clone() {
                let _ = self.storage.append_execution_event(
                    &task.id,
                    &ExecutionId::new(),
                    task.attempt_count,
                    &prov,
                    &AgentEventKind::SessionFinished {
                        status: ExecutionStatus::Failed,
                        duration_ms: 0,
                        error: Some("daemon restarted while task was in flight".into()),
                    },
                );
            }
            if let Some(ref wt_path) = task.worktree_path
                && wt_path.exists()
            {
                let snap = self.worktrees.inspect_worktree(wt_path)?;
                let cp = self.new_checkpoint(
                    &task,
                    task.assigned_provider.clone(),
                    task.assigned_model.clone(),
                    snap,
                    "Recovered partial work after daemon interruption.".to_string(),
                    "Inspect worktree diff and continue remaining work.",
                    Some(FailureKind::CliCrash),
                    Some("daemon restarted while task was in flight".into()),
                )?;
                self.storage.save_checkpoint(&cp)?;
                if task.state == TaskState::Running {
                    let _ = self.transition_and_publish(
                        &task.id,
                        TaskState::Checkpointing,
                        None,
                        None,
                        Some("daemon crash recovery"),
                        false,
                        false,
                    )?;
                }
                let updated = self.transition_and_publish(
                    &task.id,
                    TaskState::Handoff,
                    None,
                    None,
                    Some("recovered on startup"),
                    false,
                    true,
                )?;
                reconciled.push(updated);
                continue;
            }

            let updated = self.block_task_with_reason(
                &task.id,
                BlockedReason::MissingWorktree,
                Some("orphaned task missing worktree"),
            )?;
            reconciled.push(updated);
        }

        Ok(reconciled)
    }

    /// Snapshots the worktree together with the progress its agents made. `stopped_because` and
    /// `next_step` are the fallback text for when no agent reported anything.
    #[allow(clippy::too_many_arguments)]
    fn new_checkpoint(
        &self,
        task: &TaskRecord,
        previous_provider: Option<ProviderId>,
        previous_model: Option<String>,
        snap: WorktreeSnapshot,
        stopped_because: String,
        next_step: &str,
        failure_kind: Option<FailureKind>,
        error_summary: Option<String>,
    ) -> Result<Checkpoint> {
        let progress = self.collect_progress(task)?;
        let mut completed_summary = stopped_because;
        if !progress.completed_steps.is_empty() {
            completed_summary.push_str(&format!(
                " Reported done: {}.",
                progress.completed_steps.join("; ")
            ));
        }
        let mut remaining_work = next_step.to_string();
        let open: Vec<&str> = progress
            .criteria
            .iter()
            .filter(|c| c.state != CriterionState::Met)
            .map(|c| c.criterion.as_str())
            .collect();
        if !open.is_empty() {
            remaining_work.push_str(&format!(
                " Criteria not reported as met: {}.",
                open.join("; ")
            ));
        }
        Ok(Checkpoint {
            id: CheckpointId::new(),
            task_id: task.id.clone(),
            attempt_number: task.attempt_count,
            previous_provider,
            previous_model,
            worktree_path: snap.worktree_path,
            branch_name: snap.branch_name,
            base_commit_sha: snap.base_commit_sha,
            git_status: snap.status_porcelain,
            changed_files: snap.changed_files,
            diff_stat: snap.diff_stat,
            diff_excerpt: snap.diff_excerpt,
            completed_summary,
            remaining_work,
            failure_kind,
            error_summary,
            progress,
            created_at: Utc::now(),
        })
    }

    /// How far the task got, worked out from its events so far.
    pub fn collect_progress(&self, task: &TaskRecord) -> Result<CheckpointProgress> {
        let mut events: Vec<AgentEvent> = Vec::new();
        loop {
            let after = events.last().map_or(0, |e| e.seq);
            let page = self.storage.list_execution_events(&task.id, after, 1000)?;
            if page.is_empty() {
                break;
            }
            events.extend(page);
        }
        Ok(progress_from_events(&events, &task.acceptance_criteria))
    }

    pub fn check_dependencies(&self, task: &TaskRecord) -> Result<DependencyStatus> {
        if task.depends_on.is_empty() {
            return Ok(DependencyStatus::Ready);
        }
        let mut waiting = Vec::new();
        for dep_id in &task.depends_on {
            let dep = self.storage.get_task(dep_id)?;
            match dep.state {
                TaskState::Completed => {}
                TaskState::Failed | TaskState::Cancelled => {
                    return Ok(DependencyStatus::BlockedByFailed(dep_id.clone()));
                }
                _ => waiting.push(dep_id.clone()),
            }
        }
        if waiting.is_empty() {
            Ok(DependencyStatus::Ready)
        } else {
            Ok(DependencyStatus::Waiting(waiting))
        }
    }

    /// Runs one of the project's commands in the task's worktree and records the result as an
    /// event. Returns `None` if the run was cancelled.
    async fn run_project_command(
        &self,
        task: &TaskRecord,
        exec_id: &ExecutionId,
        provider: &ProviderId,
        worktree: &Path,
        (kind, command): (CheckKind, &str),
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<Option<CheckRun>> {
        let record = async |kind| {
            record_and_broadcast_event(
                &self.storage,
                &self.live_sessions,
                &self.event_bus,
                &self.event_hub,
                &task.id,
                exec_id,
                task.attempt_count,
                provider,
                kind,
            )
            .await
        };
        record(AgentEventKind::CheckStarted {
            check: kind,
            command: command.to_string(),
        })
        .await?;
        self.append_task_log(&task.id, &format!("Steadloop runs `{command}`"));

        let ended = ProjectCommand {
            command,
            worktree,
            timeout: Duration::from_secs(self.config.check_timeout_secs),
            cancel_grace: Duration::from_secs(self.config.cancel_grace_secs),
            billing: &self.config.billing,
            log_path: &self.task_log_path(&task.id),
        }
        .run(cancel_rx)
        .await;
        let (outcome, exit_code, summary, output, duration) = match ended {
            Ok(None) => return Ok(None),
            Ok(Some(end)) => {
                let (outcome, summary) = judge_check(end.exit_code, end.timed_out, &end.output);
                (outcome, end.exit_code, summary, end.output, end.duration)
            }
            Err(e) => (
                CheckOutcome::CouldNotRun,
                None,
                e.to_string(),
                String::new(),
                Duration::ZERO,
            ),
        };
        let run = CheckRun {
            kind,
            command: redact_secrets(command),
            outcome,
            exit_code,
            summary: redact_secrets(&summary),
            output: keep_end(&redact_secrets(output.trim_end()), MAX_CHECK_OUTPUT_BYTES),
            duration_ms: duration.as_millis() as u64,
            attempt_number: task.attempt_count,
            finished_at: Utc::now(),
        };
        self.append_task_log(
            &task.id,
            &format!("`{command}` ended: {outcome:?} ({})", run.summary),
        );
        record(AgentEventKind::CheckFinished { run: run.clone() }).await?;
        Ok(Some(run))
    }

    /// The tasks whose work this one starts from.
    fn dependencies_in_same_repo(&self, task: &TaskRecord) -> Result<Vec<TaskRecord>> {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let repo = real(&task.repo_path);
        let mut found = Vec::new();
        for id in &task.depends_on {
            let dep = self.storage.get_task(id)?;
            if real(&dep.repo_path) == repo {
                found.push(dep);
            }
        }
        Ok(found)
    }

    pub async fn dispatch_ready_dependents(self: &Arc<Self>, completed_id: &TaskId) -> Result<()> {
        let dependents = self.storage.list_dependent_tasks(completed_id)?;
        for dep in dependents {
            if dep.state == TaskState::Pending
                && matches!(self.check_dependencies(&dep)?, DependencyStatus::Ready)
            {
                let engine = Arc::clone(self);
                let tid = dep.id.clone();
                tokio::spawn(async move {
                    if let Err(e) = engine.run_task_to_settlement(&tid).await {
                        engine.append_task_log(
                            &tid,
                            &format!("dependent task execution failed: {e}"),
                        );
                    }
                });
            }
        }
        Ok(())
    }

    pub async fn run_task_to_settlement(&self, task_id: &TaskId) -> Result<TaskRecord> {
        self.run_task_with_depth(task_id, 0).await
    }

    /// Dispatches all `PENDING` and `HANDOFF` tasks concurrently across isolated Git worktrees,
    /// bounded by `max_concurrency`.
    pub async fn run_pending_parallel(
        self: &Arc<Self>,
        max_concurrency: usize,
    ) -> Result<Vec<TaskRecord>> {
        let mut tasks = self.storage.list_tasks(Some(TaskState::Pending))?;
        tasks.extend(self.storage.list_tasks(Some(TaskState::Handoff))?);

        let sem = Arc::new(tokio::sync::Semaphore::new(max_concurrency.max(1)));
        let mut set = tokio::task::JoinSet::new();

        for task in tasks {
            let engine = Arc::clone(self);
            let permit = sem
                .clone()
                .acquire_owned()
                .await
                .map_err(|e| SteadloopError::Provider(format!("semaphore closed: {e}")))?;
            set.spawn(async move {
                let _permit = permit;
                engine.run_task_to_settlement(&task.id).await
            });
        }

        let mut results = Vec::new();
        while let Some(joined) = set.join_next().await {
            let res =
                joined.map_err(|e| SteadloopError::Provider(format!("task panicked: {e}")))??;
            results.push(res);
        }
        Ok(results)
    }

    pub async fn run_task_with_depth(
        &self,
        task_id: &TaskId,
        delegation_depth: u32,
    ) -> Result<TaskRecord> {
        if delegation_depth >= self.config.max_delegation_depth {
            return Err(SteadloopError::RecursionLimitExceeded {
                depth: delegation_depth,
                max_depth: self.config.max_delegation_depth,
            });
        }

        let pre_task = self.storage.get_task(task_id)?;
        match self.check_dependencies(&pre_task)? {
            DependencyStatus::Ready => {}
            DependencyStatus::Waiting(_) => return Ok(pre_task),
            DependencyStatus::BlockedByFailed(dep_id) => {
                return self.block_task_with_reason(
                    task_id,
                    BlockedReason::DependencyFailed,
                    Some(&format!("upstream dependency {dep_id} did not complete")),
                );
            }
        }

        let pid = std::process::id();
        self.storage.acquire_lease(
            task_id,
            &self.worker_id,
            pid,
            self.config.lease_duration_secs,
        )?;

        struct InFlightGuard<'a> {
            engine: &'a RuntimeEngine,
            task_id: TaskId,
        }
        impl Drop for InFlightGuard<'_> {
            fn drop(&mut self) {
                self.engine
                    .in_flight_executions
                    .lock()
                    .expect("in_flight_executions poisoned")
                    .remove(&self.task_id);
                self.engine.runs_drained_notify.notify_waiters();
            }
        }
        self.in_flight_executions
            .lock()
            .expect("in_flight_executions poisoned")
            .insert(task_id.clone());
        let _in_flight_guard = InFlightGuard {
            engine: self,
            task_id: task_id.clone(),
        };

        let res = self.execute_loop(task_id, delegation_depth).await;
        let _ = self.storage.release_lease(task_id, &self.worker_id);
        res
    }

    async fn execute_loop(&self, task_id: &TaskId, delegation_depth: u32) -> Result<TaskRecord> {
        let mut excluded: Vec<ProviderId> = Vec::new();
        let mut transient_retries_on_current: u32 = 0;

        loop {
            let task = self.storage.get_task(task_id)?;
            if task.state.is_terminal() || task.state == TaskState::ReviewRequired {
                return Ok(task);
            }
            if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                if matches!(task.state, TaskState::Assigned | TaskState::Running) {
                    self.transition_and_publish(
                        task_id,
                        TaskState::Checkpointing,
                        None,
                        None,
                        Some("daemon shutdown"),
                        false,
                        false,
                    )?;
                    return self.transition_and_publish(
                        task_id,
                        TaskState::Handoff,
                        None,
                        None,
                        Some("daemon shutdown"),
                        false,
                        false,
                    );
                }
                return Ok(task);
            }
            let bypass_handoff_limit = self
                .bypass_max_handoffs
                .lock()
                .expect("bypass_max_handoffs poisoned")
                .remove(task_id);
            if !bypass_handoff_limit && task.handoff_count >= self.config.max_handoffs {
                return self.block_task_with_reason(
                    task_id,
                    BlockedReason::MaxHandoffsReached,
                    Some("max handoffs reached"),
                );
            }

            let dependencies = self.dependencies_in_same_repo(&task)?;
            let dependency_ids: Vec<TaskId> = dependencies.iter().map(|d| d.id.clone()).collect();
            let (wt_info, wt_is_new) = {
                let _wt_guard = self.worktree_lock.lock().await;
                let existed = task.worktree_path.as_ref().is_some_and(|p| p.exists());
                if !existed
                    && let Err(e) = self.worktrees.prepare_start(
                        &task.repo_path,
                        &task.id,
                        task.base_branch.as_deref(),
                        &dependency_ids,
                    )
                {
                    let SteadloopError::Conflict(msg) = e else {
                        return Err(e);
                    };
                    return self.block_task_with_reason(
                        task_id,
                        BlockedReason::DependencyConflict,
                        Some(&format!(
                            "Can't start: {msg}. Merge the finished tasks into the base branch, \
                             then resume this one."
                        )),
                    );
                }
                let info = self.worktrees.ensure_task_worktree(
                    &task.repo_path,
                    &task.id,
                    task.base_branch.as_deref(),
                )?;
                (info, !existed)
            };
            let project = self.storage.project_for_repo(&task.repo_path)?;
            let setup_command = project.as_ref().and_then(|p| p.setup_command.as_deref());
            let check_command = project.as_ref().and_then(|p| p.check_command.as_deref());
            if task.worktree_path.is_none() {
                self.storage.set_task_worktree(
                    &task.id,
                    &wt_info.worktree_path,
                    &wt_info.branch_name,
                )?;
            }

            let health_records = self.storage.list_provider_health()?;
            let preferred_override = self
                .pending_overrides
                .lock()
                .expect("pending_overrides poisoned")
                .remove(task_id);
            let decision = match self.router.select_provider_with_override(
                &task,
                &health_records,
                &excluded,
                preferred_override.as_ref(),
            ) {
                Ok(d) => d,
                Err(e) => {
                    if let SteadloopError::NoRoutableProvider { reason, .. } = &e {
                        return self.block_task_with_reason(task_id, *reason, Some(&e.to_string()));
                    }
                    return self.transition_and_publish(
                        task_id,
                        TaskState::Blocked,
                        None,
                        None,
                        Some(&e.to_string()),
                        false,
                        false,
                    );
                }
            };

            let Some(provider) = self.providers.get(&decision.provider) else {
                excluded.push(decision.provider);
                continue;
            };

            let _task = self.transition_and_publish(
                task_id,
                TaskState::Assigned,
                Some(&decision.provider),
                decision.model.as_deref(),
                None,
                false,
                false,
            )?;

            let task = self.transition_and_publish(
                task_id,
                TaskState::Running,
                Some(&decision.provider),
                decision.model.as_deref(),
                None,
                true,
                false,
            )?;

            self.append_task_log(
                task_id,
                &format!(
                    "Assigned to {} (model: {}) — starting attempt #{}",
                    decision.provider,
                    decision.model.as_deref().unwrap_or("default"),
                    task.attempt_count
                ),
            );

            let mut latest_cp = self.storage.latest_checkpoint(task_id)?;
            if let Some(cp) = latest_cp.as_mut() {
                // A run that ended in review saves no checkpoint, so this one may be behind.
                cp.progress = self.collect_progress(&task)?;
            }
            let prev_changed_files_len = latest_cp
                .as_ref()
                .map(|c| c.changed_files.len())
                .unwrap_or(0);
            let prompt = build_prompt(&task, &dependencies, latest_cp.as_ref(), check_command);
            let exec_id = ExecutionId::new();
            let started_at = Utc::now();
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let model_label = decision
                .model
                .clone()
                .unwrap_or_else(|| "default".to_string());

            // Create in-flight execution record & live session snapshot
            self.storage.save_execution(&ExecutionRecord {
                id: exec_id.clone(),
                task_id: task.id.clone(),
                provider: decision.provider.clone(),
                model: model_label.clone(),
                status: ExecutionStatus::Running,
                failure_kind: None,
                output: String::new(),
                changed_files: vec![],
                duration_ms: 0,
                attempt_number: task.attempt_count,
                provider_session_id: None,
                pid: None,
                started_at,
                finished_at: None,
            })?;

            {
                let mut sessions = self.live_sessions.write().await;
                sessions.insert(
                    task.id.clone(),
                    LiveSessionSnapshot {
                        task_id: task.id.clone(),
                        execution_id: exec_id.clone(),
                        attempt_number: task.attempt_count,
                        provider: decision.provider.clone(),
                        model: model_label.clone(),
                        provider_session_id: None,
                        pid: None,
                        phase: SessionPhase::Initializing,
                        current_activity: format!(
                            "Starting {} ({})",
                            decision.provider, model_label
                        ),
                        started_at,
                        last_event_at: started_at,
                        tool_calls_count: 0,
                        last_seq: self.storage.latest_event_seq(task_id).unwrap_or(0),
                        usage: None,
                    },
                );
            }

            // Emit initial UserMessage once at the start of the session
            let existing_seq = self.storage.latest_event_seq(task_id).unwrap_or(0);
            if existing_seq == 0 {
                let _ = record_and_broadcast_event(
                    &self.storage,
                    &self.live_sessions,
                    &self.event_bus,
                    &self.event_hub,
                    task_id,
                    &exec_id,
                    task.attempt_count,
                    &decision.provider,
                    AgentEventKind::UserMessage {
                        text: task.prompt.clone(),
                    },
                )
                .await;
            }

            let (event_tx, event_rx) = mpsc::unbounded_channel::<ProviderStreamEvent>();
            let consumer_handle = spawn_event_consumer(
                self.storage.clone(),
                self.live_sessions.clone(),
                self.event_bus.clone(),
                self.event_hub.clone(),
                task.id.clone(),
                exec_id.clone(),
                task.attempt_count,
                decision.provider.clone(),
                event_rx,
            );

            let req = ExecutionRequest {
                task_id: task.id.clone(),
                execution_id: exec_id.clone(),
                role: task.role,
                model: decision.model.clone(),
                effort: task.effort,
                prompt,
                worktree_path: wt_info.worktree_path.clone(),
                timeout: Duration::from_secs(self.config.execution_timeout_secs),
                billing_policy: self.config.billing.clone(),
                delegation_depth,
                max_delegation_depth: self.config.max_delegation_depth,
                cancel_grace_secs: self.config.cancel_grace_secs,
                log_path: Some(self.task_log_path(task_id)),
                event_tx: Some(event_tx),
            };

            struct ActiveRunGuard<'a> {
                engine: &'a RuntimeEngine,
                task_id: TaskId,
            }
            impl Drop for ActiveRunGuard<'_> {
                fn drop(&mut self) {
                    if let Ok(mut runs) = self.engine.active_runs.lock() {
                        runs.remove(&self.task_id);
                    }
                }
            }

            {
                let mut runs = self.active_runs.lock().expect("active_runs poisoned");
                runs.insert(
                    task.id.clone(),
                    ActiveRun {
                        cancel_tx,
                        intent: None,
                    },
                );
            }
            let active_run_guard = ActiveRunGuard {
                engine: self,
                task_id: task.id.clone(),
            };

            for file in project.iter().flat_map(|p| &p.copy_files) {
                match copy_ignored_file(&task.repo_path, &wt_info.worktree_path, file) {
                    Ok(true) => self.append_task_log(task_id, &format!("Copied {file}")),
                    Ok(false) => {}
                    Err(e) => self.append_task_log(task_id, &format!("Did not copy {file}: {e}")),
                }
            }

            if let Some(command) = setup_command
                && (wt_is_new || !setup_is_done(&self.collect_progress(&task)?, command))
                && let Some(run) = self
                    .run_project_command(
                        &task,
                        &exec_id,
                        &decision.provider,
                        &wt_info.worktree_path,
                        (CheckKind::Setup, command),
                        cancel_rx.clone(),
                    )
                    .await?
                && let Some(note) = failed_check_note(&run)
            {
                // An agent would spend its quota in a worktree where nothing can run.
                drop(active_run_guard);
                drop(req);
                let _ = consumer_handle.await;
                self.storage.save_execution(&ExecutionRecord {
                    id: exec_id.clone(),
                    task_id: task.id.clone(),
                    provider: decision.provider.clone(),
                    model: model_label.clone(),
                    status: ExecutionStatus::Failed,
                    failure_kind: None,
                    output: run.output,
                    changed_files: vec![],
                    duration_ms: run.duration_ms,
                    attempt_number: task.attempt_count,
                    provider_session_id: None,
                    pid: None,
                    started_at,
                    finished_at: Some(run.finished_at),
                })?;
                let msg = format!("{note} No agent was started. Fix it, then resume the task.");
                let _ = record_and_broadcast_event(
                    &self.storage,
                    &self.live_sessions,
                    &self.event_bus,
                    &self.event_hub,
                    task_id,
                    &exec_id,
                    task.attempt_count,
                    &decision.provider,
                    AgentEventKind::SessionFinished {
                        status: ExecutionStatus::Failed,
                        duration_ms: run.duration_ms,
                        error: Some(msg.clone()),
                    },
                )
                .await;
                self.live_sessions.write().await.remove(task_id);
                if self.storage.get_task(task_id)?.state == TaskState::Cancelled {
                    return self.storage.get_task(task_id);
                }
                return self.block_task_with_reason(
                    task_id,
                    BlockedReason::SetupFailed,
                    Some(&msg),
                );
            }

            // Guard against shutdown, cancel, pause, or handoff arriving between Running transition and provider.execute().
            let current_task = self.storage.get_task(task_id)?;
            let shutting_down = self.shutting_down.load(std::sync::atomic::Ordering::SeqCst);
            let preempted = *cancel_rx.borrow();
            if shutting_down || preempted || current_task.state != TaskState::Running {
                let preemption = self
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned")
                    .remove(task_id)
                    .and_then(|r| r.intent);
                drop(active_run_guard);
                drop(req);
                let _ = consumer_handle.await;

                let (exec_status, exec_err) =
                    if matches!(preemption, Some(PreemptionIntent::ShutdownHandoff))
                        || shutting_down
                    {
                        (
                            ExecutionStatus::Failed,
                            Some("daemon shutting down".to_string()),
                        )
                    } else if matches!(preemption, Some(PreemptionIntent::Cancel))
                        || current_task.state == TaskState::Cancelled
                    {
                        (
                            ExecutionStatus::Cancelled,
                            Some("execution cancelled".to_string()),
                        )
                    } else {
                        (
                            ExecutionStatus::Cancelled,
                            Some("preempted before execution".to_string()),
                        )
                    };

                let _ = self.storage.save_execution(&ExecutionRecord {
                    id: exec_id.clone(),
                    task_id: task.id.clone(),
                    provider: decision.provider.clone(),
                    model: model_label.clone(),
                    status: exec_status,
                    failure_kind: None,
                    output: String::new(),
                    changed_files: vec![],
                    duration_ms: 0,
                    attempt_number: task.attempt_count,
                    provider_session_id: None,
                    pid: None,
                    started_at,
                    finished_at: Some(Utc::now()),
                });
                let _ = record_and_broadcast_event(
                    &self.storage,
                    &self.live_sessions,
                    &self.event_bus,
                    &self.event_hub,
                    task_id,
                    &exec_id,
                    task.attempt_count,
                    &decision.provider,
                    AgentEventKind::SessionFinished {
                        status: exec_status,
                        duration_ms: 0,
                        error: exec_err,
                    },
                )
                .await;
                self.live_sessions.write().await.remove(task_id);

                if current_task.state == TaskState::Cancelled
                    || matches!(preemption, Some(PreemptionIntent::Cancel))
                {
                    if current_task.state != TaskState::Cancelled {
                        return self.transition_and_publish(
                            task_id,
                            TaskState::Cancelled,
                            None,
                            None,
                            Some("cancelled by user"),
                            false,
                            false,
                        );
                    }
                    return Ok(current_task);
                }
                if shutting_down || matches!(preemption, Some(PreemptionIntent::ShutdownHandoff)) {
                    if current_task.state == TaskState::Running {
                        self.transition_and_publish(
                            task_id,
                            TaskState::Checkpointing,
                            None,
                            None,
                            Some("daemon shutdown"),
                            false,
                            false,
                        )?;
                        return self.transition_and_publish(
                            task_id,
                            TaskState::Handoff,
                            None,
                            None,
                            Some("daemon shutdown"),
                            false,
                            false,
                        );
                    }
                    return Ok(current_task);
                }
                match preemption {
                    Some(PreemptionIntent::PauseAndCheckpoint)
                        if current_task.state == TaskState::Running =>
                    {
                        self.transition_and_publish(
                            task_id,
                            TaskState::Checkpointing,
                            None,
                            None,
                            Some("paused by user"),
                            false,
                            false,
                        )?;
                        return self.block_task_with_reason(
                            task_id,
                            BlockedReason::ManualPause,
                            Some("paused by user"),
                        );
                    }
                    Some(PreemptionIntent::HandoffTo { target, reason })
                        if current_task.state == TaskState::Running =>
                    {
                        let reason_msg =
                            reason.unwrap_or_else(|| "manual handoff requested".to_string());
                        self.transition_and_publish(
                            task_id,
                            TaskState::Checkpointing,
                            None,
                            None,
                            Some(&reason_msg),
                            false,
                            false,
                        )?;
                        self.transition_and_publish(
                            task_id,
                            TaskState::Handoff,
                            target.as_ref(),
                            None,
                            Some(&reason_msg),
                            false,
                            true,
                        )?;
                        self.bypass_max_handoffs
                            .lock()
                            .expect("bypass_max_handoffs poisoned")
                            .insert(task.id.clone());
                        if let Some(t) = target {
                            excluded.retain(|p| p != &t);
                            self.pending_overrides
                                .lock()
                                .expect("pending_overrides poisoned")
                                .insert(task.id.clone(), t);
                        } else {
                            let health_records = self.storage.list_provider_health()?;
                            let mut candidate_excluded = excluded.clone();
                            candidate_excluded.push(decision.provider.clone());
                            if self
                                .router
                                .select_provider_with_override(
                                    &current_task,
                                    &health_records,
                                    &candidate_excluded,
                                    None,
                                )
                                .is_ok()
                            {
                                excluded.push(decision.provider.clone());
                            }
                        }
                        continue;
                    }
                    _ => return Ok(current_task),
                }
            }

            let fingerprint_before = self
                .worktrees
                .content_fingerprint(&wt_info.worktree_path)
                .ok();
            let result = provider.execute(req, cancel_rx.clone()).await?;
            let _ = consumer_handle.await;
            let finished_at = Utc::now();
            let snap = self.worktrees.inspect_worktree(&wt_info.worktree_path)?;
            // Compared before the checks run, because those may write files too.
            let files_unchanged = fingerprint_before.is_some()
                && fingerprint_before
                    == self
                        .worktrees
                        .content_fingerprint(&wt_info.worktree_path)
                        .ok();

            // The run stays active meanwhile, so it can still be cancelled, paused or handed off.
            let mut check_run = None;
            if let Some(command) = check_command
                && result.status == ExecutionStatus::Succeeded
                && !*cancel_rx.borrow()
                && self
                    .worktrees
                    .has_task_changes(
                        &task.repo_path,
                        &wt_info.worktree_path,
                        task.base_branch.as_deref(),
                    )
                    .unwrap_or(true)
            {
                check_run = self
                    .run_project_command(
                        &task,
                        &exec_id,
                        &decision.provider,
                        &wt_info.worktree_path,
                        (CheckKind::Check, command),
                        cancel_rx.clone(),
                    )
                    .await?;
            }

            let preemption = self
                .active_runs
                .lock()
                .expect("active_runs poisoned")
                .remove(task_id)
                .and_then(|r| r.intent);
            drop(active_run_guard);

            if result.status == ExecutionStatus::Succeeded
                || snap.changed_files.len() > prev_changed_files_len
            {
                let _ = self.storage.reset_cooldown_retry(task_id);
            }

            let current_task_state = self.storage.get_task(task_id)?.state;
            let is_cancelled = matches!(preemption, Some(PreemptionIntent::Cancel))
                || current_task_state == TaskState::Cancelled
                || (result.status == ExecutionStatus::Cancelled && preemption.is_none());
            let is_shutdown_handoff = matches!(preemption, Some(PreemptionIntent::ShutdownHandoff));

            let effective_status = if is_cancelled {
                ExecutionStatus::Cancelled
            } else if is_shutdown_handoff {
                ExecutionStatus::Failed
            } else if preemption.is_some() {
                ExecutionStatus::Cancelled
            } else {
                result.status
            };
            let effective_failure_kind = if is_cancelled || preemption.is_some() {
                None
            } else {
                result.error_kind
            };
            let effective_error_msg = if is_cancelled {
                Some("execution cancelled".to_string())
            } else if is_shutdown_handoff {
                Some("daemon shutting down".to_string())
            } else {
                result.error_message.clone()
            };

            // A clean exit does not prove that the agent did anything: the CLIs also exit 0 when
            // their edits were denied.
            let no_change_note = if effective_status == ExecutionStatus::Succeeded
                && task.role.expects_file_changes()
                && files_unchanged
            {
                Some(format!(
                    "{} finished without changing any files",
                    decision.provider
                ))
            } else {
                None
            };
            // On a successful run, `error_message` is the adapter's warning that the agent stopped
            // early. Keep it next to the no-change note so a person sees both.
            let no_change_note = match (no_change_note, &result.error_message) {
                (Some(note), Some(warning)) => Some(format!("{warning}. {note}")),
                (note, _) => note,
            };
            let effective_error_msg = no_change_note.clone().or(effective_error_msg);

            self.storage.save_execution(&ExecutionRecord {
                id: exec_id.clone(),
                task_id: task.id.clone(),
                provider: decision.provider.clone(),
                model: result.model.clone(),
                status: effective_status,
                failure_kind: effective_failure_kind,
                output: result.output.clone(),
                changed_files: snap.changed_files.clone(),
                duration_ms: result.duration_ms,
                attempt_number: task.attempt_count,
                provider_session_id: result.provider_session_id.clone(),
                pid: None,
                started_at,
                finished_at: Some(finished_at),
            })?;

            let _ = record_and_broadcast_event(
                &self.storage,
                &self.live_sessions,
                &self.event_bus,
                &self.event_hub,
                task_id,
                &exec_id,
                task.attempt_count,
                &decision.provider,
                AgentEventKind::SessionFinished {
                    status: effective_status,
                    duration_ms: result.duration_ms,
                    error: effective_error_msg,
                },
            )
            .await;

            self.live_sessions.write().await.remove(task_id);

            if is_cancelled {
                if current_task_state != TaskState::Cancelled {
                    return self.transition_and_publish(
                        task_id,
                        TaskState::Cancelled,
                        None,
                        None,
                        Some("cancelled by user"),
                        false,
                        false,
                    );
                }
                return self.storage.get_task(task_id);
            }

            if let Some(intent) = preemption {
                match intent {
                    PreemptionIntent::Cancel => unreachable!("handled above"),
                    PreemptionIntent::PauseAndCheckpoint => {
                        let cp = self.new_checkpoint(
                            &task,
                            Some(decision.provider.clone()),
                            Some(result.model.clone()),
                            snap,
                            format!(
                                "Paused by user during {} ({}) attempt #{}.",
                                decision.provider, result.model, task.attempt_count
                            ),
                            "Resume from current worktree state when ready.",
                            None,
                            Some("paused by user".to_string()),
                        )?;
                        self.storage.save_checkpoint(&cp)?;
                        self.transition_and_publish(
                            task_id,
                            TaskState::Checkpointing,
                            None,
                            None,
                            Some("paused by user"),
                            false,
                            false,
                        )?;
                        return self.block_task_with_reason(
                            task_id,
                            BlockedReason::ManualPause,
                            Some("paused by user"),
                        );
                    }
                    PreemptionIntent::HandoffTo { target, reason } => {
                        let reason_msg = reason
                            .clone()
                            .unwrap_or_else(|| "manual handoff requested".to_string());
                        let cp = self.new_checkpoint(
                            &task,
                            Some(decision.provider.clone()),
                            Some(result.model.clone()),
                            snap,
                            format!(
                                "Manual handoff from {} ({}) attempt #{}.",
                                decision.provider, result.model, task.attempt_count
                            ),
                            "Inspect existing diff in worktree and continue remaining work.",
                            None,
                            Some(reason_msg.clone()),
                        )?;
                        self.storage.save_checkpoint(&cp)?;
                        self.transition_and_publish(
                            task_id,
                            TaskState::Checkpointing,
                            None,
                            None,
                            Some(&reason_msg),
                            false,
                            false,
                        )?;
                        self.transition_and_publish(
                            task_id,
                            TaskState::Handoff,
                            target.as_ref(),
                            None,
                            Some(&reason_msg),
                            false,
                            true,
                        )?;
                        let _ = record_and_broadcast_event(
                            &self.storage,
                            &self.live_sessions,
                            &self.event_bus,
                            &self.event_hub,
                            task_id,
                            &exec_id,
                            task.attempt_count,
                            &decision.provider,
                            AgentEventKind::HandoffTriggered {
                                from_provider: decision.provider.clone(),
                                reason: reason_msg,
                                failure_kind: None,
                            },
                        )
                        .await;
                        self.bypass_max_handoffs
                            .lock()
                            .expect("bypass_max_handoffs poisoned")
                            .insert(task.id.clone());
                        if let Some(t) = target {
                            excluded.retain(|p| p != &t);
                            self.pending_overrides
                                .lock()
                                .expect("pending_overrides poisoned")
                                .insert(task.id.clone(), t);
                        } else {
                            let health_records = self.storage.list_provider_health()?;
                            let mut candidate_excluded = excluded.clone();
                            candidate_excluded.push(decision.provider.clone());
                            if self
                                .router
                                .select_provider_with_override(
                                    &task,
                                    &health_records,
                                    &candidate_excluded,
                                    None,
                                )
                                .is_ok()
                            {
                                excluded.push(decision.provider.clone());
                            }
                        }
                        continue;
                    }
                    PreemptionIntent::ShutdownHandoff => {
                        let cp = self.new_checkpoint(
                            &task,
                            Some(decision.provider.clone()),
                            Some(result.model.clone()),
                            snap,
                            format!(
                                "Interrupted by daemon shutdown during {} ({}).",
                                decision.provider, result.model
                            ),
                            "Resume from current worktree state on next daemon startup.",
                            None,
                            Some("daemon shutdown".to_string()),
                        )?;
                        self.storage.save_checkpoint(&cp)?;
                        self.transition_and_publish(
                            task_id,
                            TaskState::Checkpointing,
                            None,
                            None,
                            Some("daemon shutdown"),
                            false,
                            false,
                        )?;
                        return self.transition_and_publish(
                            task_id,
                            TaskState::Handoff,
                            None,
                            None,
                            Some("daemon shutdown"),
                            false,
                            false,
                        );
                    }
                }
            }

            if result.status == ExecutionStatus::Succeeded {
                // The run ending cleanly says nothing about whether the work is finished.
                let progress = self.collect_progress(&task)?;
                let check_note = check_run.as_ref().and_then(failed_check_note);
                if let Some(note) = &check_note
                    && check_run
                        .as_ref()
                        .is_some_and(|r| r.outcome != CheckOutcome::CouldNotRun)
                    && progress.failed_checks <= self.config.max_check_repairs
                    // An agent that saw the failure and changed nothing won't do better next time.
                    && !(files_unchanged && progress.failed_checks > 1)
                {
                    self.append_task_log(
                        task_id,
                        &format!(
                            "{note} Sending it back to an agent (try {} of {}).",
                            progress.failed_checks, self.config.max_check_repairs
                        ),
                    );
                    let cp = self.new_checkpoint(
                        &task,
                        Some(decision.provider.clone()),
                        Some(result.model.clone()),
                        snap,
                        format!(
                            "{} ({}) finished, but the project's checks did not pass.",
                            decision.provider, result.model
                        ),
                        "Fix the cause of the failed checks.",
                        Some(FailureKind::ToolOrTaskFailure),
                        Some(note.clone()),
                    )?;
                    self.storage.save_checkpoint(&cp)?;
                    for state in [TaskState::Checkpointing, TaskState::Handoff] {
                        self.transition_and_publish(
                            task_id,
                            state,
                            None,
                            None,
                            Some(note),
                            false,
                            false,
                        )?;
                    }
                    // Repairs have their own limit.
                    self.bypass_max_handoffs
                        .lock()
                        .expect("bypass_max_handoffs poisoned")
                        .insert(task.id.clone());
                    // The agent that did the work goes first, if it still can.
                    if self
                        .router
                        .select_provider_with_override(
                            &task,
                            &self.storage.list_provider_health()?,
                            &excluded,
                            Some(&decision.provider),
                        )
                        .is_ok()
                    {
                        self.pending_overrides
                            .lock()
                            .expect("pending_overrides poisoned")
                            .insert(task.id.clone(), decision.provider.clone());
                    }
                    transient_retries_on_current = 0;
                    continue;
                }
                let check_note = check_note.map(|note| match progress.failed_checks {
                    0 | 1 => note,
                    n => format!(
                        "{note} An agent already tried to fix this {} time(s).",
                        n - 1
                    ),
                });
                let criteria_note = unconfirmed_criteria_note(&progress.criteria);
                if let Some(note) = no_change_note {
                    // Earlier attempts may have left work that still needs a review.
                    // If that can't be determined, let a person decide in review.
                    if self
                        .worktrees
                        .has_task_changes(
                            &task.repo_path,
                            &wt_info.worktree_path,
                            task.base_branch.as_deref(),
                        )
                        .unwrap_or(true)
                    {
                        let mut msg = format!("{note}. The diff is from earlier attempts.");
                        for note in check_note.into_iter().chain(criteria_note) {
                            msg = format!("{msg} {note}");
                        }
                        self.append_task_log(task_id, &format!("{msg} Entering ReviewRequired."));
                        return self.transition_and_publish(
                            task_id,
                            TaskState::ReviewRequired,
                            Some(&decision.provider),
                            Some(&result.model),
                            Some(&msg),
                            false,
                            false,
                        );
                    }
                    let msg = format!(
                        "{note}. Check its output, then resume the task or send a follow-up."
                    );
                    self.append_task_log(task_id, &msg);
                    return self.block_task_with_reason(
                        task_id,
                        BlockedReason::NoChanges,
                        Some(&msg),
                    );
                }
                let warnings: Vec<String> = check_note
                    .into_iter()
                    .chain(
                        result
                            .error_message
                            .as_ref()
                            .map(|w| format!("{w}. The work may be incomplete.")),
                    )
                    .chain(criteria_note)
                    .collect();
                let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
                self.append_task_log(
                    task_id,
                    &match &warning {
                        Some(w) => format!("{w} Entering ReviewRequired."),
                        None => format!(
                            "Attempt succeeded ({}). Entering ReviewRequired.",
                            result.model
                        ),
                    },
                );
                return self.transition_and_publish(
                    task_id,
                    TaskState::ReviewRequired,
                    Some(&decision.provider),
                    Some(&result.model),
                    warning.as_deref(),
                    false,
                    false,
                );
            }

            let fk = result.error_kind.unwrap_or(FailureKind::ToolOrTaskFailure);
            let err_msg = result
                .error_message
                .clone()
                .unwrap_or_else(|| format!("execution failed with {fk:?}"));

            self.update_health_on_failure(
                &decision.provider,
                fk,
                &err_msg,
                result.limit_resets_at,
            )?;

            if fk == FailureKind::TransientNetwork
                && transient_retries_on_current < self.config.max_transient_retries
            {
                transient_retries_on_current += 1;
                let cp = self.new_checkpoint(
                    &task,
                    Some(decision.provider.clone()),
                    Some(result.model.clone()),
                    snap,
                    format!("Transient failure on {}", decision.provider),
                    "Retry from current worktree state.",
                    Some(fk),
                    Some(err_msg.clone()),
                )?;
                self.storage.save_checkpoint(&cp)?;
                self.transition_and_publish(
                    task_id,
                    TaskState::Checkpointing,
                    None,
                    None,
                    Some(&err_msg),
                    false,
                    false,
                )?;
                self.transition_and_publish(
                    task_id,
                    TaskState::Handoff,
                    None,
                    None,
                    Some(&err_msg),
                    false,
                    false,
                )?;
                continue;
            }

            transient_retries_on_current = 0;
            excluded.push(decision.provider.clone());

            let cp = self.new_checkpoint(
                &task,
                Some(decision.provider.clone()),
                Some(result.model.clone()),
                snap,
                format!(
                    "Previous attempt by {} ({}) stopped with {:?}.",
                    decision.provider, result.model, fk
                ),
                "Inspect existing diff in worktree and complete remaining work.",
                Some(fk),
                Some(err_msg.clone()),
            )?;
            self.storage.save_checkpoint(&cp)?;

            self.transition_and_publish(
                task_id,
                TaskState::Checkpointing,
                None,
                None,
                Some(&err_msg),
                false,
                false,
            )?;

            let increment_handoff = fk != FailureKind::RateLimit;
            self.transition_and_publish(
                task_id,
                TaskState::Handoff,
                None,
                None,
                Some(&err_msg),
                false,
                increment_handoff,
            )?;

            let _ = record_and_broadcast_event(
                &self.storage,
                &self.live_sessions,
                &self.event_bus,
                &self.event_hub,
                task_id,
                &exec_id,
                task.attempt_count,
                &decision.provider,
                AgentEventKind::HandoffTriggered {
                    from_provider: decision.provider.clone(),
                    reason: err_msg.clone(),
                    failure_kind: Some(fk),
                },
            )
            .await;
        }
    }

    fn update_health_on_failure(
        &self,
        provider: &ProviderId,
        fk: FailureKind,
        err_msg: &str,
        limit_resets_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        let _guard = self
            .commit_publish_lock
            .lock()
            .expect("commit_publish_lock poisoned");
        let mut h = self
            .storage
            .get_provider_health(provider)?
            .unwrap_or_else(|| ProviderHealthRecord::unknown(provider.clone()));
        h.consecutive_failures += 1;
        h.last_error = Some(err_msg.to_string());
        h.last_checked_at = Some(Utc::now());

        match fk {
            FailureKind::RateLimit => {
                h.state = ProviderState::RateLimited;
                h.cooldown_until = Some(cooldown_end(
                    Utc::now(),
                    limit_resets_at,
                    self.config.rate_limit_cooldown_secs,
                ));
            }
            FailureKind::AuthError => {
                h.state = ProviderState::AuthRequired;
                h.authenticated = false;
            }
            FailureKind::BillingError => {
                h.state = ProviderState::Unavailable;
                // The CLI answered, so this isn't a missing CLI, which clears once it is found.
                h.installed = true;
            }
            FailureKind::TransientNetwork | FailureKind::CliCrash => {
                h.state = ProviderState::Degraded;
            }
            FailureKind::Timeout
            | FailureKind::ModelUnavailable
            | FailureKind::ContextExhausted
            | FailureKind::ToolOrTaskFailure => {}
        }

        self.storage.upsert_provider_health(&h)?;
        let all_health = self.storage.list_provider_health()?;
        self.event_hub
            .publish(StreamPayload::ProviderHealthUpdated(all_health));
        Ok(())
    }
}

/// Waits until the limit resets, and for the configured time when that is unknown. A time that has
/// passed, or is further off than any subscription window, is treated as unknown.
fn cooldown_end(
    now: DateTime<Utc>,
    limit_resets_at: Option<DateTime<Utc>>,
    default_secs: u64,
) -> DateTime<Utc> {
    let soonest = now + chrono::Duration::seconds(30);
    limit_resets_at
        .filter(|at| *at > now && *at <= now + chrono::Duration::days(MAX_LIMIT_DAYS))
        .unwrap_or_else(|| now + chrono::Duration::seconds(default_secs as i64))
        .max(soonest)
}

/// Whether this worktree was already prepared with `command`.
fn setup_is_done(progress: &CheckpointProgress, command: &str) -> bool {
    progress.last_setup.as_ref().is_some_and(|run| {
        run.outcome == CheckOutcome::Passed && run.command == redact_secrets(command)
    })
}

const MAX_LIMIT_DAYS: i64 = 31;
const MAX_CHECK_OUTPUT_BYTES: usize = 8_192;
const MAX_EVENT_FIELD_BYTES: usize = 16_384;

fn clean_field(s: &str) -> String {
    truncate_utf8(&redact_secrets(s), MAX_EVENT_FIELD_BYTES)
}

fn sanitize_event_kind(kind: AgentEventKind) -> AgentEventKind {
    match kind {
        AgentEventKind::SessionStarted {
            model,
            provider_session_id,
            pid,
        } => AgentEventKind::SessionStarted {
            model: clean_field(&model),
            provider_session_id: provider_session_id.map(|s| clean_field(&s)),
            pid,
        },
        AgentEventKind::PhaseChanged { phase, summary } => AgentEventKind::PhaseChanged {
            phase,
            summary: clean_field(&summary),
        },
        AgentEventKind::AssistantDelta { text, is_thinking } => AgentEventKind::AssistantDelta {
            text: clean_field(&text),
            is_thinking,
        },
        AgentEventKind::AssistantMessage { text } => AgentEventKind::AssistantMessage {
            text: clean_field(&text),
        },
        AgentEventKind::UserMessage { text } => AgentEventKind::UserMessage {
            text: clean_field(&text),
        },
        AgentEventKind::ToolCallStarted {
            call_id,
            tool_name,
            input_summary,
            command,
            file_path,
            old_text,
            new_text,
            input_json,
        } => AgentEventKind::ToolCallStarted {
            call_id,
            tool_name: clean_field(&tool_name),
            input_summary: clean_field(&input_summary),
            command: command.map(|s| clean_field(&s)),
            file_path: file_path.map(|s| clean_field(&s)),
            old_text: old_text.map(|s| clean_field(&s)),
            new_text: new_text.map(|s| clean_field(&s)),
            input_json: input_json.map(|s| clean_field(&s)),
        },
        AgentEventKind::ToolCallFinished {
            call_id,
            tool_name,
            ok,
            output_summary,
            duration_ms,
            test_results,
        } => AgentEventKind::ToolCallFinished {
            call_id,
            tool_name: clean_field(&tool_name),
            ok,
            output_summary: clean_field(&output_summary),
            duration_ms,
            test_results: test_results.map(|t| TestSummary {
                summary: clean_field(&t.summary),
                ..t
            }),
        },
        AgentEventKind::UsageUpdated {
            input_tokens,
            output_tokens,
            cost_usd,
        } => AgentEventKind::UsageUpdated {
            input_tokens,
            output_tokens,
            cost_usd,
        },
        AgentEventKind::HandoffTriggered {
            from_provider,
            reason,
            failure_kind,
        } => AgentEventKind::HandoffTriggered {
            from_provider,
            reason: clean_field(&reason),
            failure_kind,
        },
        AgentEventKind::SessionFinished {
            status,
            duration_ms,
            error,
        } => AgentEventKind::SessionFinished {
            status,
            duration_ms,
            error: error.map(|e| clean_field(&e)),
        },
        AgentEventKind::CheckStarted { check, command } => AgentEventKind::CheckStarted {
            check,
            command: clean_field(&command),
        },
        // Cleaned when it was made.
        AgentEventKind::CheckFinished { run } => AgentEventKind::CheckFinished { run },
        AgentEventKind::RawLine { stream, text } => AgentEventKind::RawLine {
            stream,
            text: clean_field(&text),
        },
    }
}

fn apply_event_to_snapshot(snap: &mut LiveSessionSnapshot, event: &AgentEvent) {
    snap.last_event_at = event.timestamp;
    snap.last_seq = event.seq;
    match &event.kind {
        AgentEventKind::SessionStarted {
            model,
            provider_session_id,
            pid,
        } => {
            if !model.is_empty() {
                snap.model = model.clone();
            }
            if provider_session_id.is_some() {
                snap.provider_session_id = provider_session_id.clone();
            }
            if pid.is_some() {
                snap.pid = *pid;
            }
            snap.phase = SessionPhase::Thinking;
            snap.current_activity = format!("Session active ({})", snap.model);
        }
        AgentEventKind::PhaseChanged { phase, summary } => {
            snap.phase = *phase;
            snap.current_activity = truncate_utf8(summary, 120);
        }
        AgentEventKind::AssistantDelta { text, is_thinking } => {
            if *is_thinking {
                snap.phase = SessionPhase::Thinking;
                snap.current_activity = "Thinking…".to_string();
            } else {
                snap.phase = SessionPhase::Writing;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    snap.current_activity = truncate_utf8(trimmed, 120);
                }
            }
        }
        AgentEventKind::AssistantMessage { text } => {
            snap.phase = SessionPhase::Writing;
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                snap.current_activity = truncate_utf8(trimmed, 120);
            }
        }
        AgentEventKind::UserMessage { .. } => {}
        AgentEventKind::ToolCallStarted {
            tool_name,
            input_summary,
            ..
        } => {
            snap.phase = SessionPhase::CallingTool;
            snap.tool_calls_count += 1;
            let detail = if input_summary.is_empty() {
                tool_name.clone()
            } else {
                format!("{tool_name}: {input_summary}")
            };
            snap.current_activity = truncate_utf8(&detail, 120);
        }
        AgentEventKind::ToolCallFinished { tool_name, ok, .. } => {
            snap.phase = SessionPhase::Thinking;
            snap.current_activity = if *ok {
                format!("Finished {tool_name}")
            } else {
                format!("{tool_name} failed")
            };
        }
        AgentEventKind::UsageUpdated {
            input_tokens,
            output_tokens,
            cost_usd,
        } => {
            snap.usage = Some(UsageMetadata {
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                cost_usd: *cost_usd,
                notes: None,
            });
        }
        AgentEventKind::HandoffTriggered { from_provider, .. } => {
            snap.phase = SessionPhase::Checkpointing;
            snap.current_activity = format!("Handing off from {from_provider}");
        }
        AgentEventKind::SessionFinished { status, .. } => {
            snap.phase = if *status == ExecutionStatus::Succeeded {
                SessionPhase::Completed
            } else {
                SessionPhase::Failed
            };
            snap.current_activity = format!("Session {:?}", status);
        }
        AgentEventKind::CheckStarted { command, .. } => {
            snap.phase = SessionPhase::Waiting;
            snap.current_activity = truncate_utf8(&format!("Steadloop runs {command}"), 120);
        }
        AgentEventKind::CheckFinished { run } => {
            snap.current_activity =
                truncate_utf8(&format!("{}: {}", run.command, run.summary), 120);
        }
        AgentEventKind::RawLine { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_and_broadcast_event(
    storage: &Storage,
    live_sessions: &Arc<RwLock<HashMap<TaskId, LiveSessionSnapshot>>>,
    event_bus: &broadcast::Sender<AgentEvent>,
    event_hub: &EventHub,
    task_id: &TaskId,
    execution_id: &ExecutionId,
    attempt_number: u32,
    provider: &ProviderId,
    kind: AgentEventKind,
) -> Result<AgentEvent> {
    let sanitized = sanitize_event_kind(kind);
    let event = storage.append_execution_event(
        task_id,
        execution_id,
        attempt_number,
        provider,
        &sanitized,
    )?;
    if let Some(snap) = live_sessions.write().await.get_mut(task_id) {
        apply_event_to_snapshot(snap, &event);
    }
    let _ = event_bus.send(event.clone());
    event_hub.publish(StreamPayload::AgentEvent(event.clone()));
    Ok(event)
}

#[allow(clippy::too_many_arguments)]
fn spawn_event_consumer(
    storage: Storage,
    live_sessions: Arc<RwLock<HashMap<TaskId, LiveSessionSnapshot>>>,
    event_bus: broadcast::Sender<AgentEvent>,
    event_hub: EventHub,
    task_id: TaskId,
    execution_id: ExecutionId,
    attempt_number: u32,
    provider: ProviderId,
    mut rx: mpsc::UnboundedReceiver<ProviderStreamEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut pending_delta: Option<(bool, String)> = None;
        let flush_interval = Duration::from_millis(200);

        loop {
            let next_ev = if pending_delta.is_some() {
                match tokio::time::timeout(flush_interval, rx.recv()).await {
                    Ok(msg) => msg,
                    Err(_) => {
                        if let Some((is_thinking, text)) = pending_delta.take() {
                            let _ = record_and_broadcast_event(
                                &storage,
                                &live_sessions,
                                &event_bus,
                                &event_hub,
                                &task_id,
                                &execution_id,
                                attempt_number,
                                &provider,
                                AgentEventKind::AssistantDelta { text, is_thinking },
                            )
                            .await;
                        }
                        continue;
                    }
                }
            } else {
                rx.recv().await
            };

            let Some(ev) = next_ev else {
                if let Some((is_thinking, text)) = pending_delta.take() {
                    let _ = record_and_broadcast_event(
                        &storage,
                        &live_sessions,
                        &event_bus,
                        &event_hub,
                        &task_id,
                        &execution_id,
                        attempt_number,
                        &provider,
                        AgentEventKind::AssistantDelta { text, is_thinking },
                    )
                    .await;
                }
                break;
            };

            match ev.kind {
                AgentEventKind::AssistantDelta { text, is_thinking } => {
                    if let Some((cur_thinking, ref mut buf)) = pending_delta {
                        if cur_thinking == is_thinking && buf.len() + text.len() < 4096 {
                            buf.push_str(&text);
                            continue;
                        }
                        let flushed_text = std::mem::take(buf);
                        pending_delta = Some((is_thinking, text));
                        let _ = record_and_broadcast_event(
                            &storage,
                            &live_sessions,
                            &event_bus,
                            &event_hub,
                            &task_id,
                            &execution_id,
                            attempt_number,
                            &provider,
                            AgentEventKind::AssistantDelta {
                                text: flushed_text,
                                is_thinking: cur_thinking,
                            },
                        )
                        .await;
                    } else {
                        pending_delta = Some((is_thinking, text));
                    }
                }
                other => {
                    if let Some((is_thinking, text)) = pending_delta.take() {
                        let _ = record_and_broadcast_event(
                            &storage,
                            &live_sessions,
                            &event_bus,
                            &event_hub,
                            &task_id,
                            &execution_id,
                            attempt_number,
                            &provider,
                            AgentEventKind::AssistantDelta { text, is_thinking },
                        )
                        .await;
                    }
                    let _ = record_and_broadcast_event(
                        &storage,
                        &live_sessions,
                        &event_bus,
                        &event_hub,
                        &task_id,
                        &execution_id,
                        attempt_number,
                        &provider,
                        other,
                    )
                    .await;
                }
            }
        }
    })
}

fn build_prompt(
    task: &TaskRecord,
    dependencies: &[TaskRecord],
    checkpoint: Option<&Checkpoint>,
    check_command: Option<&str>,
) -> String {
    let mut prompt = format!(
        "Task: {}\nRole: {}\n\nInstructions:\n{}\n",
        task.title, task.role, task.prompt
    );
    if !dependencies.is_empty() {
        prompt.push_str("\nBuilds On (finished tasks, whose work is already in this worktree):\n");
        for dep in dependencies {
            prompt.push_str(&format!("- {}\n", dep.title));
        }
    }
    if !task.acceptance_criteria.is_empty() {
        prompt.push_str("\nAcceptance Criteria:\n");
        for (i, c) in task.acceptance_criteria.iter().enumerate() {
            prompt.push_str(&format!("{}. {c}\n", i + 1));
        }
    }
    prompt.push_str(&progress_note_instructions(
        !task.acceptance_criteria.is_empty(),
    ));
    if let Some(command) = check_command {
        prompt.push_str(&format!(
            "\nProject Checks:\n\
            After you finish, Steadloop runs this in the worktree, and the work only counts as \
            finished if it passes:\n{command}\n\
            Run it yourself first if you can. Never delete, skip or weaken tests to make it pass.\n"
        ));
    }
    if let Some(cp) = checkpoint {
        prompt.push_str(&handoff_section(cp));
    }
    prompt
}

fn handoff_section(cp: &Checkpoint) -> String {
    let files: Vec<String> = cp
        .changed_files
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let mut out = format!(
        "\n--- HANDOFF CHECKPOINT (Attempt #{}) ---\n\
        Previous Provider: {}\n\
        Why It Stopped: {}\n",
        cp.attempt_number,
        cp.previous_provider
            .as_ref()
            .map_or("unknown".to_string(), |p| p.to_string()),
        cp.error_summary.as_deref().unwrap_or("unknown"),
    );

    // Real agents write a note some time after the edit, or save their notes for the end.
    out.push_str(
        "\nWork Reported Done (may be incomplete; the files listed below can hold more):\n",
    );
    if cp.progress.completed_steps.is_empty() {
        out.push_str("- nothing was reported\n");
    }
    for step in &cp.progress.completed_steps {
        out.push_str(&format!("- {step}\n"));
    }

    out.push_str("\nLast Test Results:\n");
    if cp.progress.last_test_results.is_empty() {
        out.push_str("- no test run was recorded\n");
    }
    for run in &cp.progress.last_test_results {
        let outcome = match run.outcome {
            TestOutcome::Passed => "PASSED",
            TestOutcome::Failed => "FAILED",
            TestOutcome::Unknown => "UNKNOWN",
        };
        out.push_str(&format!("- {outcome}: `{}` ({})", run.command, run.summary));
        if run.edited_since {
            out.push_str(" [files were edited after this run]");
        }
        out.push('\n');
    }

    if let Some(run) = &cp.progress.last_check {
        out.push_str("\nLast Checks Run By Steadloop (files may have changed since):\n");
        match failed_check_note(run) {
            None => out.push_str(&format!("- PASSED: `{}` ({})\n", run.command, run.summary)),
            Some(note) => {
                out.push_str(&format!("- {note}\nThe end of the output:\n"));
                for line in run.output.lines() {
                    out.push_str(&format!("> {line}\n"));
                }
                out.push_str(
                    "Fix this now. What the checks ask for is part of this task, even if it isn't \
                     about the code, such as a missing changelog entry. Leave a failure alone \
                     only if it was there before this change, and say so in your reply.\n",
                );
            }
        }
    }

    if !cp.progress.criteria.is_empty() {
        out.push_str(
            "\nAcceptance Criteria Status (claims by earlier agents, not verified by Steadloop):\n",
        );
    }
    for (i, c) in cp.progress.criteria.iter().enumerate() {
        let state = match c.state {
            CriterionState::Met => "MET",
            CriterionState::NotMet => "NOT MET",
            CriterionState::Unreported => "NOT REPORTED",
        };
        out.push_str(&format!("{}. {state}: {}", i + 1, c.criterion));
        if let Some(note) = &c.note {
            out.push_str(&format!(" ({note})"));
        }
        out.push('\n');
    }

    if let Some(message) = &cp.progress.last_message {
        out.push_str("\nPrevious Agent's Last Words:\n");
        for line in message.lines() {
            out.push_str(&format!("> {line}\n"));
        }
    }

    out.push_str(&format!(
        "\nAlready Modified/Untracked Files: {}\n\
        Diff Stat:\n{}\n\
        CRITICAL CONTINUATION RULE: Inspect the existing Git diff and files in this worktree first. \
        Do NOT redo completed work or discard existing partial changes. Continue only the remaining \
        unfinished work, then run the tests and check every acceptance criterion yourself.\n",
        if files.is_empty() {
            "none".to_string()
        } else {
            files.join(", ")
        },
        cp.diff_stat,
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use steadloop_core::{
        AgentRole, EffortLevel, RoutingPolicy, SteadloopConfig, TaskComplexity, TaskSpec,
    };
    use steadloop_storage::Storage;

    fn test_engine() -> RuntimeEngine {
        let storage = Storage::open_in_memory().unwrap();
        let config = SteadloopConfig::for_home("/tmp/steadloop-test");
        RuntimeEngine::new(config, storage, Vec::new())
    }

    fn test_engine_with_mock_provider(provider_id: ProviderId) -> RuntimeEngine {
        let storage = Storage::open_in_memory().unwrap();
        let config = SteadloopConfig::for_home("/tmp/steadloop-test");
        let mock = Arc::new(steadloop_providers::MockProvider::new(provider_id));
        RuntimeEngine::new(config, storage, vec![mock])
    }

    fn create_review_task(engine: &RuntimeEngine) -> TaskRecord {
        let t = engine
            .submit_task(&TaskSpec {
                title: "Review me".into(),
                prompt: "Initial prompt".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Medium,
                effort: EffortLevel::Medium,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        engine
            .storage
            .transition_task(
                &t.id,
                TaskState::Assigned,
                Some(&ProviderId::ClaudeCode),
                None,
                None,
                false,
                false,
            )
            .unwrap();
        engine
            .storage
            .transition_task(
                &t.id,
                TaskState::Running,
                Some(&ProviderId::ClaudeCode),
                None,
                None,
                true,
                false,
            )
            .unwrap();
        engine
            .storage
            .transition_task(
                &t.id,
                TaskState::ReviewRequired,
                Some(&ProviderId::ClaudeCode),
                None,
                None,
                false,
                false,
            )
            .unwrap()
    }

    #[test]
    fn approve_and_request_changes_enforce_review_state() {
        let engine = test_engine();
        let pending = engine
            .submit_task(&TaskSpec {
                title: "Pending".into(),
                prompt: "Do work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        assert!(engine.approve_task(&pending.id).is_err());

        let review = create_review_task(&engine);
        let approved = engine.approve_task(&review.id).unwrap();
        assert_eq!(approved.state, TaskState::Completed);

        let review2 = create_review_task(&engine);
        let requeued = engine
            .request_changes(&review2.id, "Fix missing test")
            .unwrap();
        assert_eq!(requeued.state, TaskState::Pending);
        assert!(requeued.prompt.contains("Fix missing test"));

        // Follow-up also works from Completed state and emits a UserMessage event
        let completed = engine
            .approve_task(&create_review_task(&engine).id)
            .unwrap();
        assert_eq!(completed.state, TaskState::Completed);
        let followed = engine
            .follow_up_task(&completed.id, "Add edge case coverage")
            .unwrap();
        assert_eq!(followed.state, TaskState::Pending);
        assert!(followed.prompt.contains("Add edge case coverage"));
        let evs = engine
            .storage
            .list_execution_events(&completed.id, 0, 10)
            .unwrap();
        assert!(evs.iter().any(|e| matches!(
            &e.kind,
            AgentEventKind::UserMessage { text } if text == "Add edge case coverage"
        )));
    }

    #[test]
    fn task_logs_support_incremental_reads() {
        let dir = tempfile::TempDir::new().unwrap();
        let storage = Storage::open_in_memory().unwrap();
        let config = SteadloopConfig::for_home(dir.path());
        let engine = RuntimeEngine::new(config, storage, Vec::new());
        let tid = TaskId::new();

        let (empty, off0) = engine.read_task_logs(&tid, 0).unwrap();
        assert!(empty.is_empty());
        assert_eq!(off0, 0);

        engine.append_task_log(&tid, "line one");
        let (chunk1, off1) = engine.read_task_logs(&tid, 0).unwrap();
        assert!(chunk1.contains("line one"));
        assert!(off1 > 0);

        engine.append_task_log(&tid, "line two");
        let (chunk2, off2) = engine.read_task_logs(&tid, off1).unwrap();
        assert!(!chunk2.contains("line one"));
        assert!(chunk2.contains("line two"));
        assert!(off2 > off1);
    }

    #[tokio::test]
    async fn dependency_gating_waits_and_blocks_on_failed_upstream() {
        let engine = test_engine();
        let upstream = engine
            .submit_task(&TaskSpec {
                title: "Upstream".into(),
                prompt: "First".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        let downstream = engine
            .submit_task(&TaskSpec {
                title: "Downstream".into(),
                prompt: "Second".into(),
                role: AgentRole::Tester,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![upstream.id.clone()],
            })
            .unwrap();

        let waited = engine.run_task_to_settlement(&downstream.id).await.unwrap();
        assert_eq!(waited.state, TaskState::Pending);

        engine
            .storage
            .transition_task(
                &upstream.id,
                TaskState::Assigned,
                None,
                None,
                None,
                false,
                false,
            )
            .unwrap();
        engine
            .storage
            .transition_task(
                &upstream.id,
                TaskState::Running,
                None,
                None,
                None,
                true,
                false,
            )
            .unwrap();
        engine
            .storage
            .transition_task(
                &upstream.id,
                TaskState::Failed,
                None,
                None,
                Some("boom"),
                false,
                false,
            )
            .unwrap();

        let blocked = engine.run_task_to_settlement(&downstream.id).await.unwrap();
        assert_eq!(blocked.state, TaskState::Blocked);
    }

    #[test]
    fn removed_agents_are_forgotten_and_the_rest_are_kept() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        for id in [ProviderId::ClaudeCode, ProviderId::Custom("gone".into())] {
            engine
                .storage
                .upsert_provider_health(&ProviderHealthRecord::unknown(id))
                .unwrap();
        }
        engine.forget_removed_providers().unwrap();
        let left = engine.storage.list_provider_health().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].provider, ProviderId::ClaudeCode);
    }

    #[tokio::test]
    async fn refresh_provider_health_preserves_sticky_auth_and_billing_errors() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        engine
            .update_health_on_failure(
                &ProviderId::ClaudeCode,
                FailureKind::AuthError,
                "token expired",
                None,
            )
            .unwrap();
        let refreshed = engine.refresh_provider_health().await.unwrap();
        let claude = refreshed
            .iter()
            .find(|p| p.provider == ProviderId::ClaudeCode)
            .unwrap();
        assert_eq!(claude.state, ProviderState::AuthRequired);
        assert!(!claude.authenticated);
        assert_eq!(claude.last_error.as_deref(), Some("token expired"));

        let reset = engine
            .reset_provider_health(&ProviderId::ClaudeCode)
            .await
            .unwrap();
        assert_eq!(reset.state, ProviderState::Available);
    }

    #[tokio::test]
    async fn refresh_provider_health_preserves_sticky_unavailable_billing_error() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        engine
            .update_health_on_failure(
                &ProviderId::ClaudeCode,
                FailureKind::BillingError,
                "quota exceeded",
                None,
            )
            .unwrap();
        let refreshed = engine.refresh_provider_health().await.unwrap();
        let claude = refreshed
            .iter()
            .find(|p| p.provider == ProviderId::ClaudeCode)
            .unwrap();
        assert_eq!(claude.state, ProviderState::Unavailable);
        assert_eq!(claude.last_error.as_deref(), Some("quota exceeded"));

        engine
            .set_provider_disabled(&ProviderId::ClaudeCode, false)
            .unwrap();
        let after_enable = engine.refresh_provider_health().await.unwrap();
        let claude_after = after_enable
            .iter()
            .find(|p| p.provider == ProviderId::ClaudeCode)
            .unwrap();
        assert_eq!(claude_after.state, ProviderState::Available);
        assert_eq!(claude_after.last_error, None);
    }

    #[tokio::test]
    async fn refresh_provider_health_recovers_once_a_missing_cli_is_found() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        engine
            .storage
            .upsert_provider_health(&ProviderHealthRecord {
                state: ProviderState::Unavailable,
                installed: false,
                last_error: Some("claude CLI not found in PATH".to_string()),
                ..ProviderHealthRecord::unknown(ProviderId::ClaudeCode)
            })
            .unwrap();

        let refreshed = engine.refresh_provider_health().await.unwrap();
        assert_eq!(refreshed[0].state, ProviderState::Available);
        assert!(refreshed[0].installed);
        assert_eq!(refreshed[0].last_error, None);
    }

    #[tokio::test]
    async fn mutation_wrappers_publish_ordered_events_and_conflicts_on_lifecycle_transitions() {
        let engine = test_engine();
        let sub = engine.subscribe_stream_from(None);
        assert_eq!(sub.hello.current_seq, 0);

        let task = engine
            .submit_task(&TaskSpec {
                title: "Wrapped".into(),
                prompt: "Do work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let _ = engine.cancel_task(&task.id).unwrap();
        let _ = engine.archive_task(&task.id).unwrap();
        let _ = engine.unarchive_task(&task.id).unwrap();

        let proj = engine
            .add_project("demo", Path::new("/tmp/repo"), Some("main"))
            .unwrap();
        let _ = engine
            .set_project_run_command(proj.id.as_str(), Some("cargo test"))
            .unwrap();
        assert!(engine.remove_project(proj.id.as_str()).unwrap());

        // AssistantDelta must NOT emit conflicts_updated
        let _ = record_and_broadcast_event(
            &engine.storage,
            &engine.live_sessions,
            &engine.event_bus,
            &engine.event_hub,
            &task.id,
            &ExecutionId::new(),
            1,
            &ProviderId::ClaudeCode,
            AgentEventKind::AssistantDelta {
                text: "hello".into(),
                is_thinking: false,
            },
        )
        .await
        .unwrap();

        let replay = engine
            .subscribe_stream_from(Some(&format!("{}:0", sub.hello.epoch)))
            .replay;
        let names: Vec<&str> = replay.iter().map(|e| e.payload.event_name()).collect();
        assert_eq!(
            names,
            vec![
                "task_updated",      // submit
                "task_updated",      // cancel
                "conflicts_updated", // cancel
                "task_updated",      // archive
                "conflicts_updated", // archive
                "task_updated",      // unarchive
                "conflicts_updated", // unarchive
                "project_updated",   // add_project
                "project_updated",   // set_project_run_command
                "project_removed",   // remove_project
                "agent_event",       // AssistantDelta (no conflicts_updated!)
            ]
        );

        let snap = engine.sync_snapshot().await.unwrap();
        assert_eq!(snap.epoch, sub.hello.epoch);
        assert_eq!(snap.stream_seq, 11);
        assert_eq!(snap.tasks.len(), 1);
    }

    #[tokio::test]
    async fn provider_health_events_and_sync_snapshot_stay_consistent() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        engine
            .set_provider_disabled(&ProviderId::ClaudeCode, true)
            .unwrap();
        let snap1 = engine.sync_snapshot().await.unwrap();
        assert_eq!(snap1.stream_seq, 1);
        assert_eq!(snap1.providers.len(), 1);
        assert!(snap1.providers[0].manually_disabled);

        let _ = engine
            .reset_provider_health(&ProviderId::ClaudeCode)
            .await
            .unwrap();
        let snap2 = engine.sync_snapshot().await.unwrap();
        assert_eq!(snap2.stream_seq, 2);
        assert!(!snap2.providers[0].manually_disabled);
        assert_eq!(snap2.providers[0].state, ProviderState::Available);
    }

    fn init_test_git_repo() -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        let p = dir.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(p)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(p.join("README.md"), "# test\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-m", "init"]);
        dir
    }

    #[tokio::test]
    async fn cancel_during_execution_never_transitions_to_review_required() {
        let home = tempfile::TempDir::new().unwrap();
        let repo = init_test_git_repo();
        let cfg = SteadloopConfig::for_home(home.path());
        let storage = Storage::open(&cfg.db_path).unwrap();
        let provider = Arc::new(steadloop_providers::MockProvider::new(
            ProviderId::ClaudeCode,
        ));
        provider.push_behavior(steadloop_providers::MockBehavior::DelaySucceed {
            delay_ms: 150,
            ignore_cancel: true, // simulates exit-0 race right as cancel_task arrives
            output: "done".into(),
            files_to_write: vec![],
        });
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![provider]));
        engine.refresh_provider_health().await.unwrap();

        let task = engine
            .submit_task(&TaskSpec {
                title: "Race cancel".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo.path().to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let eng_run = engine.clone();
        let tid = task.id.clone();
        let run_handle = tokio::spawn(async move { eng_run.run_task_to_settlement(&tid).await });

        // Wait until Running
        for _ in 0..50 {
            if engine.storage.get_task(&task.id).unwrap().state == TaskState::Running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let cancelled = engine.cancel_task(&task.id).unwrap();
        assert_eq!(cancelled.state, TaskState::Cancelled);

        let settled = run_handle.await.unwrap().unwrap();
        assert_eq!(settled.state, TaskState::Cancelled);
        let final_task = engine.storage.get_task(&task.id).unwrap();
        assert_eq!(final_task.state, TaskState::Cancelled);

        let execs = engine.storage.list_executions(Some(&task.id)).unwrap();
        assert_eq!(execs.len(), 1);
        assert_eq!(execs[0].status, ExecutionStatus::Cancelled);
    }

    #[tokio::test]
    async fn pause_and_manual_handoff_preserve_worktree_and_bypass_max_handoffs() {
        let home = tempfile::TempDir::new().unwrap();
        let repo = init_test_git_repo();
        let mut cfg = SteadloopConfig::for_home(home.path());
        cfg.max_handoffs = 1;
        let storage = Storage::open(&cfg.db_path).unwrap();
        let claude = Arc::new(steadloop_providers::MockProvider::new(
            ProviderId::ClaudeCode,
        ));
        claude.push_behavior(steadloop_providers::MockBehavior::DelaySucceed {
            delay_ms: 2000,
            ignore_cancel: false,
            output: "done".into(),
            files_to_write: vec![],
        });
        let codex = Arc::new(steadloop_providers::MockProvider::new(ProviderId::Codex));
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![claude, codex]));
        engine.refresh_provider_health().await.unwrap();

        let task = engine
            .submit_task(&TaskSpec {
                title: "Pause and handoff".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo.path().to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::PreferClaude,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let eng_run = engine.clone();
        let tid = task.id.clone();
        let run_handle = tokio::spawn(async move { eng_run.run_task_to_settlement(&tid).await });

        for _ in 0..50 {
            if engine.storage.get_task(&task.id).unwrap().state == TaskState::Running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let paused = engine.pause_task(&task.id).unwrap();
        let settled_pause = run_handle.await.unwrap().unwrap();
        assert_eq!(settled_pause.state, TaskState::Blocked);
        assert_eq!(
            settled_pause.blocked_reason,
            Some(steadloop_core::BlockedReason::ManualPause)
        );
        assert!(paused.worktree_path.is_some() || settled_pause.worktree_path.is_some());

        // Provider health must NOT be degraded by manual pause
        let claude_health = engine
            .storage
            .get_provider_health(&ProviderId::ClaudeCode)
            .unwrap()
            .unwrap();
        assert_eq!(claude_health.state, ProviderState::Available);

        // Simulate handoff_count == max_handoffs (1)
        engine
            .storage
            .transition_task(&task.id, TaskState::Handoff, None, None, None, false, true)
            .unwrap();
        let at_limit = engine
            .storage
            .transition_task(
                &task.id,
                TaskState::Blocked,
                None,
                None,
                Some("max handoffs"),
                false,
                false,
            )
            .unwrap();
        assert_eq!(at_limit.handoff_count, 1);

        // Manual handoff to codex must succeed even at handoff_count == max_handoffs
        let handed_off = engine
            .handoff_task(&task.id, Some("codex"), Some("manual switch"))
            .unwrap();
        assert_eq!(handed_off.state, TaskState::Handoff);
        assert_eq!(handed_off.assigned_provider, Some(ProviderId::Codex));

        let final_task = engine.run_task_to_settlement(&task.id).await.unwrap();
        assert_eq!(final_task.state, TaskState::ReviewRequired);
        assert_eq!(final_task.assigned_provider, Some(ProviderId::Codex));
    }

    #[tokio::test]
    async fn handoff_task_rejects_disabled_or_unroutable_provider_with_conflict() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        engine.refresh_provider_health().await.unwrap();
        engine
            .set_provider_disabled(&ProviderId::ClaudeCode, true)
            .unwrap();
        assert!(!engine.config.billing.allow_api_fallback);

        let task = engine
            .submit_task(&TaskSpec {
                title: "Conflict handoff".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let err = engine
            .handoff_task(&task.id, Some("claude"), Some("manual"))
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Conflict(_)));
    }

    #[tokio::test]
    async fn handoff_task_rejects_terminal_state_without_mutating_maps() {
        let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
        engine.refresh_provider_health().await.unwrap();

        let task = create_review_task(&engine);
        let completed = engine.approve_task(&task.id).unwrap();
        assert_eq!(completed.state, TaskState::Completed);

        let err = engine
            .handoff_task(&task.id, Some("claude"), Some("late handoff"))
            .unwrap_err();
        assert!(matches!(err, SteadloopError::InvalidStateTransition { .. }));
        assert!(
            !engine
                .bypass_max_handoffs
                .lock()
                .unwrap()
                .contains(&task.id)
        );
        assert!(
            !engine
                .pending_overrides
                .lock()
                .unwrap()
                .contains_key(&task.id)
        );
    }

    #[tokio::test]
    async fn c1_shutdown_before_execute_skips_provider_and_cleans_active_runs() {
        let home = tempfile::TempDir::new().unwrap();
        let repo = init_test_git_repo();
        let cfg = SteadloopConfig::for_home(home.path());
        let storage = Storage::open(&cfg.db_path).unwrap();
        let provider = Arc::new(steadloop_providers::MockProvider::new(
            ProviderId::ClaudeCode,
        ));
        provider.push_behavior(steadloop_providers::MockBehavior::Succeed {
            output: "should not run".into(),
            files_to_write: vec![],
        });
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![provider]));
        engine.refresh_provider_health().await.unwrap();

        let task = engine
            .submit_task(&TaskSpec {
                title: "Shutdown race".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo.path().to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        engine
            .shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let settled = engine.run_task_to_settlement(&task.id).await.unwrap();
        assert!(engine.active_runs.lock().unwrap().is_empty());
        assert_ne!(settled.state, TaskState::ReviewRequired);
        assert!(
            engine
                .storage
                .list_executions(Some(&task.id))
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn c1_abort_or_panic_in_execute_cleans_up_active_runs() {
        let home = tempfile::TempDir::new().unwrap();
        let repo = init_test_git_repo();
        let cfg = SteadloopConfig::for_home(home.path());
        let storage = Storage::open(&cfg.db_path).unwrap();
        let provider = Arc::new(steadloop_providers::MockProvider::new(
            ProviderId::ClaudeCode,
        ));
        provider.push_behavior(steadloop_providers::MockBehavior::DelaySucceed {
            delay_ms: 5000,
            ignore_cancel: true,
            output: "never".into(),
            files_to_write: vec![],
        });
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![provider]));
        engine.refresh_provider_health().await.unwrap();

        let task = engine
            .submit_task(&TaskSpec {
                title: "Abort cleanup".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo.path().to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let e = engine.clone();
        let tid = task.id.clone();
        let handle = tokio::spawn(async move { e.run_task_to_settlement(&tid).await });

        for _ in 0..50 {
            if engine.active_runs.lock().unwrap().contains_key(&task.id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(engine.active_runs.lock().unwrap().contains_key(&task.id));

        handle.abort();
        let _ = handle.await;
        assert!(engine.active_runs.lock().unwrap().is_empty());
    }

    #[test]
    fn cooldown_lasts_until_the_limit_resets() {
        let now = Utc::now();
        let after = |secs: i64| now + chrono::Duration::seconds(secs);
        for (reset, expected) in [
            (Some(after(3 * 3600)), after(3 * 3600)),
            (Some(after(2)), after(30)),
            (None, after(300)),
            (Some(after(-60)), after(300)),
            (Some(after(400 * 86_400)), after(300)),
        ] {
            assert_eq!(cooldown_end(now, reset, 300), expected, "{reset:?}");
        }
    }

    #[tokio::test]
    async fn i1_rate_limit_enforces_30s_cooldown_floor_and_i2_audit_logs() {
        let home = tempfile::TempDir::new().unwrap();
        let mut cfg = SteadloopConfig::for_home(home.path());
        cfg.rate_limit_cooldown_secs = 5; // below 30s floor
        let storage = Storage::open(&cfg.db_path).unwrap();

        let engine = RuntimeEngine::new(cfg, storage, Vec::new());
        engine
            .update_health_on_failure(&ProviderId::ClaudeCode, FailureKind::RateLimit, "429", None)
            .unwrap();
        let health = engine
            .storage
            .get_provider_health(&ProviderId::ClaudeCode)
            .unwrap()
            .unwrap();
        let remaining = health
            .cooldown_until
            .unwrap()
            .signed_duration_since(Utc::now())
            .num_seconds();
        assert!(
            remaining >= 25,
            "expected >=30s cooldown floor, got {remaining}s"
        );

        let task = engine
            .submit_task(&TaskSpec {
                title: "Audit log check".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: PathBuf::from("/tmp/repo"),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        engine.pause_task(&task.id).unwrap();
        engine
            .handoff_task(&task.id, None, Some("manual switch"))
            .unwrap();
        let logs = engine.storage.list_audit_logs(10).unwrap();
        let actions: Vec<&str> = logs.iter().map(|l| l.0.as_str()).collect();
        assert!(actions.contains(&"task_paused"));
        assert!(actions.contains(&"task_manual_handoff"));
    }

    #[tokio::test]
    async fn guided_integration_and_cleanup_enforce_states_and_audit() {
        let home = tempfile::TempDir::new().unwrap();
        let repo = tempfile::TempDir::new().unwrap();
        let rp = repo.path();
        std::process::Command::new("git")
            .current_dir(rp)
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .current_dir(rp)
            .args(["config", "user.email", "test@example.com"])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .current_dir(rp)
            .args(["config", "user.name", "Test"])
            .output()
            .unwrap();
        std::fs::write(rp.join("README.md"), "# base\n").unwrap();
        std::process::Command::new("git")
            .current_dir(rp)
            .args(["add", "README.md"])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .current_dir(rp)
            .args(["commit", "-m", "init"])
            .output()
            .unwrap();

        let cfg = SteadloopConfig::for_home(home.path());
        let storage = Storage::open(&cfg.db_path).unwrap();
        let engine = RuntimeEngine::new(cfg, storage, Vec::new());

        let task = engine
            .submit_task(&TaskSpec {
                title: "Integrate me".into(),
                prompt: "Work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: rp.to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        // Requires worktree_path
        assert!(engine.integration_check(&task.id).is_err());

        let wt = engine
            .worktrees
            .ensure_task_worktree(rp, &task.id, Some("main"))
            .unwrap();
        engine
            .storage
            .set_task_worktree(&task.id, &wt.worktree_path, &wt.branch_name)
            .unwrap();
        std::fs::write(wt.worktree_path.join("out.txt"), "done\n").unwrap();

        // Rejects integration while Pending
        assert!(
            engine
                .integrate_task(
                    &task.id,
                    IntegrationStrategy::MergeNoFf,
                    true,
                    Some("commit"),
                )
                .is_err()
        );
        // Rejects cleanup while non-terminal
        assert!(matches!(
            engine.cleanup_task_worktree(&task.id, true),
            Err(SteadloopError::Conflict(_))
        ));

        // Transition to ReviewRequired
        engine
            .storage
            .transition_task(
                &task.id,
                TaskState::Assigned,
                None,
                None,
                None,
                false,
                false,
            )
            .unwrap();
        engine
            .storage
            .transition_task(&task.id, TaskState::Running, None, None, None, true, false)
            .unwrap();
        engine
            .storage
            .transition_task(
                &task.id,
                TaskState::ReviewRequired,
                None,
                None,
                None,
                false,
                false,
            )
            .unwrap();

        let check = engine.integration_check(&task.id).unwrap();
        assert!(check.worktree_dirty);
        assert!(check.can_merge);

        let res = engine
            .integrate_task(
                &task.id,
                IntegrationStrategy::MergeNoFf,
                true,
                Some("commit work"),
            )
            .unwrap();
        assert!(res.merged);
        assert!(res.approved);
        assert_eq!(
            engine.storage.get_task(&task.id).unwrap().state,
            TaskState::Completed
        );
        assert_eq!(
            std::fs::read_to_string(rp.join("out.txt")).unwrap(),
            "done\n"
        );

        let sub = engine.subscribe_stream_from(None);
        let mut rx = sub.rx;
        let cleanup = engine.cleanup_task_worktree(&task.id, true).unwrap();
        assert!(cleanup.removed_worktree);
        assert!(cleanup.deleted_branch);
        assert!(
            engine
                .storage
                .get_task(&task.id)
                .unwrap()
                .worktree_path
                .is_none()
        );

        let ev1 = rx.try_recv().unwrap();
        let ev2 = rx.try_recv().unwrap();
        assert!(matches!(ev1.payload, StreamPayload::TaskUpdated(_)));
        assert!(matches!(ev2.payload, StreamPayload::ConflictsUpdated(_)));

        let logs = engine.storage.list_audit_logs(10).unwrap();
        let actions: Vec<&str> = logs.iter().map(|l| l.0.as_str()).collect();
        assert!(actions.contains(&"task_integrated"));
        assert!(actions.contains(&"worktree_cleaned"));
    }
}
