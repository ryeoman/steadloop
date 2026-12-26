use chrono::Utc;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use steadloop_core::{
    Checkpoint, CheckpointId, ExecutionId, ExecutionRecord, ExecutionStatus, FailureKind,
    ProviderHealthRecord, ProviderId, ProviderState, Result, SteadloopConfig, SteadloopError,
    TaskId, TaskRecord, TaskSpec, TaskState,
};
use steadloop_providers::{AgentProvider, ExecutionRequest};
use steadloop_router::TaskRouter;
use steadloop_storage::Storage;
use steadloop_worktree::WorktreeManager;
use tokio::sync::watch;

pub struct RuntimeEngine {
    pub config: SteadloopConfig,
    pub storage: Storage,
    pub worktrees: WorktreeManager,
    pub router: TaskRouter,
    providers: HashMap<ProviderId, Arc<dyn AgentProvider>>,
    worker_id: String,
    worktree_lock: tokio::sync::Mutex<()>,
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
        let router = TaskRouter::with_models(config.models.clone());
        Self {
            config,
            storage,
            worktrees: WorktreeManager::new(),
            router,
            providers: map,
            worker_id: format!("steadloopd-{}", std::process::id()),
            worktree_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub async fn refresh_provider_health(&self) -> Result<Vec<ProviderHealthRecord>> {
        let mut out = Vec::new();
        for (pid, provider) in &self.providers {
            let mut fresh = provider.health().await;
            if let Some(existing) = self.storage.get_provider_health(pid)? {
                fresh.manually_disabled = existing.manually_disabled;
                if existing.state == ProviderState::RateLimited
                    && let Some(until) = existing.cooldown_until
                    && until > Utc::now()
                {
                    fresh.state = ProviderState::RateLimited;
                    fresh.cooldown_until = Some(until);
                }
            }
            self.storage.upsert_provider_health(&fresh)?;
            out.push(fresh);
        }
        Ok(out)
    }

    pub fn set_provider_disabled(&self, pid: &ProviderId, disabled: bool) -> Result<()> {
        let mut record = self
            .storage
            .get_provider_health(pid)?
            .unwrap_or_else(|| ProviderHealthRecord::unknown(pid.clone()));
        record.manually_disabled = disabled;
        if disabled {
            record.state = ProviderState::Unavailable;
        }
        self.storage.upsert_provider_health(&record)
    }

    pub fn submit_task(&self, spec: &TaskSpec) -> Result<TaskRecord> {
        let task = self.storage.create_task(spec)?;
        self.storage
            .append_audit_log("task_submitted", Some(task.id.as_str()), &task.title)?;
        Ok(task)
    }

    pub fn cancel_task(&self, id: &TaskId) -> Result<TaskRecord> {
        self.storage.transition_task(
            id,
            TaskState::Cancelled,
            None,
            None,
            Some("cancelled by user"),
            false,
            false,
        )
    }

    pub fn resume_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if task.state == TaskState::Blocked {
            return self.storage.transition_task(
                id,
                TaskState::Pending,
                None,
                None,
                None,
                false,
                false,
            );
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
        let updated = self.storage.transition_task(
            id,
            TaskState::Completed,
            None,
            None,
            None,
            false,
            false,
        )?;
        self.append_task_log(id, "Task approved and marked Completed.");
        self.storage
            .append_audit_log("task_approved", Some(id.as_str()), &updated.title)?;
        Ok(updated)
    }

    pub fn request_changes(&self, id: &TaskId, feedback: &str) -> Result<TaskRecord> {
        let task = self.storage.get_task(id)?;
        if task.state != TaskState::ReviewRequired {
            return Err(SteadloopError::InvalidStateTransition {
                from: task.state.to_string(),
                to: TaskState::Pending.to_string(),
            });
        }
        self.storage.append_task_feedback(id, feedback)?;
        let updated =
            self.storage
                .transition_task(id, TaskState::Pending, None, None, None, false, false)?;
        self.append_task_log(id, &format!("Changes requested: {}", feedback.trim()));
        self.storage
            .append_audit_log("task_changes_requested", Some(id.as_str()), feedback)?;
        Ok(updated)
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
            if let Some(ref wt_path) = task.worktree_path
                && wt_path.exists()
            {
                let snap = self.worktrees.inspect_worktree(wt_path)?;
                let cp = Checkpoint {
                    id: CheckpointId::new(),
                    task_id: task.id.clone(),
                    attempt_number: task.attempt_count,
                    previous_provider: task.assigned_provider.clone(),
                    previous_model: task.assigned_model.clone(),
                    worktree_path: snap.worktree_path,
                    branch_name: snap.branch_name,
                    base_commit_sha: snap.base_commit_sha,
                    git_status: snap.status_porcelain,
                    changed_files: snap.changed_files,
                    diff_stat: snap.diff_stat,
                    diff_excerpt: snap.diff_excerpt,
                    completed_summary: "Recovered partial work after daemon interruption."
                        .to_string(),
                    remaining_work: "Inspect worktree diff and continue remaining work."
                        .to_string(),
                    failure_kind: Some(FailureKind::CliCrash),
                    error_summary: Some("daemon restarted while task was in flight".into()),
                    created_at: Utc::now(),
                };
                self.storage.save_checkpoint(&cp)?;
                if task.state == TaskState::Running {
                    let _ = self.storage.transition_task(
                        &task.id,
                        TaskState::Checkpointing,
                        None,
                        None,
                        Some("daemon crash recovery"),
                        false,
                        false,
                    )?;
                }
                let updated = self.storage.transition_task(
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

            let updated = self.storage.transition_task(
                &task.id,
                TaskState::Blocked,
                None,
                None,
                Some("orphaned task missing worktree"),
                false,
                false,
            )?;
            reconciled.push(updated);
        }

        Ok(reconciled)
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

        let pid = std::process::id();
        self.storage.acquire_lease(
            task_id,
            &self.worker_id,
            pid,
            self.config.lease_duration_secs,
        )?;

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
            if task.handoff_count >= self.config.max_handoffs {
                return self.storage.transition_task(
                    task_id,
                    TaskState::Blocked,
                    None,
                    None,
                    Some("max handoffs reached"),
                    false,
                    false,
                );
            }

            let wt_info = {
                let _wt_guard = self.worktree_lock.lock().await;
                self.worktrees.ensure_task_worktree(
                    &task.repo_path,
                    &task.id,
                    task.base_branch.as_deref(),
                )?
            };
            if task.worktree_path.is_none() {
                self.storage.set_task_worktree(
                    &task.id,
                    &wt_info.worktree_path,
                    &wt_info.branch_name,
                )?;
            }

            let health_records = self.storage.list_provider_health()?;
            let decision = match self
                .router
                .select_provider(&task, &health_records, &excluded)
            {
                Ok(d) => d,
                Err(e) => {
                    return self.storage.transition_task(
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

            let _task = self.storage.transition_task(
                task_id,
                TaskState::Assigned,
                Some(&decision.provider),
                decision.model.as_deref(),
                None,
                false,
                false,
            )?;

            let task = self.storage.transition_task(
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

            let latest_cp = self.storage.latest_checkpoint(task_id)?;
            let prompt = build_prompt(&task, latest_cp.as_ref());
            let exec_id = ExecutionId::new();
            let started_at = Utc::now();
            let (_cancel_tx, cancel_rx) = watch::channel(false);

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
                log_path: Some(self.task_log_path(task_id)),
            };

            let result = provider.execute(req, cancel_rx).await?;
            let finished_at = Utc::now();
            let snap = self.worktrees.inspect_worktree(&wt_info.worktree_path)?;

            self.storage.save_execution(&ExecutionRecord {
                id: exec_id,
                task_id: task.id.clone(),
                provider: decision.provider.clone(),
                model: result.model.clone(),
                status: result.status,
                failure_kind: result.error_kind,
                output: result.output.clone(),
                changed_files: snap.changed_files.clone(),
                duration_ms: result.duration_ms,
                started_at,
                finished_at,
            })?;

            if result.status == ExecutionStatus::Succeeded {
                self.append_task_log(
                    task_id,
                    &format!(
                        "Attempt succeeded ({}). Entering ReviewRequired.",
                        result.model
                    ),
                );
                return self.storage.transition_task(
                    task_id,
                    TaskState::ReviewRequired,
                    Some(&decision.provider),
                    Some(&result.model),
                    None,
                    false,
                    false,
                );
            }

            let fk = result.error_kind.unwrap_or(FailureKind::ToolOrTaskFailure);
            let err_msg = result
                .error_message
                .clone()
                .unwrap_or_else(|| format!("execution failed with {fk:?}"));

            self.update_health_on_failure(&decision.provider, fk, &err_msg)?;

            if fk == FailureKind::TransientNetwork
                && transient_retries_on_current < self.config.max_transient_retries
            {
                transient_retries_on_current += 1;
                let cp = Checkpoint {
                    id: CheckpointId::new(),
                    task_id: task.id.clone(),
                    attempt_number: task.attempt_count,
                    previous_provider: Some(decision.provider.clone()),
                    previous_model: Some(result.model.clone()),
                    worktree_path: snap.worktree_path,
                    branch_name: snap.branch_name,
                    base_commit_sha: snap.base_commit_sha,
                    git_status: snap.status_porcelain,
                    changed_files: snap.changed_files,
                    diff_stat: snap.diff_stat,
                    diff_excerpt: snap.diff_excerpt,
                    completed_summary: format!("Transient failure on {}", decision.provider),
                    remaining_work: "Retry from current worktree state.".to_string(),
                    failure_kind: Some(fk),
                    error_summary: Some(err_msg.clone()),
                    created_at: Utc::now(),
                };
                self.storage.save_checkpoint(&cp)?;
                self.storage.transition_task(
                    task_id,
                    TaskState::Checkpointing,
                    None,
                    None,
                    Some(&err_msg),
                    false,
                    false,
                )?;
                self.storage.transition_task(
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

            let cp = Checkpoint {
                id: CheckpointId::new(),
                task_id: task.id.clone(),
                attempt_number: task.attempt_count,
                previous_provider: Some(decision.provider.clone()),
                previous_model: Some(result.model.clone()),
                worktree_path: snap.worktree_path,
                branch_name: snap.branch_name,
                base_commit_sha: snap.base_commit_sha,
                git_status: snap.status_porcelain,
                changed_files: snap.changed_files,
                diff_stat: snap.diff_stat,
                diff_excerpt: snap.diff_excerpt,
                completed_summary: format!(
                    "Previous attempt by {} ({}) stopped with {:?}.",
                    decision.provider, result.model, fk
                ),
                remaining_work: "Inspect existing diff in worktree and complete remaining work."
                    .to_string(),
                failure_kind: Some(fk),
                error_summary: Some(err_msg.clone()),
                created_at: Utc::now(),
            };
            self.storage.save_checkpoint(&cp)?;

            self.storage.transition_task(
                task_id,
                TaskState::Checkpointing,
                None,
                None,
                Some(&err_msg),
                false,
                false,
            )?;

            self.storage.transition_task(
                task_id,
                TaskState::Handoff,
                None,
                None,
                Some(&err_msg),
                false,
                true,
            )?;
        }
    }

    fn update_health_on_failure(
        &self,
        provider: &ProviderId,
        fk: FailureKind,
        err_msg: &str,
    ) -> Result<()> {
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
                h.cooldown_until = Some(
                    Utc::now()
                        + chrono::Duration::seconds(self.config.rate_limit_cooldown_secs as i64),
                );
            }
            FailureKind::AuthError => {
                h.state = ProviderState::AuthRequired;
                h.authenticated = false;
            }
            FailureKind::BillingError => {
                h.state = ProviderState::Unavailable;
            }
            FailureKind::TransientNetwork | FailureKind::CliCrash => {
                h.state = ProviderState::Degraded;
            }
            FailureKind::Timeout
            | FailureKind::ModelUnavailable
            | FailureKind::ContextExhausted
            | FailureKind::ToolOrTaskFailure => {}
        }

        self.storage.upsert_provider_health(&h)
    }
}

fn build_prompt(task: &TaskRecord, checkpoint: Option<&Checkpoint>) -> String {
    let mut prompt = format!(
        "Task: {}\nRole: {}\n\nInstructions:\n{}\n",
        task.title, task.role, task.prompt
    );
    if !task.acceptance_criteria.is_empty() {
        prompt.push_str("\nAcceptance Criteria:\n");
        for c in &task.acceptance_criteria {
            prompt.push_str(&format!("- {c}\n"));
        }
    }
    if let Some(cp) = checkpoint {
        let files: Vec<String> = cp
            .changed_files
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        prompt.push_str(&format!(
            "\n--- HANDOFF CHECKPOINT (Attempt #{}) ---\n\
            Previous Provider: {:?}\n\
            Summary: {}\n\
            Already Modified/Untracked Files: {}\n\
            Diff Stat:\n{}\n\
            CRITICAL CONTINUATION RULE: Inspect the existing Git diff and files in this worktree first. \
            Do NOT redo completed work or discard existing partial changes. Continue only the remaining unfinished work.\n",
            cp.attempt_number,
            cp.previous_provider,
            cp.completed_summary,
            if files.is_empty() { "none".to_string() } else { files.join(", ") },
            cp.diff_stat,
        ));
    }
    prompt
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
}
