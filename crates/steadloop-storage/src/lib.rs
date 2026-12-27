use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use steadloop_core::{
    AgentEvent, AgentEventKind, BlockedReason, Checkpoint, CheckpointId, ExecutionId,
    ExecutionRecord, ExecutionStatus, ProjectId, ProjectRecord, ProviderHealthRecord, ProviderId,
    Result, SteadloopError, TaskId, TaskRecord, TaskSpec, TaskState,
};

#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
}

impl Storage {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = db_path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path).map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        storage.migrate()?;
        Ok(storage)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn =
            Connection::open_in_memory().map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        storage.migrate()?;
        Ok(storage)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.lock()?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                repo_path TEXT NOT NULL UNIQUE,
                default_branch TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                prompt TEXT NOT NULL,
                role TEXT NOT NULL,
                complexity TEXT NOT NULL,
                effort TEXT NOT NULL,
                repo_path TEXT NOT NULL,
                base_branch TEXT,
                worktree_path TEXT,
                branch_name TEXT,
                routing_policy TEXT NOT NULL,
                state TEXT NOT NULL,
                assigned_provider TEXT,
                assigned_model TEXT,
                attempt_count INTEGER NOT NULL DEFAULT 0,
                handoff_count INTEGER NOT NULL DEFAULT 0,
                lease_owner TEXT,
                lease_pid INTEGER,
                lease_expires_at TEXT,
                idempotency_key TEXT UNIQUE,
                acceptance_criteria TEXT NOT NULL,
                last_error TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS executions (
                id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                failure_kind TEXT,
                output TEXT NOT NULL,
                changed_files TEXT NOT NULL,
                duration_ms INTEGER NOT NULL,
                attempt_number INTEGER NOT NULL DEFAULT 1,
                provider_session_id TEXT,
                pid INTEGER,
                started_at TEXT NOT NULL,
                finished_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS execution_events (
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                execution_id TEXT NOT NULL,
                attempt_number INTEGER NOT NULL,
                provider TEXT NOT NULL,
                kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (task_id, seq)
            );
            CREATE INDEX IF NOT EXISTS idx_execution_events_exec ON execution_events(execution_id, seq);

            CREATE TABLE IF NOT EXISTS checkpoints (
                id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                attempt_number INTEGER NOT NULL,
                previous_provider TEXT,
                previous_model TEXT,
                worktree_path TEXT NOT NULL,
                branch_name TEXT NOT NULL,
                base_commit_sha TEXT NOT NULL,
                git_status TEXT NOT NULL,
                changed_files TEXT NOT NULL,
                diff_stat TEXT NOT NULL,
                diff_excerpt TEXT NOT NULL,
                completed_summary TEXT NOT NULL,
                remaining_work TEXT NOT NULL,
                failure_kind TEXT,
                error_summary TEXT,
                progress_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS provider_health (
                provider TEXT PRIMARY KEY,
                state TEXT NOT NULL,
                installed INTEGER NOT NULL,
                authenticated INTEGER NOT NULL,
                manually_disabled INTEGER NOT NULL DEFAULT 0,
                cooldown_until TEXT,
                consecutive_failures INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                last_checked_at TEXT
            );

            CREATE TABLE IF NOT EXISTS audit_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                event_type TEXT NOT NULL,
                entity_id TEXT,
                details TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            ",
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        Self::ensure_column(
            &conn,
            "executions",
            "attempt_number",
            "INTEGER NOT NULL DEFAULT 1",
        )?;
        Self::ensure_column(&conn, "executions", "provider_session_id", "TEXT")?;
        Self::ensure_column(&conn, "executions", "pid", "INTEGER")?;
        Self::ensure_column(&conn, "tasks", "archived_at", "TEXT")?;
        Self::ensure_column(
            &conn,
            "tasks",
            "provider_lineage_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        Self::ensure_column(
            &conn,
            "tasks",
            "depends_on_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        Self::ensure_column(&conn, "tasks", "blocked_reason", "TEXT")?;
        Self::ensure_column(
            &conn,
            "tasks",
            "cooldown_retry_count",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        Self::ensure_column(&conn, "projects", "run_command", "TEXT")?;
        Self::ensure_column(&conn, "projects", "setup_command", "TEXT")?;
        Self::ensure_column(&conn, "projects", "check_command", "TEXT")?;
        Self::ensure_column(
            &conn,
            "projects",
            "copy_files_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        Self::ensure_column(
            &conn,
            "checkpoints",
            "progress_json",
            "TEXT NOT NULL DEFAULT '{}'",
        )?;
        Ok(())
    }

    fn ensure_column(conn: &Connection, table: &str, col: &str, col_def: &str) -> Result<()> {
        let pragma = format!("PRAGMA table_info({table})");
        let mut stmt = conn
            .prepare(&pragma)
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut rows = stmt
            .query([])
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut exists = false;
        while let Some(row) = rows
            .next()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?
        {
            let name: String = row
                .get(1)
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            if name == col {
                exists = true;
                break;
            }
        }
        if !exists {
            let alter = format!("ALTER TABLE {table} ADD COLUMN {col} {col_def}");
            conn.execute(&alter, [])
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|e| SteadloopError::Storage(format!("mutex poisoned: {e}")))
    }

    pub fn create_task(&self, spec: &TaskSpec) -> Result<TaskRecord> {
        let mut conn = self.lock()?;
        if let Some(ref key) = spec.idempotency_key
            && let Some(existing) = Self::get_task_by_idempotency_key_inner(&conn, key)?
        {
            return Ok(existing);
        }

        let mut deduped_deps: Vec<TaskId> = Vec::new();
        for dep in &spec.depends_on {
            if !deduped_deps.contains(dep) {
                let exists: Option<String> = conn
                    .query_row(
                        "SELECT id FROM tasks WHERE id = ?1",
                        params![dep.as_str()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| SteadloopError::Storage(e.to_string()))?;
                if exists.is_none() {
                    return Err(SteadloopError::NotFound(format!("dependency task {dep}")));
                }
                deduped_deps.push(dep.clone());
            }
        }

        let now = Utc::now();
        let record = TaskRecord {
            id: TaskId::new(),
            title: spec.title.clone(),
            prompt: spec.prompt.clone(),
            role: spec.role,
            complexity: spec.complexity,
            effort: spec.effort,
            repo_path: spec.repo_path.clone(),
            base_branch: spec.base_branch.clone(),
            worktree_path: None,
            branch_name: None,
            routing_policy: spec.routing_policy,
            state: TaskState::Pending,
            assigned_provider: None,
            assigned_model: None,
            attempt_count: 0,
            handoff_count: 0,
            lease_owner: None,
            lease_pid: None,
            lease_expires_at: None,
            idempotency_key: spec.idempotency_key.clone(),
            acceptance_criteria: spec.acceptance_criteria.clone(),
            last_error: None,
            created_at: now,
            updated_at: now,
            archived_at: None,
            provider_lineage: Vec::new(),
            depends_on: deduped_deps,
            blocked_reason: None,
            cooldown_retry_count: 0,
        };

        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO tasks (
                id, title, prompt, role, complexity, effort, repo_path, base_branch,
                worktree_path, branch_name, routing_policy, state, assigned_provider, assigned_model,
                attempt_count, handoff_count, lease_owner, lease_pid, lease_expires_at,
                idempotency_key, acceptance_criteria, last_error, created_at, updated_at,
                depends_on_json
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
            params![
                record.id.as_str(),
                record.title,
                record.prompt,
                serde_json::to_string(&record.role).unwrap(),
                serde_json::to_string(&record.complexity).unwrap(),
                serde_json::to_string(&record.effort).unwrap(),
                record.repo_path.to_string_lossy().to_string(),
                record.base_branch,
                Option::<String>::None,
                Option::<String>::None,
                serde_json::to_string(&record.routing_policy).unwrap(),
                serde_json::to_string(&record.state).unwrap(),
                Option::<String>::None,
                Option::<String>::None,
                record.attempt_count,
                record.handoff_count,
                Option::<String>::None,
                Option::<u32>::None,
                Option::<String>::None,
                record.idempotency_key,
                serde_json::to_string(&record.acceptance_criteria).unwrap(),
                Option::<String>::None,
                record.created_at.to_rfc3339(),
                record.updated_at.to_rfc3339(),
                serde_json::to_string(&record.depends_on).unwrap(),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        Ok(record)
    }

    fn get_task_by_idempotency_key_inner(
        conn: &Connection,
        key: &str,
    ) -> Result<Option<TaskRecord>> {
        conn.query_row(
            "SELECT * FROM tasks WHERE idempotency_key = ?1",
            params![key],
            Self::row_to_task,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))
    }

    pub fn get_task(&self, id: &TaskId) -> Result<TaskRecord> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT * FROM tasks WHERE id = ?1",
            params![id.as_str()],
            Self::row_to_task,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))?
        .ok_or_else(|| SteadloopError::NotFound(format!("task {id}")))
    }

    pub fn list_tasks(&self, state_filter: Option<TaskState>) -> Result<Vec<TaskRecord>> {
        let conn = self.lock()?;
        let mut out = Vec::new();
        if let Some(state) = state_filter {
            let state_str = serde_json::to_string(&state).unwrap();
            let mut stmt = conn
                .prepare("SELECT * FROM tasks WHERE state = ?1 ORDER BY created_at DESC")
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![state_str], Self::row_to_task)
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            for r in rows {
                out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
            }
        } else {
            let mut stmt = conn
                .prepare("SELECT * FROM tasks ORDER BY created_at DESC")
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], Self::row_to_task)
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            for r in rows {
                out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
            }
        }
        Ok(out)
    }

    pub fn list_dependent_tasks(&self, upstream_id: &TaskId) -> Result<Vec<TaskRecord>> {
        let all = self.list_tasks(None)?;
        Ok(all
            .into_iter()
            .filter(|t| t.depends_on.contains(upstream_id))
            .collect())
    }

    pub fn set_task_worktree(
        &self,
        id: &TaskId,
        worktree_path: &Path,
        branch_name: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE tasks SET worktree_path = ?1, branch_name = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                worktree_path.to_string_lossy().to_string(),
                branch_name,
                now,
                id.as_str()
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn clear_task_worktree(&self, id: &TaskId, clear_branch: bool) -> Result<TaskRecord> {
        {
            let conn = self.lock()?;
            let now = Utc::now().to_rfc3339();
            if clear_branch {
                conn.execute(
                    "UPDATE tasks SET worktree_path = NULL, branch_name = NULL, updated_at = ?1 WHERE id = ?2",
                    params![now, id.as_str()],
                )
            } else {
                conn.execute(
                    "UPDATE tasks SET worktree_path = NULL, updated_at = ?1 WHERE id = ?2",
                    params![now, id.as_str()],
                )
            }
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        }
        self.get_task(id)
    }

    pub fn append_task_feedback(&self, id: &TaskId, feedback: &str) -> Result<TaskRecord> {
        let trimmed = feedback.trim();
        let mut task = self.get_task(id)?;
        if !trimmed.is_empty() {
            let updated_prompt = format!("{}\n\n--- Review Feedback ---\n{}", task.prompt, trimmed);
            let now = Utc::now();
            let conn = self.lock()?;
            conn.execute(
                "UPDATE tasks SET prompt = ?1, updated_at = ?2 WHERE id = ?3",
                params![updated_prompt, now.to_rfc3339(), id.as_str()],
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            task.prompt = updated_prompt;
            task.updated_at = now;
        }
        Ok(task)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transition_task(
        &self,
        id: &TaskId,
        next: TaskState,
        provider: Option<&ProviderId>,
        model: Option<&str>,
        last_error: Option<&str>,
        inc_attempt: bool,
        inc_handoff: bool,
    ) -> Result<TaskRecord> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let current: TaskRecord = tx
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id.as_str()],
                Self::row_to_task,
            )
            .optional()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?
            .ok_or_else(|| SteadloopError::NotFound(format!("task {id}")))?;

        if !current.state.can_transition_to(next) {
            return Err(SteadloopError::InvalidStateTransition {
                from: current.state.to_string(),
                to: next.to_string(),
            });
        }

        let now = Utc::now();
        let next_attempt = current.attempt_count + u32::from(inc_attempt);
        let next_handoff = current.handoff_count + u32::from(inc_handoff);
        let next_provider = provider
            .map(|p| serde_json::to_string(p).unwrap())
            .or_else(|| {
                current
                    .assigned_provider
                    .as_ref()
                    .map(|p| serde_json::to_string(p).unwrap())
            });
        let next_model = model
            .map(str::to_string)
            .or_else(|| current.assigned_model.clone());
        let next_error = last_error.map(str::to_string);
        let mut next_lineage = current.provider_lineage.clone();
        if let Some(p) = provider
            && next_lineage.last() != Some(p)
        {
            next_lineage.push(p.clone());
        }
        let next_lineage_json = serde_json::to_string(&next_lineage).unwrap();
        let next_blocked_reason = if next == TaskState::Blocked {
            current
                .blocked_reason
                .map(|r| serde_json::to_string(&r).unwrap())
        } else {
            None
        };

        tx.execute(
            "UPDATE tasks SET state = ?1, assigned_provider = ?2, assigned_model = ?3,
             attempt_count = ?4, handoff_count = ?5, last_error = ?6, updated_at = ?7,
             provider_lineage_json = ?8, blocked_reason = ?9
             WHERE id = ?10",
            params![
                serde_json::to_string(&next).unwrap(),
                next_provider,
                next_model,
                next_attempt,
                next_handoff,
                next_error,
                now.to_rfc3339(),
                next_lineage_json,
                next_blocked_reason,
                id.as_str(),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        let updated = tx
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id.as_str()],
                Self::row_to_task,
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(updated)
    }

    pub fn set_task_archived(
        &self,
        id: &TaskId,
        archived_at: Option<DateTime<Utc>>,
    ) -> Result<TaskRecord> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let current: TaskRecord = tx
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id.as_str()],
                Self::row_to_task,
            )
            .optional()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?
            .ok_or_else(|| SteadloopError::NotFound(format!("task {id}")))?;

        if archived_at.is_some() && !current.state.is_terminal() {
            return Err(SteadloopError::Conflict(format!(
                "only terminal tasks can be archived (current state: {})",
                current.state
            )));
        }

        let now = Utc::now();
        tx.execute(
            "UPDATE tasks SET archived_at = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                archived_at.map(|dt| dt.to_rfc3339()),
                now.to_rfc3339(),
                id.as_str(),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        let updated = tx
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id.as_str()],
                Self::row_to_task,
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(updated)
    }

    pub fn set_task_blocked_reason(
        &self,
        id: &TaskId,
        reason: Option<BlockedReason>,
    ) -> Result<TaskRecord> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM tasks WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        if exists.is_none() {
            return Err(SteadloopError::NotFound(format!("task {id}")));
        }

        let now = Utc::now().to_rfc3339();
        let reason_json = reason.map(|r| serde_json::to_string(&r).unwrap());
        tx.execute(
            "UPDATE tasks SET blocked_reason = ?1, updated_at = ?2 WHERE id = ?3",
            params![reason_json, now, id.as_str()],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        let updated = tx
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id.as_str()],
                Self::row_to_task,
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(updated)
    }

    pub fn increment_cooldown_retry(&self, id: &TaskId) -> Result<u32> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let now = Utc::now().to_rfc3339();
        let changed = tx
            .execute(
                "UPDATE tasks SET cooldown_retry_count = cooldown_retry_count + 1, updated_at = ?1 WHERE id = ?2",
                params![now, id.as_str()],
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        if changed == 0 {
            return Err(SteadloopError::NotFound(format!("task {id}")));
        }
        let count: u32 = tx
            .query_row(
                "SELECT cooldown_retry_count FROM tasks WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(count)
    }

    pub fn reset_cooldown_retry(&self, id: &TaskId) -> Result<()> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let changed = conn
            .execute(
                "UPDATE tasks SET cooldown_retry_count = 0, updated_at = ?1 WHERE id = ?2",
                params![now, id.as_str()],
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        if changed == 0 {
            return Err(SteadloopError::NotFound(format!("task {id}")));
        }
        Ok(())
    }

    pub fn list_auto_resumable_blocked_tasks(&self) -> Result<Vec<TaskRecord>> {
        let conn = self.lock()?;
        let blocked_state = serde_json::to_string(&TaskState::Blocked).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT * FROM tasks WHERE state = ?1 AND blocked_reason IS NOT NULL ORDER BY created_at ASC",
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![blocked_state], Self::row_to_task)
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            let task = r.map_err(|e| SteadloopError::Storage(e.to_string()))?;
            if task
                .blocked_reason
                .is_some_and(|reason| reason.is_auto_resumable())
            {
                out.push(task);
            }
        }
        Ok(out)
    }

    /// Atomically acquire a single-owner execution lease for a task.
    pub fn acquire_lease(&self, id: &TaskId, owner: &str, pid: u32, ttl_secs: u64) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let now = Utc::now();
        let expires = now + chrono::Duration::seconds(ttl_secs as i64);

        let existing: Option<(Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT lease_owner, lease_expires_at FROM tasks WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        let Some((cur_owner, cur_exp)) = existing else {
            return Err(SteadloopError::NotFound(format!("task {id}")));
        };

        if let (Some(o), Some(exp_str)) = (cur_owner, cur_exp)
            && let Ok(exp_dt) = DateTime::parse_from_rfc3339(&exp_str)
            && exp_dt.with_timezone(&Utc) > now
            && o != owner
        {
            return Err(SteadloopError::Conflict(format!(
                "task {id} already leased by {o} until {exp_str}"
            )));
        }

        tx.execute(
            "UPDATE tasks SET lease_owner = ?1, lease_pid = ?2, lease_expires_at = ?3, updated_at = ?4 WHERE id = ?5",
            params![owner, pid, expires.to_rfc3339(), now.to_rfc3339(), id.as_str()],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn release_lease(&self, id: &TaskId, owner: &str) -> Result<()> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE tasks SET lease_owner = NULL, lease_pid = NULL, lease_expires_at = NULL, updated_at = ?1
             WHERE id = ?2 AND (lease_owner = ?3 OR lease_owner IS NULL)",
            params![now, id.as_str(), owner],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn find_orphaned_running_tasks(&self) -> Result<Vec<TaskRecord>> {
        let conn = self.lock()?;
        let running = serde_json::to_string(&TaskState::Running).unwrap();
        let checkpointing = serde_json::to_string(&TaskState::Checkpointing).unwrap();
        let mut stmt = conn
            .prepare("SELECT * FROM tasks WHERE state = ?1 OR state = ?2")
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![running, checkpointing], Self::row_to_task)
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn clear_lease_force(&self, id: &TaskId) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE tasks SET lease_owner = NULL, lease_pid = NULL, lease_expires_at = NULL WHERE id = ?1",
            params![id.as_str()],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn save_execution(&self, exec: &ExecutionRecord) -> Result<()> {
        let conn = self.lock()?;
        let finished_str = exec.finished_at.map(|d| d.to_rfc3339()).unwrap_or_default();
        conn.execute(
            "INSERT INTO executions (
                id, task_id, provider, model, status, failure_kind, output, changed_files,
                duration_ms, attempt_number, provider_session_id, pid, started_at, finished_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
            ON CONFLICT(id) DO UPDATE SET
                status = excluded.status,
                failure_kind = excluded.failure_kind,
                output = excluded.output,
                changed_files = excluded.changed_files,
                duration_ms = excluded.duration_ms,
                attempt_number = excluded.attempt_number,
                provider_session_id = COALESCE(excluded.provider_session_id, executions.provider_session_id),
                pid = COALESCE(excluded.pid, executions.pid),
                finished_at = excluded.finished_at",
            params![
                exec.id.as_str(),
                exec.task_id.as_str(),
                serde_json::to_string(&exec.provider).unwrap(),
                exec.model,
                serde_json::to_string(&exec.status).unwrap(),
                exec.failure_kind
                    .map(|f| serde_json::to_string(&f).unwrap()),
                exec.output,
                serde_json::to_string(&exec.changed_files).unwrap(),
                exec.duration_ms as i64,
                exec.attempt_number,
                exec.provider_session_id,
                exec.pid,
                exec.started_at.to_rfc3339(),
                finished_str,
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn mark_running_executions_interrupted(&self, task_id: &TaskId) -> Result<()> {
        let conn = self.lock()?;
        let running = serde_json::to_string(&ExecutionStatus::Running).unwrap();
        let failed = serde_json::to_string(&ExecutionStatus::Failed).unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE executions SET status = ?1, finished_at = ?2 WHERE task_id = ?3 AND status = ?4",
            params![failed, now, task_id.as_str(), running],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn append_execution_event(
        &self,
        task_id: &TaskId,
        execution_id: &ExecutionId,
        attempt_number: u32,
        provider: &ProviderId,
        kind: &AgentEventKind,
    ) -> Result<AgentEvent> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let next_seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM execution_events WHERE task_id = ?1",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let now = Utc::now();
        let payload_json =
            serde_json::to_string(kind).map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO execution_events (
                task_id, seq, execution_id, attempt_number, provider, kind, payload_json, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                task_id.as_str(),
                next_seq,
                execution_id.as_str(),
                attempt_number,
                serde_json::to_string(provider).unwrap(),
                kind.kind_name(),
                payload_json,
                now.to_rfc3339(),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;

        Ok(AgentEvent {
            seq: next_seq.max(1) as u64,
            task_id: task_id.clone(),
            execution_id: execution_id.clone(),
            attempt_number,
            provider: provider.clone(),
            timestamp: now,
            kind: kind.clone(),
        })
    }

    pub fn list_execution_events(
        &self,
        task_id: &TaskId,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<AgentEvent>> {
        let conn = self.lock()?;
        let clamped = limit.clamp(1, 1000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT task_id, seq, execution_id, attempt_number, provider, payload_json, created_at
                 FROM execution_events
                 WHERE task_id = ?1 AND seq > ?2
                 ORDER BY seq ASC
                 LIMIT ?3",
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(
                params![task_id.as_str(), after_seq as i64, clamped],
                Self::row_to_execution_event,
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn latest_event_seq(&self, task_id: &TaskId) -> Result<u64> {
        let conn = self.lock()?;
        let max_seq: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM execution_events WHERE task_id = ?1",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(max_seq.max(0) as u64)
    }

    pub fn list_executions(&self, task_id: Option<&TaskId>) -> Result<Vec<ExecutionRecord>> {
        let conn = self.lock()?;
        let mut out = Vec::new();
        if let Some(tid) = task_id {
            let mut stmt = conn
                .prepare("SELECT * FROM executions WHERE task_id = ?1 ORDER BY started_at ASC")
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![tid.as_str()], Self::row_to_execution)
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            for r in rows {
                out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
            }
        } else {
            let mut stmt = conn
                .prepare("SELECT * FROM executions ORDER BY started_at DESC")
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], Self::row_to_execution)
                .map_err(|e| SteadloopError::Storage(e.to_string()))?;
            for r in rows {
                out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
            }
        }
        Ok(out)
    }

    pub fn save_checkpoint(&self, cp: &Checkpoint) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO checkpoints (
                id, task_id, attempt_number, previous_provider, previous_model,
                worktree_path, branch_name, base_commit_sha, git_status, changed_files,
                diff_stat, diff_excerpt, completed_summary, remaining_work,
                failure_kind, error_summary, progress_json, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                cp.id.as_str(),
                cp.task_id.as_str(),
                cp.attempt_number,
                cp.previous_provider
                    .as_ref()
                    .map(|p| serde_json::to_string(p).unwrap()),
                cp.previous_model,
                cp.worktree_path.to_string_lossy().to_string(),
                cp.branch_name,
                cp.base_commit_sha,
                cp.git_status,
                serde_json::to_string(&cp.changed_files).unwrap(),
                cp.diff_stat,
                cp.diff_excerpt,
                cp.completed_summary,
                cp.remaining_work,
                cp.failure_kind.map(|f| serde_json::to_string(&f).unwrap()),
                cp.error_summary,
                serde_json::to_string(&cp.progress).unwrap(),
                cp.created_at.to_rfc3339(),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn latest_checkpoint(&self, task_id: &TaskId) -> Result<Option<Checkpoint>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT * FROM checkpoints WHERE task_id = ?1 ORDER BY created_at DESC LIMIT 1",
            params![task_id.as_str()],
            Self::row_to_checkpoint,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))
    }

    pub fn list_checkpoints(&self, task_id: &TaskId) -> Result<Vec<Checkpoint>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT * FROM checkpoints WHERE task_id = ?1 ORDER BY created_at ASC")
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![task_id.as_str()], Self::row_to_checkpoint)
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn upsert_provider_health(&self, h: &ProviderHealthRecord) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO provider_health (
                provider, state, installed, authenticated, manually_disabled,
                cooldown_until, consecutive_failures, last_error, last_checked_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(provider) DO UPDATE SET
                state = excluded.state,
                installed = excluded.installed,
                authenticated = excluded.authenticated,
                manually_disabled = excluded.manually_disabled,
                cooldown_until = excluded.cooldown_until,
                consecutive_failures = excluded.consecutive_failures,
                last_error = excluded.last_error,
                last_checked_at = excluded.last_checked_at",
            params![
                serde_json::to_string(&h.provider).unwrap(),
                serde_json::to_string(&h.state).unwrap(),
                i32::from(h.installed),
                i32::from(h.authenticated),
                i32::from(h.manually_disabled),
                h.cooldown_until.map(|d| d.to_rfc3339()),
                h.consecutive_failures,
                h.last_error,
                h.last_checked_at.map(|d| d.to_rfc3339()),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn get_provider_health(
        &self,
        provider: &ProviderId,
    ) -> Result<Option<ProviderHealthRecord>> {
        let conn = self.lock()?;
        let p_str = serde_json::to_string(provider).unwrap();
        conn.query_row(
            "SELECT * FROM provider_health WHERE provider = ?1",
            params![p_str],
            Self::row_to_provider_health,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))
    }

    pub fn delete_provider_health(&self, provider: &ProviderId) -> Result<()> {
        self.lock()?
            .execute(
                "DELETE FROM provider_health WHERE provider = ?1",
                params![serde_json::to_string(provider).unwrap()],
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn list_provider_health(&self) -> Result<Vec<ProviderHealthRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT * FROM provider_health ORDER BY provider ASC")
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], Self::row_to_provider_health)
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn add_project(
        &self,
        name: &str,
        repo_path: &Path,
        default_branch: Option<&str>,
    ) -> Result<ProjectRecord> {
        let conn = self.lock()?;
        let record = ProjectRecord {
            id: ProjectId::new(),
            name: name.to_string(),
            repo_path: repo_path.to_path_buf(),
            default_branch: default_branch.map(str::to_string),
            created_at: Utc::now(),
            run_command: None,
            setup_command: None,
            check_command: None,
            copy_files: vec![],
        };
        conn.execute(
            "INSERT INTO projects (id, name, repo_path, default_branch, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                record.id.as_str(),
                record.name,
                record.repo_path.to_string_lossy().to_string(),
                record.default_branch,
                record.created_at.to_rfc3339(),
            ],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(record)
    }

    fn row_to_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRecord> {
        Ok(ProjectRecord {
            id: ProjectId::from_string(row.get::<_, String>("id")?),
            name: row.get("name")?,
            repo_path: PathBuf::from(row.get::<_, String>("repo_path")?),
            default_branch: row.get("default_branch")?,
            created_at: parse_dt(&row.get::<_, String>("created_at")?),
            run_command: row.get("run_command")?,
            setup_command: row.get("setup_command")?,
            check_command: row.get("check_command")?,
            copy_files: serde_json::from_str(&row.get::<_, String>("copy_files_json")?)
                .unwrap_or_default(),
        })
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT * FROM projects ORDER BY created_at DESC")
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], Self::row_to_project)
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SteadloopError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// The registered project that a task's repository belongs to.
    pub fn project_for_repo(&self, repo_path: &Path) -> Result<Option<ProjectRecord>> {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let wanted = real(repo_path);
        Ok(self
            .list_projects()?
            .into_iter()
            .find(|p| p.repo_path == repo_path || real(&p.repo_path) == wanted))
    }

    pub fn set_project_run_command(
        &self,
        id: &str,
        run_command: Option<&str>,
    ) -> Result<ProjectRecord> {
        let conn = self.lock()?;
        conn.query_row(
            "UPDATE projects SET run_command = ?1 WHERE id = ?2 RETURNING *",
            params![run_command.and_then(non_blank), id],
            Self::row_to_project,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))?
        .ok_or_else(|| SteadloopError::NotFound(format!("project {id}")))
    }

    /// Changes the commands that are given. A blank one is removed.
    pub fn set_project_checks(
        &self,
        id: &str,
        setup_command: Option<&str>,
        check_command: Option<&str>,
    ) -> Result<ProjectRecord> {
        let conn = self.lock()?;
        conn.query_row(
            "UPDATE projects SET
                setup_command = CASE WHEN ?1 THEN ?2 ELSE setup_command END,
                check_command = CASE WHEN ?3 THEN ?4 ELSE check_command END
             WHERE id = ?5 RETURNING *",
            params![
                setup_command.is_some(),
                setup_command.and_then(non_blank),
                check_command.is_some(),
                check_command.and_then(non_blank),
                id,
            ],
            Self::row_to_project,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))?
        .ok_or_else(|| SteadloopError::NotFound(format!("project {id}")))
    }

    /// Replaces the list of ignored files that new worktrees get a copy of.
    pub fn set_project_copy_files(&self, id: &str, files: &[String]) -> Result<ProjectRecord> {
        let conn = self.lock()?;
        conn.query_row(
            "UPDATE projects SET copy_files_json = ?1 WHERE id = ?2 RETURNING *",
            params![serde_json::to_string(files).unwrap(), id],
            Self::row_to_project,
        )
        .optional()
        .map_err(|e| SteadloopError::Storage(e.to_string()))?
        .ok_or_else(|| SteadloopError::NotFound(format!("project {id}")))
    }

    pub fn remove_project(&self, id_or_name: &str) -> Result<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "DELETE FROM projects WHERE id = ?1 OR name = ?1",
                params![id_or_name],
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(n > 0)
    }

    pub fn append_audit_log(
        &self,
        event_type: &str,
        entity_id: Option<&str>,
        details: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO audit_logs (event_type, entity_id, details, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![event_type, entity_id, details, Utc::now().to_rfc3339()],
        )
        .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn list_audit_logs(&self, limit: usize) -> Result<Vec<(String, Option<String>, String)>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT event_type, entity_id, details FROM audit_logs ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|e| SteadloopError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| SteadloopError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
        let id: String = row.get("id")?;
        let role_s: String = row.get("role")?;
        let comp_s: String = row.get("complexity")?;
        let eff_s: String = row.get("effort")?;
        let rp_s: String = row.get("repo_path")?;
        let wt_s: Option<String> = row.get("worktree_path")?;
        let pol_s: String = row.get("routing_policy")?;
        let state_s: String = row.get("state")?;
        let prov_s: Option<String> = row.get("assigned_provider")?;
        let exp_s: Option<String> = row.get("lease_expires_at")?;
        let acc_s: String = row.get("acceptance_criteria")?;
        let created_s: String = row.get("created_at")?;
        let updated_s: String = row.get("updated_at")?;
        let archived_s: Option<String> = row.get("archived_at").unwrap_or(None);
        let lineage_s: String = row
            .get("provider_lineage_json")
            .unwrap_or_else(|_| "[]".to_string());
        let depends_s: String = row
            .get("depends_on_json")
            .unwrap_or_else(|_| "[]".to_string());
        let blocked_reason_s: Option<String> = row.get("blocked_reason").unwrap_or(None);
        let blocked_reason = blocked_reason_s.and_then(|s| {
            serde_json::from_str::<BlockedReason>(&s)
                .or_else(|_| serde_json::from_value::<BlockedReason>(serde_json::Value::String(s)))
                .ok()
        });
        let cooldown_retry_count: u32 = row.get("cooldown_retry_count").unwrap_or(0);

        Ok(TaskRecord {
            id: TaskId::from_string(id),
            title: row.get("title")?,
            prompt: row.get("prompt")?,
            role: serde_json::from_str(&role_s).unwrap(),
            complexity: serde_json::from_str(&comp_s).unwrap(),
            effort: serde_json::from_str(&eff_s).unwrap(),
            repo_path: PathBuf::from(rp_s),
            base_branch: row.get("base_branch")?,
            worktree_path: wt_s.map(PathBuf::from),
            branch_name: row.get("branch_name")?,
            routing_policy: serde_json::from_str(&pol_s).unwrap(),
            state: serde_json::from_str(&state_s).unwrap(),
            assigned_provider: prov_s.and_then(|s| serde_json::from_str(&s).ok()),
            assigned_model: row.get("assigned_model")?,
            attempt_count: row.get("attempt_count")?,
            handoff_count: row.get("handoff_count")?,
            lease_owner: row.get("lease_owner")?,
            lease_pid: row.get("lease_pid")?,
            lease_expires_at: exp_s.map(|s| parse_dt(&s)),
            idempotency_key: row.get("idempotency_key")?,
            acceptance_criteria: serde_json::from_str(&acc_s).unwrap_or_default(),
            last_error: row.get("last_error")?,
            created_at: parse_dt(&created_s),
            updated_at: parse_dt(&updated_s),
            archived_at: archived_s.map(|s| parse_dt(&s)),
            provider_lineage: serde_json::from_str(&lineage_s).unwrap_or_default(),
            depends_on: serde_json::from_str(&depends_s).unwrap_or_default(),
            blocked_reason,
            cooldown_retry_count,
        })
    }

    fn row_to_execution(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExecutionRecord> {
        let id: String = row.get("id")?;
        let task_id: String = row.get("task_id")?;
        let prov_s: String = row.get("provider")?;
        let status_s: String = row.get("status")?;
        let fk_s: Option<String> = row.get("failure_kind")?;
        let cf_s: String = row.get("changed_files")?;
        let dur: i64 = row.get("duration_ms")?;
        let attempt_number: u32 = row.get("attempt_number").unwrap_or(1);
        let provider_session_id: Option<String> = row.get("provider_session_id").unwrap_or(None);
        let pid: Option<u32> = row.get("pid").unwrap_or(None);
        let started_s: String = row.get("started_at")?;
        let finished_s: String = row.get("finished_at")?;

        Ok(ExecutionRecord {
            id: ExecutionId::from_string(id),
            task_id: TaskId::from_string(task_id),
            provider: serde_json::from_str(&prov_s).unwrap(),
            model: row.get("model")?,
            status: serde_json::from_str(&status_s).unwrap(),
            failure_kind: fk_s.and_then(|s| serde_json::from_str(&s).ok()),
            output: row.get("output")?,
            changed_files: serde_json::from_str(&cf_s).unwrap_or_default(),
            duration_ms: dur.max(0) as u64,
            attempt_number,
            provider_session_id,
            pid,
            started_at: parse_dt(&started_s),
            finished_at: if finished_s.is_empty() {
                None
            } else {
                Some(parse_dt(&finished_s))
            },
        })
    }

    fn row_to_execution_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentEvent> {
        let task_id: String = row.get(0)?;
        let seq: i64 = row.get(1)?;
        let execution_id: String = row.get(2)?;
        let attempt_number: u32 = row.get(3)?;
        let prov_s: String = row.get(4)?;
        let payload_json: String = row.get(5)?;
        let created_s: String = row.get(6)?;

        Ok(AgentEvent {
            seq: seq.max(0) as u64,
            task_id: TaskId::from_string(task_id),
            execution_id: ExecutionId::from_string(execution_id),
            attempt_number,
            provider: serde_json::from_str(&prov_s).unwrap(),
            timestamp: parse_dt(&created_s),
            kind: serde_json::from_str(&payload_json).unwrap_or(AgentEventKind::RawLine {
                stream: steadloop_core::OutputStream::Stdout,
                text: payload_json,
            }),
        })
    }

    fn row_to_checkpoint(row: &rusqlite::Row<'_>) -> rusqlite::Result<Checkpoint> {
        let id: String = row.get("id")?;
        let task_id: String = row.get("task_id")?;
        let prov_s: Option<String> = row.get("previous_provider")?;
        let wt_s: String = row.get("worktree_path")?;
        let cf_s: String = row.get("changed_files")?;
        let fk_s: Option<String> = row.get("failure_kind")?;
        let progress_s: String = row.get("progress_json")?;
        let created_s: String = row.get("created_at")?;

        Ok(Checkpoint {
            id: CheckpointId::from_string(id),
            task_id: TaskId::from_string(task_id),
            attempt_number: row.get("attempt_number")?,
            previous_provider: prov_s.and_then(|s| serde_json::from_str(&s).ok()),
            previous_model: row.get("previous_model")?,
            worktree_path: PathBuf::from(wt_s),
            branch_name: row.get("branch_name")?,
            base_commit_sha: row.get("base_commit_sha")?,
            git_status: row.get("git_status")?,
            changed_files: serde_json::from_str(&cf_s).unwrap_or_default(),
            diff_stat: row.get("diff_stat")?,
            diff_excerpt: row.get("diff_excerpt")?,
            completed_summary: row.get("completed_summary")?,
            remaining_work: row.get("remaining_work")?,
            failure_kind: fk_s.and_then(|s| serde_json::from_str(&s).ok()),
            error_summary: row.get("error_summary")?,
            progress: serde_json::from_str(&progress_s).unwrap_or_default(),
            created_at: parse_dt(&created_s),
        })
    }

    fn row_to_provider_health(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProviderHealthRecord> {
        let prov_s: String = row.get("provider")?;
        let state_s: String = row.get("state")?;
        let cd_s: Option<String> = row.get("cooldown_until")?;
        let lc_s: Option<String> = row.get("last_checked_at")?;
        Ok(ProviderHealthRecord {
            provider: serde_json::from_str(&prov_s).unwrap(),
            state: serde_json::from_str(&state_s).unwrap(),
            installed: row.get::<_, i32>("installed")? != 0,
            authenticated: row.get::<_, i32>("authenticated")? != 0,
            manually_disabled: row.get::<_, i32>("manually_disabled")? != 0,
            cooldown_until: cd_s.map(|s| parse_dt(&s)),
            consecutive_failures: row.get("consecutive_failures")?,
            last_error: row.get("last_error")?,
            last_checked_at: lc_s.map(|s| parse_dt(&s)),
        })
    }
}

fn non_blank(s: &str) -> Option<&str> {
    Some(s.trim()).filter(|s| !s.is_empty())
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use steadloop_core::{AgentRole, EffortLevel, FailureKind, RoutingPolicy, TaskComplexity};

    fn sample_spec(key: Option<&str>) -> TaskSpec {
        TaskSpec {
            title: "Implement auth".into(),
            prompt: "Add JWT middleware".into(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Medium,
            effort: EffortLevel::Medium,
            repo_path: PathBuf::from("/tmp/repo"),
            base_branch: Some("main".into()),
            routing_policy: RoutingPolicy::Balanced,
            idempotency_key: key.map(str::to_string),
            acceptance_criteria: vec!["cargo test passes".into()],
            depends_on: vec![],
        }
    }

    #[test]
    fn idempotency_and_lease_exclusivity() {
        let store = Storage::open_in_memory().unwrap();
        let t1 = store.create_task(&sample_spec(Some("k1"))).unwrap();
        let t2 = store.create_task(&sample_spec(Some("k1"))).unwrap();
        assert_eq!(t1.id, t2.id);

        store.acquire_lease(&t1.id, "worker-a", 100, 60).unwrap();
        let err = store
            .acquire_lease(&t1.id, "worker-b", 101, 60)
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Conflict(_)));

        store.release_lease(&t1.id, "worker-a").unwrap();
        store.acquire_lease(&t1.id, "worker-b", 101, 60).unwrap();
    }

    #[test]
    fn state_transitions_and_checkpoints() {
        let store = Storage::open_in_memory().unwrap();
        let t = store.create_task(&sample_spec(None)).unwrap();
        let t = store
            .transition_task(
                &t.id,
                TaskState::Assigned,
                Some(&ProviderId::ClaudeCode),
                Some("claude-sonnet"),
                None,
                false,
                false,
            )
            .unwrap();
        assert_eq!(t.state, TaskState::Assigned);

        let cp = Checkpoint {
            id: CheckpointId::new(),
            task_id: t.id.clone(),
            attempt_number: 1,
            previous_provider: Some(ProviderId::ClaudeCode),
            previous_model: Some("claude-sonnet".into()),
            worktree_path: PathBuf::from("/tmp/wt"),
            branch_name: "steadloop/1".into(),
            base_commit_sha: "abc123".into(),
            git_status: "M src/lib.rs".into(),
            changed_files: vec![PathBuf::from("src/lib.rs")],
            diff_stat: "1 file changed".into(),
            diff_excerpt: "+fn hello() {}".into(),
            completed_summary: "Started auth".into(),
            remaining_work: "Finish tests".into(),
            failure_kind: Some(FailureKind::RateLimit),
            error_summary: Some("429".into()),
            progress: steadloop_core::CheckpointProgress {
                completed_steps: vec!["added login".into()],
                last_test_results: vec![steadloop_core::TestRun {
                    command: "cargo test".into(),
                    outcome: steadloop_core::TestOutcome::Failed,
                    counts: Some(steadloop_core::TestSummary {
                        passed: 1,
                        failed: 1,
                        summary: "1 passed, 1 failed".into(),
                    }),
                    summary: "1 passed, 1 failed".into(),
                    provider: ProviderId::ClaudeCode,
                    attempt_number: 1,
                    edited_since: true,
                }],
                ..Default::default()
            },
            created_at: Utc::now(),
        };
        store.save_checkpoint(&cp).unwrap();
        let loaded = store.latest_checkpoint(&t.id).unwrap().unwrap();
        assert_eq!(loaded.progress, cp.progress);
        assert_eq!(loaded.id, cp.id);
        assert_eq!(loaded.changed_files, vec![PathBuf::from("src/lib.rs")]);

        let mut cp2 = cp.clone();
        cp2.id = CheckpointId::new();
        cp2.attempt_number = 2;
        cp2.created_at = Utc::now() + chrono::Duration::seconds(1);
        store.save_checkpoint(&cp2).unwrap();

        let all_cps = store.list_checkpoints(&t.id).unwrap();
        assert_eq!(all_cps.len(), 2);
        assert_eq!(all_cps[0].attempt_number, 1);
        assert_eq!(all_cps[1].attempt_number, 2);

        let updated = store
            .append_task_feedback(&t.id, "Please add edge-case tests")
            .unwrap();
        assert!(updated.prompt.contains("--- Review Feedback ---"));
        assert!(updated.prompt.contains("Please add edge-case tests"));
    }

    #[test]
    fn execution_upsert_and_event_cursor_pagination() {
        let store = Storage::open_in_memory().unwrap();
        let t = store.create_task(&sample_spec(None)).unwrap();
        let exec_id = ExecutionId::new();

        store
            .save_execution(&ExecutionRecord {
                id: exec_id.clone(),
                task_id: t.id.clone(),
                provider: ProviderId::ClaudeCode,
                model: "sonnet".into(),
                status: ExecutionStatus::Running,
                failure_kind: None,
                output: String::new(),
                changed_files: vec![],
                duration_ms: 0,
                attempt_number: 1,
                provider_session_id: None,
                pid: Some(4242),
                started_at: Utc::now(),
                finished_at: None,
            })
            .unwrap();

        let listed = store.list_executions(Some(&t.id)).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].status, ExecutionStatus::Running);
        assert!(listed[0].finished_at.is_none());
        assert_eq!(listed[0].pid, Some(4242));

        let e1 = store
            .append_execution_event(
                &t.id,
                &exec_id,
                1,
                &ProviderId::ClaudeCode,
                &AgentEventKind::SessionStarted {
                    model: "sonnet".into(),
                    provider_session_id: Some("sess-123".into()),
                    pid: Some(4242),
                },
            )
            .unwrap();
        let e2 = store
            .append_execution_event(
                &t.id,
                &exec_id,
                1,
                &ProviderId::ClaudeCode,
                &AgentEventKind::ToolCallStarted {
                    call_id: Some("c1".into()),
                    tool_name: "bash".into(),
                    input_summary: "cargo test".into(),
                    command: Some("cargo test".into()),
                    file_path: None,
                    old_text: None,
                    new_text: None,
                    input_json: None,
                },
            )
            .unwrap();
        assert_eq!(e1.seq, 1);
        assert_eq!(e2.seq, 2);
        assert_eq!(store.latest_event_seq(&t.id).unwrap(), 2);

        let page1 = store.list_execution_events(&t.id, 0, 1).unwrap();
        assert_eq!(page1.len(), 1);
        assert_eq!(page1[0].seq, 1);

        let page2 = store.list_execution_events(&t.id, 1, 10).unwrap();
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].seq, 2);

        store.mark_running_executions_interrupted(&t.id).unwrap();
        let after_interrupt = store.list_executions(Some(&t.id)).unwrap();
        assert_eq!(after_interrupt[0].status, ExecutionStatus::Failed);
        assert!(after_interrupt[0].finished_at.is_some());
    }

    #[test]
    fn provider_lineage_and_task_archiving() {
        let store = Storage::open_in_memory().unwrap();
        let t = store
            .create_task(&TaskSpec {
                title: "Lineage & archive".into(),
                prompt: "Test".into(),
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
        assert!(t.archived_at.is_none());
        assert!(t.provider_lineage.is_empty());

        store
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
        let running = store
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
        assert_eq!(running.provider_lineage, vec![ProviderId::ClaudeCode]);

        // Archiving non-terminal task fails with Conflict
        let archive_err = store
            .set_task_archived(&t.id, Some(Utc::now()))
            .unwrap_err();
        assert!(matches!(archive_err, SteadloopError::Conflict(_)));

        // Handoff to Antigravity appends to provider_lineage
        store
            .transition_task(
                &t.id,
                TaskState::Checkpointing,
                None,
                None,
                None,
                false,
                false,
            )
            .unwrap();
        store
            .transition_task(&t.id, TaskState::Handoff, None, None, None, false, true)
            .unwrap();
        let reassigned = store
            .transition_task(
                &t.id,
                TaskState::Assigned,
                Some(&ProviderId::Antigravity),
                None,
                None,
                false,
                false,
            )
            .unwrap();
        assert_eq!(
            reassigned.provider_lineage,
            vec![ProviderId::ClaudeCode, ProviderId::Antigravity]
        );

        // Terminal task can be archived and unarchived
        store
            .transition_task(&t.id, TaskState::Failed, None, None, None, false, false)
            .unwrap();
        let archived = store.set_task_archived(&t.id, Some(Utc::now())).unwrap();
        assert!(archived.archived_at.is_some());
        let unarchived = store.set_task_archived(&t.id, None).unwrap();
        assert!(unarchived.archived_at.is_none());
    }

    #[test]
    fn task_dependencies_persisted_and_validated() {
        let store = Storage::open_in_memory().unwrap();
        let upstream = store.create_task(&sample_spec(None)).unwrap();

        let missing_err = store
            .create_task(&TaskSpec {
                depends_on: vec![TaskId::from_string("nonexistent-id")],
                ..sample_spec(None)
            })
            .unwrap_err();
        assert!(matches!(missing_err, SteadloopError::NotFound(_)));

        let downstream = store
            .create_task(&TaskSpec {
                depends_on: vec![upstream.id.clone(), upstream.id.clone()],
                ..sample_spec(None)
            })
            .unwrap();
        assert_eq!(downstream.depends_on, vec![upstream.id.clone()]);

        let deps = store.list_dependent_tasks(&upstream.id).unwrap();
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].id, downstream.id);
    }

    #[test]
    fn project_run_command_can_be_set_and_cleared() {
        let store = Storage::open_in_memory().unwrap();
        let proj = store
            .add_project("steadloop", Path::new("/tmp/steadloop"), Some("main"))
            .unwrap();
        assert!(proj.run_command.is_none());

        let updated = store
            .set_project_run_command(proj.id.as_str(), Some("npm run dev"))
            .unwrap();
        assert_eq!(updated.run_command.as_deref(), Some("npm run dev"));

        let cleared = store
            .set_project_run_command(proj.id.as_str(), Some("   "))
            .unwrap();
        assert!(cleared.run_command.is_none());
    }

    #[test]
    fn project_checks_change_one_at_a_time_and_are_found_by_repo() {
        let store = Storage::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let proj = store.add_project("app", dir.path(), None).unwrap();

        store
            .set_project_checks(proj.id.as_str(), Some("npm ci"), Some(" npm test "))
            .unwrap();
        let updated = store
            .set_project_checks(proj.id.as_str(), Some(""), None)
            .unwrap();
        assert_eq!(updated.setup_command, None);
        assert_eq!(updated.check_command.as_deref(), Some("npm test"));

        let found = store.project_for_repo(&dir.path().join(".")).unwrap();
        assert_eq!(found.unwrap().check_command.as_deref(), Some("npm test"));
        assert!(
            store
                .project_for_repo(Path::new("/other"))
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.set_project_checks("nope", None, None),
            Err(SteadloopError::NotFound(_))
        ));
    }

    #[test]
    fn blocked_reason_and_cooldown_retry_persist_and_clear_on_resume() {
        let storage = Storage::open_in_memory().unwrap();
        let task = storage.create_task(&sample_spec(None)).unwrap();
        storage
            .transition_task(
                &task.id,
                TaskState::Blocked,
                None,
                None,
                Some("cd"),
                false,
                false,
            )
            .unwrap();
        let blocked = storage
            .set_task_blocked_reason(&task.id, Some(BlockedReason::CooldownWaiting))
            .unwrap();
        assert_eq!(blocked.blocked_reason, Some(BlockedReason::CooldownWaiting));
        assert_eq!(storage.increment_cooldown_retry(&task.id).unwrap(), 1);
        assert_eq!(
            storage.list_auto_resumable_blocked_tasks().unwrap().len(),
            1
        );

        // Legacy NULL blocked_reason is treated as human-gated
        let legacy = storage.create_task(&sample_spec(None)).unwrap();
        storage
            .transition_task(
                &legacy.id,
                TaskState::Blocked,
                None,
                None,
                Some("old"),
                false,
                false,
            )
            .unwrap();
        assert_eq!(
            storage.list_auto_resumable_blocked_tasks().unwrap().len(),
            1
        );

        let resumed = storage
            .transition_task(&task.id, TaskState::Pending, None, None, None, false, false)
            .unwrap();
        assert_eq!(resumed.blocked_reason, None);
        storage.reset_cooldown_retry(&task.id).unwrap();
        assert_eq!(storage.get_task(&task.id).unwrap().cooldown_retry_count, 0);
    }

    #[test]
    fn blocked_reason_filtering_transitions_and_legacy_db_migration() {
        let storage = Storage::open_in_memory().unwrap();

        // Non-auto-resumable reason is persisted but excluded from auto-resumable list
        let auth_task = storage.create_task(&sample_spec(None)).unwrap();
        storage
            .transition_task(
                &auth_task.id,
                TaskState::Blocked,
                None,
                None,
                Some("auth"),
                false,
                false,
            )
            .unwrap();
        let auth_blocked = storage
            .set_task_blocked_reason(&auth_task.id, Some(BlockedReason::AuthRequired))
            .unwrap();
        assert_eq!(
            auth_blocked.blocked_reason,
            Some(BlockedReason::AuthRequired)
        );
        assert!(
            storage
                .list_auto_resumable_blocked_tasks()
                .unwrap()
                .is_empty()
        );

        // NoAvailableProvider is auto-resumable; Blocked -> Blocked preserves reason
        let no_prov = storage.create_task(&sample_spec(None)).unwrap();
        storage
            .transition_task(
                &no_prov.id,
                TaskState::Blocked,
                None,
                None,
                Some("none"),
                false,
                false,
            )
            .unwrap();
        storage
            .set_task_blocked_reason(&no_prov.id, Some(BlockedReason::NoAvailableProvider))
            .unwrap();
        let still_blocked = storage
            .transition_task(
                &no_prov.id,
                TaskState::Blocked,
                None,
                None,
                Some("still"),
                false,
                false,
            )
            .unwrap();
        assert_eq!(
            still_blocked.blocked_reason,
            Some(BlockedReason::NoAvailableProvider)
        );
        let resumable = storage.list_auto_resumable_blocked_tasks().unwrap();
        assert_eq!(resumable.len(), 1);
        assert_eq!(resumable[0].id, no_prov.id);

        // Transitioning to Failed clears blocked_reason
        let failed = storage
            .transition_task(
                &no_prov.id,
                TaskState::Failed,
                None,
                None,
                None,
                false,
                false,
            )
            .unwrap();
        assert_eq!(failed.blocked_reason, None);

        // Unknown task IDs return NotFound
        let missing = TaskId::from_string("missing-task");
        assert!(matches!(
            storage.set_task_blocked_reason(&missing, None),
            Err(SteadloopError::NotFound(_))
        ));
        assert!(matches!(
            storage.increment_cooldown_retry(&missing),
            Err(SteadloopError::NotFound(_))
        ));
        assert!(matches!(
            storage.reset_cooldown_retry(&missing),
            Err(SteadloopError::NotFound(_))
        ));

        // Legacy file DB missing blocked_reason / cooldown_retry_count migrates cleanly
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tasks (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    prompt TEXT NOT NULL,
                    role TEXT NOT NULL,
                    complexity TEXT NOT NULL,
                    effort TEXT NOT NULL,
                    repo_path TEXT NOT NULL,
                    base_branch TEXT,
                    worktree_path TEXT,
                    branch_name TEXT,
                    routing_policy TEXT NOT NULL,
                    state TEXT NOT NULL,
                    assigned_provider TEXT,
                    assigned_model TEXT,
                    attempt_count INTEGER NOT NULL DEFAULT 0,
                    handoff_count INTEGER NOT NULL DEFAULT 0,
                    lease_owner TEXT,
                    lease_pid INTEGER,
                    lease_expires_at TEXT,
                    idempotency_key TEXT UNIQUE,
                    acceptance_criteria TEXT NOT NULL,
                    last_error TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE checkpoints (
                    id TEXT PRIMARY KEY,
                    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                    attempt_number INTEGER NOT NULL,
                    previous_provider TEXT,
                    previous_model TEXT,
                    worktree_path TEXT NOT NULL,
                    branch_name TEXT NOT NULL,
                    base_commit_sha TEXT NOT NULL,
                    git_status TEXT NOT NULL,
                    changed_files TEXT NOT NULL,
                    diff_stat TEXT NOT NULL,
                    diff_excerpt TEXT NOT NULL,
                    completed_summary TEXT NOT NULL,
                    remaining_work TEXT NOT NULL,
                    failure_kind TEXT,
                    error_summary TEXT,
                    created_at TEXT NOT NULL
                );",
            )
            .unwrap();
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO tasks (id, title, prompt, role, complexity, effort, repo_path, routing_policy, state, acceptance_criteria, created_at, updated_at)
                 VALUES (?1, 't', 'p', ?2, ?3, ?4, '/tmp', ?5, ?6, '[]', ?7, ?7)",
                params![
                    "legacy-1",
                    serde_json::to_string(&AgentRole::Coder).unwrap(),
                    serde_json::to_string(&TaskComplexity::Medium).unwrap(),
                    serde_json::to_string(&EffortLevel::Medium).unwrap(),
                    serde_json::to_string(&RoutingPolicy::Balanced).unwrap(),
                    serde_json::to_string(&TaskState::Blocked).unwrap(),
                    now,
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO checkpoints VALUES ('cp-1', 'legacy-1', 1, NULL, NULL, '/tmp', 'b', 'sha', '', '[]', '', '', 'old summary', 'old remaining', NULL, NULL, ?1)",
                params![now],
            )
            .unwrap();
        }
        let migrated = Storage::open(&db_path).unwrap();
        let legacy_task = migrated.get_task(&TaskId::from_string("legacy-1")).unwrap();
        assert_eq!(legacy_task.blocked_reason, None);
        assert_eq!(legacy_task.cooldown_retry_count, 0);
        let legacy_cp = migrated.latest_checkpoint(&legacy_task.id).unwrap();
        let legacy_cp = legacy_cp.unwrap();
        assert_eq!(legacy_cp.completed_summary, "old summary");
        assert_eq!(legacy_cp.progress, Default::default());
        assert!(
            migrated
                .list_auto_resumable_blocked_tasks()
                .unwrap()
                .is_empty()
        );
    }
}
