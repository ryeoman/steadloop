pub mod sse_client;
pub mod updates;

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{
        Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{delete, get, post},
};
use futures_util::stream::{self, Stream};
use serde::{Deserialize, Serialize};
pub use sse_client::{SseFrame, SseStream};
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
pub use steadloop_core::TaskConflictInfo;
use steadloop_core::{
    AgentEvent, CheckRun, Checkpoint, CheckpointProgress, ExecutionRecord, IntegrationCheck,
    IntegrationResult, IntegrationStrategy, LiveSessionSnapshot, ProjectRecord,
    ProviderHealthRecord, ProviderId, Result, ResyncReason, ResyncRequired, SteadloopError,
    StreamEnvelope, SyncSnapshot, TaskId, TaskRecord, TaskSpec, TaskState, UpdateInfo,
    WorktreeCleanupResult,
};
use steadloop_runtime::RuntimeEngine;
use steadloop_worktree::{WorktreeDiff, WorktreeSnapshot};

#[derive(Clone)]
pub struct ApiState {
    pub engine: Arc<RuntimeEngine>,
    pub auth_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub healthy: bool,
    #[serde(default)]
    pub version: String,
    pub pid: u32,
    pub total_tasks: usize,
    pub active_tasks: usize,
    pub blocked_tasks: usize,
    pub providers: Vec<ProviderHealthRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDetailResponse {
    pub task: TaskRecord,
    pub latest_checkpoint: Option<Checkpoint>,
    pub worktree_snapshot: Option<WorktreeSnapshot>,
    #[serde(default)]
    pub live_session: Option<LiveSessionSnapshot>,
    /// What the agents reported, once the task waits for review.
    #[serde(default)]
    pub progress: Option<CheckpointProgress>,
    /// The project's check command, which Steadloop runs itself after an agent finishes.
    #[serde(default)]
    pub check_command: Option<String>,
    /// How that command ended for the work now waiting for review. `None` if it did not run.
    #[serde(default)]
    pub check: Option<CheckRun>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddProjectRequest {
    pub name: String,
    pub repo_path: PathBuf,
    pub default_branch: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TaskListQuery {
    pub state: Option<TaskState>,
    pub include_archived: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ExecutionsQuery {
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestChangesRequest {
    pub feedback: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowUpRequest {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrateTaskRequest {
    pub strategy: IntegrationStrategy,
    #[serde(default)]
    pub approve_on_success: bool,
    pub commit_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupWorktreeRequest {
    #[serde(default)]
    pub delete_branch: bool,
}

#[derive(Debug, Deserialize)]
pub struct TaskLogsQuery {
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskLogsResponse {
    pub content: String,
    pub offset: usize,
    pub running: bool,
}

#[derive(Debug, Deserialize)]
pub struct TaskEventsQuery {
    pub after_seq: Option<u64>,
    pub limit: Option<usize>,
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEventsResponse {
    pub events: Vec<AgentEvent>,
    pub last_seq: u64,
    pub running: bool,
    pub live_session: Option<LiveSessionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckQuery {
    pub force: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetRunCommandRequest {
    pub run_command: Option<String>,
}

/// Leave a field out to keep it. A blank command or an empty list removes it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SetProjectChecksRequest {
    #[serde(default)]
    pub setup_command: Option<String>,
    #[serde(default)]
    pub check_command: Option<String>,
    #[serde(default)]
    pub copy_files: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HandoffTaskRequest {
    #[serde(alias = "target_provider")]
    pub target: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct EventsStreamQuery {
    pub after_id: Option<String>,
}

pub fn build_router(state: ApiState) -> Router {
    let protected = Router::new()
        .route("/status", get(handle_status))
        .route("/sync/snapshot", get(handle_sync_snapshot))
        .route("/providers", get(handle_providers))
        .route("/providers/{id}/enable", post(handle_provider_enable))
        .route("/providers/{id}/disable", post(handle_provider_disable))
        .route(
            "/providers/{id}/reset-health",
            post(handle_provider_reset_health),
        )
        .route("/tasks", get(handle_list_tasks).post(handle_submit_task))
        .route("/tasks/conflicts", get(handle_task_conflicts))
        .route("/tasks/{id}", get(handle_get_task))
        .route("/tasks/{id}/checkpoints", get(handle_task_checkpoints))
        .route("/tasks/{id}/diff", get(handle_task_diff))
        .route("/tasks/{id}/logs", get(handle_task_logs))
        .route("/tasks/{id}/events", get(handle_task_events))
        .route("/tasks/{id}/resume", post(handle_resume_task))
        .route("/tasks/{id}/cancel", post(handle_cancel_task))
        .route("/tasks/{id}/pause", post(handle_pause_task))
        .route("/tasks/{id}/handoff", post(handle_handoff_task))
        .route("/tasks/{id}/approve", post(handle_approve_task))
        .route(
            "/tasks/{id}/integration-check",
            get(handle_integration_check),
        )
        .route("/tasks/{id}/integrate", post(handle_integrate_task))
        .route(
            "/tasks/{id}/worktree/cleanup",
            post(handle_cleanup_worktree),
        )
        .route("/tasks/{id}/request-changes", post(handle_request_changes))
        .route("/tasks/{id}/follow-up", post(handle_follow_up_task))
        .route("/tasks/{id}/archive", post(handle_archive_task))
        .route("/tasks/{id}/unarchive", post(handle_unarchive_task))
        .route("/tasks/{id}/wait", post(handle_wait_task))
        .route("/sessions/active", get(handle_active_sessions))
        .route("/events/stream", get(handle_events_stream))
        .route("/updates/check", get(handle_check_updates))
        .route("/executions", get(handle_executions))
        .route(
            "/projects",
            get(handle_list_projects).post(handle_add_project),
        )
        .route("/projects/{id}", delete(handle_remove_project))
        .route(
            "/projects/{id}/run-command",
            post(handle_set_project_run_command),
        )
        .route("/projects/{id}/checks", post(handle_set_project_checks))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state.clone());

    Router::new()
        .route(
            "/health",
            get(|| async { Json(serde_json::json!({"ok": true})) }),
        )
        .merge(protected)
}

async fn auth_middleware(
    State(state): State<ApiState>,
    req: Request,
    next: Next,
) -> std::result::Result<Response, StatusCode> {
    let expected = format!("Bearer {}", state.auth_token);
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == expected);
    if ok {
        Ok(next.run(req).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn map_err(e: SteadloopError) -> (StatusCode, String) {
    let code = match e {
        SteadloopError::NotFound(_) => StatusCode::NOT_FOUND,
        SteadloopError::Conflict(_) => StatusCode::CONFLICT,
        SteadloopError::InvalidStateTransition { .. } => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (code, e.to_string())
}

async fn handle_status(
    State(state): State<ApiState>,
) -> std::result::Result<Json<DaemonStatus>, (StatusCode, String)> {
    let providers = state
        .engine
        .storage
        .list_provider_health()
        .map_err(map_err)?;
    let tasks = state.engine.storage.list_tasks(None).map_err(map_err)?;
    let active_tasks = tasks
        .iter()
        .filter(|t| {
            matches!(
                t.state,
                TaskState::Running | TaskState::Assigned | TaskState::Handoff
            )
        })
        .count();
    let blocked_tasks = tasks
        .iter()
        .filter(|t| t.state == TaskState::Blocked)
        .count();
    Ok(Json(DaemonStatus {
        healthy: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
        pid: std::process::id(),
        total_tasks: tasks.len(),
        active_tasks,
        blocked_tasks,
        providers,
    }))
}

async fn handle_sync_snapshot(
    State(state): State<ApiState>,
) -> std::result::Result<Json<SyncSnapshot>, (StatusCode, String)> {
    let snap = state.engine.sync_snapshot().await.map_err(map_err)?;
    Ok(Json(snap))
}

async fn handle_providers(
    State(state): State<ApiState>,
) -> std::result::Result<Json<Vec<ProviderHealthRecord>>, (StatusCode, String)> {
    let providers = state
        .engine
        .refresh_provider_health()
        .await
        .map_err(map_err)?;
    Ok(Json(providers))
}

async fn handle_provider_enable(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<serde_json::Value>, (StatusCode, String)> {
    let pid = ProviderId::parse(&id);
    state
        .engine
        .set_provider_disabled(&pid, false)
        .map_err(map_err)?;
    let _ = state.engine.refresh_provider_health().await;
    Ok(Json(serde_json::json!({"ok": true, "provider": pid})))
}

async fn handle_provider_disable(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<serde_json::Value>, (StatusCode, String)> {
    let pid = ProviderId::parse(&id);
    state
        .engine
        .set_provider_disabled(&pid, true)
        .map_err(map_err)?;
    Ok(Json(serde_json::json!({"ok": true, "provider": pid})))
}

async fn handle_provider_reset_health(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<ProviderHealthRecord>, (StatusCode, String)> {
    let pid = ProviderId::parse(&id);
    let rec = state
        .engine
        .reset_provider_health(&pid)
        .await
        .map_err(map_err)?;
    Ok(Json(rec))
}

async fn handle_submit_task(
    State(state): State<ApiState>,
    Json(spec): Json<TaskSpec>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let task = state.engine.submit_task(&spec).map_err(map_err)?;
    let engine = state.engine.clone();
    let tid = task.id.clone();
    tokio::spawn(async move {
        if let Err(e) = engine.run_task_to_settlement(&tid).await {
            tracing::error!(task_id = %tid, error = %e, "background task execution failed");
        }
    });
    Ok(Json(task))
}

async fn handle_list_tasks(
    State(state): State<ApiState>,
    Query(q): Query<TaskListQuery>,
) -> std::result::Result<Json<Vec<TaskRecord>>, (StatusCode, String)> {
    let mut tasks = state.engine.storage.list_tasks(q.state).map_err(map_err)?;
    if q.include_archived == Some(false) {
        tasks.retain(|t| t.archived_at.is_none());
    }
    Ok(Json(tasks))
}

async fn handle_get_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskDetailResponse>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.storage.get_task(&tid).map_err(map_err)?;
    let latest_checkpoint = state
        .engine
        .storage
        .latest_checkpoint(&tid)
        .map_err(map_err)?;
    let worktree_snapshot = task
        .worktree_path
        .as_ref()
        .and_then(|p| state.engine.worktrees.inspect_worktree(p).ok());
    let live_session = state.engine.get_live_session(&tid).await;
    let progress = if task.state == TaskState::ReviewRequired {
        Some(state.engine.collect_progress(&task).map_err(map_err)?)
    } else {
        None
    };
    let check = progress
        .as_ref()
        .and_then(|p| p.last_check.clone())
        .filter(|run| run.attempt_number == task.attempt_count);
    let check_command = state
        .engine
        .storage
        .project_for_repo(&task.repo_path)
        .map_err(map_err)?
        .and_then(|p| p.check_command);
    Ok(Json(TaskDetailResponse {
        progress,
        check_command,
        check,
        task,
        latest_checkpoint,
        worktree_snapshot,
        live_session,
    }))
}

async fn handle_resume_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.resume_task(&tid).map_err(map_err)?;
    let engine = state.engine.clone();
    let tid_clone = tid.clone();
    tokio::spawn(async move {
        let _ = engine.run_task_to_settlement(&tid_clone).await;
    });
    Ok(Json(task))
}

async fn handle_cancel_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.cancel_task(&tid).map_err(map_err)?;
    Ok(Json(task))
}

async fn handle_pause_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.pause_task(&tid).map_err(map_err)?;
    Ok(Json(task))
}

async fn handle_handoff_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    body: Option<Json<HandoffTaskRequest>>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let task = state
        .engine
        .handoff_task(&tid, req.target.as_deref(), req.reason.as_deref())
        .map_err(map_err)?;
    if matches!(task.state, TaskState::Pending | TaskState::Handoff)
        && !state.engine.is_task_active(&tid)
    {
        let engine = state.engine.clone();
        let tid_clone = tid.clone();
        tokio::spawn(async move {
            let _ = engine.run_task_to_settlement(&tid_clone).await;
        });
    }
    Ok(Json(task))
}

async fn handle_task_checkpoints(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Vec<Checkpoint>>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let cps = state
        .engine
        .storage
        .list_checkpoints(&tid)
        .map_err(map_err)?;
    Ok(Json(cps))
}

async fn handle_task_diff(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<WorktreeDiff>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.storage.get_task(&tid).map_err(map_err)?;
    let Some(wt_path) = task.worktree_path.as_ref() else {
        return Ok(Json(WorktreeDiff {
            worktree_path: task.repo_path,
            branch_name: task.branch_name.unwrap_or_default(),
            status_porcelain: String::new(),
            changed_files: Vec::new(),
            diff_stat: String::new(),
            full_diff: String::new(),
        }));
    };
    let diff = state.engine.worktrees.full_diff(wt_path).map_err(map_err)?;
    Ok(Json(diff))
}

async fn handle_task_logs(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<TaskLogsQuery>,
) -> std::result::Result<Json<TaskLogsResponse>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.storage.get_task(&tid).map_err(map_err)?;
    let (content, offset) = state
        .engine
        .read_task_logs(&tid, q.offset.unwrap_or(0))
        .map_err(map_err)?;
    let running = matches!(
        task.state,
        TaskState::Pending
            | TaskState::Planning
            | TaskState::Assigned
            | TaskState::Running
            | TaskState::Checkpointing
            | TaskState::Handoff
    );
    Ok(Json(TaskLogsResponse {
        content,
        offset,
        running,
    }))
}

fn is_task_running(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Pending
            | TaskState::Planning
            | TaskState::Assigned
            | TaskState::Running
            | TaskState::Checkpointing
            | TaskState::Handoff
    )
}

async fn handle_task_events(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<TaskEventsQuery>,
) -> std::result::Result<Json<TaskEventsResponse>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let after_seq = q.after_seq.unwrap_or(0);
    let limit = q.limit.unwrap_or(200).clamp(1, 1000);
    let wait_ms = q.wait_ms.unwrap_or(0).min(5000);

    // Subscribe before querying so no events are missed between query and wait.
    let mut rx = state.engine.subscribe_events();
    let task = state.engine.storage.get_task(&tid).map_err(map_err)?;
    let mut events = state
        .engine
        .storage
        .list_execution_events(&tid, after_seq, limit)
        .map_err(map_err)?;

    if events.is_empty() && wait_ms > 0 && is_task_running(task.state) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            match tokio::time::timeout(deadline - now, rx.recv()).await {
                Ok(Ok(ev)) if ev.task_id == tid && ev.seq > after_seq => {
                    break;
                }
                Ok(Ok(_)) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => break,
                Ok(Err(_)) | Err(_) => break,
            }
        }
        events = state
            .engine
            .storage
            .list_execution_events(&tid, after_seq, limit)
            .map_err(map_err)?;
    }

    let latest_task = state.engine.storage.get_task(&tid).map_err(map_err)?;
    let last_seq = events.last().map(|e| e.seq).unwrap_or_else(|| {
        state
            .engine
            .storage
            .latest_event_seq(&tid)
            .unwrap_or(after_seq)
    });
    let live_session = state.engine.get_live_session(&tid).await;

    Ok(Json(TaskEventsResponse {
        events,
        last_seq,
        running: is_task_running(latest_task.state),
        live_session,
    }))
}

async fn handle_active_sessions(
    State(state): State<ApiState>,
) -> std::result::Result<Json<HashMap<String, LiveSessionSnapshot>>, (StatusCode, String)> {
    Ok(Json(state.engine.list_active_sessions().await))
}

async fn handle_check_updates(
    State(state): State<ApiState>,
    Query(q): Query<UpdateCheckQuery>,
) -> Json<UpdateInfo> {
    let info = updates::check_for_updates(&state.engine.config, q.force.unwrap_or(false)).await;
    Json(info)
}

async fn handle_approve_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.approve_task(&tid).map_err(map_err)?;
    let engine = state.engine.clone();
    let tid_clone = tid.clone();
    tokio::spawn(async move {
        if let Err(e) = engine.dispatch_ready_dependents(&tid_clone).await {
            tracing::error!(task_id = %tid_clone, error = %e, "failed to dispatch dependent tasks");
        }
    });
    Ok(Json(task))
}

async fn handle_integration_check(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<IntegrationCheck>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let check = state.engine.integration_check(&tid).map_err(map_err)?;
    Ok(Json(check))
}

async fn handle_integrate_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(req): Json<IntegrateTaskRequest>,
) -> std::result::Result<Json<IntegrationResult>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let res = state
        .engine
        .integrate_task(
            &tid,
            req.strategy,
            req.approve_on_success,
            req.commit_message.as_deref(),
        )
        .map_err(map_err)?;
    if res.approved {
        let engine = state.engine.clone();
        let tid_clone = tid.clone();
        tokio::spawn(async move {
            if let Err(e) = engine.dispatch_ready_dependents(&tid_clone).await {
                tracing::error!(task_id = %tid_clone, error = %e, "failed to dispatch dependent tasks");
            }
        });
    }
    Ok(Json(res))
}

async fn handle_cleanup_worktree(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    body: Option<Json<CleanupWorktreeRequest>>,
) -> std::result::Result<Json<WorktreeCleanupResult>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let delete_branch = body.map(|Json(req)| req.delete_branch).unwrap_or(false);
    let res = state
        .engine
        .cleanup_task_worktree(&tid, delete_branch)
        .map_err(map_err)?;
    Ok(Json(res))
}

async fn handle_request_changes(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(req): Json<RequestChangesRequest>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state
        .engine
        .request_changes(&tid, &req.feedback)
        .map_err(map_err)?;
    let engine = state.engine.clone();
    let tid_clone = tid.clone();
    tokio::spawn(async move {
        if let Err(e) = engine.run_task_to_settlement(&tid_clone).await {
            tracing::error!(task_id = %tid_clone, error = %e, "re-queued task execution failed");
        }
    });
    Ok(Json(task))
}

async fn handle_follow_up_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(req): Json<FollowUpRequest>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state
        .engine
        .follow_up_task(&tid, &req.message)
        .map_err(map_err)?;
    let engine = state.engine.clone();
    let tid_clone = tid.clone();
    tokio::spawn(async move {
        if let Err(e) = engine.run_task_to_settlement(&tid_clone).await {
            tracing::error!(task_id = %tid_clone, error = %e, "follow-up task execution failed");
        }
    });
    Ok(Json(task))
}

async fn handle_wait_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    loop {
        let task = state.engine.storage.get_task(&tid).map_err(map_err)?;
        if task.state.is_terminal()
            || matches!(task.state, TaskState::ReviewRequired | TaskState::Blocked)
        {
            return Ok(Json(task));
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

async fn handle_executions(
    State(state): State<ApiState>,
    Query(q): Query<ExecutionsQuery>,
) -> std::result::Result<Json<Vec<ExecutionRecord>>, (StatusCode, String)> {
    let tid = q.task_id.map(TaskId::from_string);
    let execs = state
        .engine
        .storage
        .list_executions(tid.as_ref())
        .map_err(map_err)?;
    Ok(Json(execs))
}

async fn handle_list_projects(
    State(state): State<ApiState>,
) -> std::result::Result<Json<Vec<ProjectRecord>>, (StatusCode, String)> {
    let projects = state.engine.storage.list_projects().map_err(map_err)?;
    Ok(Json(projects))
}

async fn handle_add_project(
    State(state): State<ApiState>,
    Json(req): Json<AddProjectRequest>,
) -> std::result::Result<Json<ProjectRecord>, (StatusCode, String)> {
    let proj = state
        .engine
        .add_project(&req.name, &req.repo_path, req.default_branch.as_deref())
        .map_err(map_err)?;
    Ok(Json(proj))
}

async fn handle_remove_project(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<serde_json::Value>, (StatusCode, String)> {
    let removed = state.engine.remove_project(&id).map_err(map_err)?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}

async fn handle_set_project_run_command(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(req): Json<SetRunCommandRequest>,
) -> std::result::Result<Json<ProjectRecord>, (StatusCode, String)> {
    let proj = state
        .engine
        .set_project_run_command(&id, req.run_command.as_deref())
        .map_err(map_err)?;
    Ok(Json(proj))
}

async fn handle_set_project_checks(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(req): Json<SetProjectChecksRequest>,
) -> std::result::Result<Json<ProjectRecord>, (StatusCode, String)> {
    // First, because this one can be refused.
    if let Some(files) = &req.copy_files {
        state
            .engine
            .set_project_copy_files(&id, files)
            .map_err(map_err)?;
    }
    let proj = state
        .engine
        .set_project_checks(
            &id,
            req.setup_command.as_deref(),
            req.check_command.as_deref(),
        )
        .map_err(map_err)?;
    Ok(Json(proj))
}

fn envelope_to_sse_event(env: &StreamEnvelope) -> Option<Event> {
    let event_name = env.payload.event_name();
    let wrapped = serde_json::to_value(&env.payload).ok()?;
    let data = serde_json::to_string(&wrapped["data"]).ok()?;
    Some(
        Event::default()
            .id(format!("{}:{}", env.epoch, env.seq))
            .event(event_name)
            .data(data),
    )
}

async fn handle_events_stream(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(q): Query<EventsStreamQuery>,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            q.after_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let init = state.engine.subscribe_stream_from(last_event_id.as_deref());
    let epoch = init.hello.epoch.clone();
    let last_emitted_seq = init
        .replay
        .last()
        .map(|e| e.seq)
        .unwrap_or(init.hello.current_seq);

    let mut initial_events: VecDeque<Event> = VecDeque::new();
    if let Ok(hello_json) = serde_json::to_string(&init.hello) {
        initial_events.push_back(
            Event::default()
                .id(format!("{}:{}", epoch, init.hello.current_seq))
                .event("hello")
                .data(hello_json),
        );
    }
    if let Some(reason) = init.resync_reason {
        let resync = ResyncRequired {
            epoch: epoch.clone(),
            current_seq: init.hello.current_seq,
            reason,
        };
        if let Ok(resync_json) = serde_json::to_string(&resync) {
            initial_events.push_back(
                Event::default()
                    .id(format!("{}:{}", epoch, init.hello.current_seq))
                    .event("resync_required")
                    .data(resync_json),
            );
        }
    }
    for env in &init.replay {
        if let Some(ev) = envelope_to_sse_event(env) {
            initial_events.push_back(ev);
        }
    }

    let keepalive_secs = state.engine.config.sse_keepalive_secs.max(1);
    let engine = state.engine.clone();
    let s = stream::unfold(
        (initial_events, init.rx, last_emitted_seq, epoch, engine),
        |(mut initial, mut rx, mut last_seq, epoch, engine)| async move {
            if let Some(ev) = initial.pop_front() {
                return Some((Ok(ev), (initial, rx, last_seq, epoch, engine)));
            }
            loop {
                match rx.recv().await {
                    Ok(env) => {
                        if env.seq <= last_seq {
                            continue;
                        }
                        last_seq = env.seq;
                        if let Some(sse_ev) = envelope_to_sse_event(&env) {
                            return Some((Ok(sse_ev), (initial, rx, last_seq, epoch, engine)));
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let current_seq = engine.event_hub.current_seq();
                        last_seq = last_seq.max(current_seq);
                        let resync = ResyncRequired {
                            epoch: epoch.clone(),
                            current_seq,
                            reason: ResyncReason::Lagged,
                        };
                        if let Ok(data) = serde_json::to_string(&resync) {
                            let sse_ev = Event::default()
                                .id(format!("{}:{}", epoch, current_seq))
                                .event("resync_required")
                                .data(data);
                            return Some((Ok(sse_ev), (initial, rx, last_seq, epoch, engine)));
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    Sse::new(s).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(keepalive_secs))
            .text("keepalive"),
    )
}

async fn handle_archive_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.archive_task(&tid).map_err(map_err)?;
    Ok(Json(task))
}

async fn handle_unarchive_task(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<TaskRecord>, (StatusCode, String)> {
    let tid = TaskId::from_string(id);
    let task = state.engine.unarchive_task(&tid).map_err(map_err)?;
    Ok(Json(task))
}

async fn handle_task_conflicts(
    State(state): State<ApiState>,
) -> std::result::Result<Json<HashMap<String, TaskConflictInfo>>, (StatusCode, String)> {
    let out = state.engine.compute_task_conflicts().map_err(map_err)?;
    Ok(Json(out))
}

#[derive(Clone)]
pub struct ApiClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
    inside_agent: bool,
}

impl ApiClient {
    pub fn new(bind: &str, token: impl Into<String>) -> Self {
        let base_url = if bind.starts_with("http") {
            bind.to_string()
        } else {
            format!("http://{bind}")
        };
        Self {
            base_url,
            token: token.into(),
            http: reqwest::Client::new(),
            inside_agent: false,
        }
    }

    /// Marks a client that an agent working on a Steadloop task is using. It can read and stop
    /// tasks, but not start them, so agents can't set off an endless chain of tasks.
    pub fn inside_agent(mut self, inside_agent: bool) -> Self {
        self.inside_agent = inside_agent;
        self
    }

    fn check_may_start_tasks(&self) -> Result<()> {
        if self.inside_agent {
            return Err(SteadloopError::Conflict(
                "an agent that is working on a Steadloop task can't start or resume tasks"
                    .to_string(),
            ));
        }
        Ok(())
    }

    pub fn reload_token(&mut self, token: String) {
        self.token = token;
    }

    pub async fn health(&self) -> bool {
        self.http
            .get(format!("{}/health", self.base_url))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }

    pub async fn status(&self) -> Result<DaemonStatus> {
        self.get_json("/status").await
    }

    pub async fn sync_snapshot(&self) -> Result<SyncSnapshot> {
        self.get_json("/sync/snapshot").await
    }

    pub async fn subscribe_stream(&self, last_event_id: Option<&str>) -> Result<SseStream> {
        let mut req = self
            .http
            .get(format!("{}/events/stream", self.base_url))
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "text/event-stream");
        if let Some(id) = last_event_id.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Last-Event-ID", id);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp
                .text()
                .await
                .unwrap_or_else(|e| format!("<failed to read body: {e}>"));
            return Err(SteadloopError::Provider(format!("HTTP {status}: {text}")));
        }
        Ok(SseStream::from_response(resp))
    }

    pub async fn providers(&self) -> Result<Vec<ProviderHealthRecord>> {
        self.get_json("/providers").await
    }

    pub async fn reset_provider_health(&self, id: &str) -> Result<ProviderHealthRecord> {
        self.post_empty(&format!("/providers/{id}/reset-health"))
            .await
    }

    pub async fn enable_provider(&self, id: &str) -> Result<serde_json::Value> {
        self.post_empty(&format!("/providers/{id}/enable")).await
    }

    pub async fn disable_provider(&self, id: &str) -> Result<serde_json::Value> {
        self.post_empty(&format!("/providers/{id}/disable")).await
    }

    pub async fn submit_task(&self, spec: &TaskSpec) -> Result<TaskRecord> {
        self.check_may_start_tasks()?;
        self.post_json("/tasks", spec).await
    }

    pub async fn list_tasks(&self) -> Result<Vec<TaskRecord>> {
        self.get_json("/tasks").await
    }

    pub async fn get_task(&self, id: &str) -> Result<TaskDetailResponse> {
        self.get_json(&format!("/tasks/{id}")).await
    }

    pub async fn resume_task(&self, id: &str) -> Result<TaskRecord> {
        self.check_may_start_tasks()?;
        self.post_empty(&format!("/tasks/{id}/resume")).await
    }

    pub async fn cancel_task(&self, id: &str) -> Result<TaskRecord> {
        self.post_empty(&format!("/tasks/{id}/cancel")).await
    }

    pub async fn pause_task(&self, id: &str) -> Result<TaskRecord> {
        self.post_empty(&format!("/tasks/{id}/pause")).await
    }

    pub async fn handoff_task(
        &self,
        id: &str,
        target: Option<&str>,
        reason: Option<&str>,
    ) -> Result<TaskRecord> {
        self.check_may_start_tasks()?;
        self.post_json(
            &format!("/tasks/{id}/handoff"),
            &HandoffTaskRequest {
                target: target.map(str::to_string),
                reason: reason.map(str::to_string),
            },
        )
        .await
    }

    pub async fn task_checkpoints(&self, id: &str) -> Result<Vec<Checkpoint>> {
        self.get_json(&format!("/tasks/{id}/checkpoints")).await
    }

    pub async fn task_diff(&self, id: &str) -> Result<WorktreeDiff> {
        self.get_json(&format!("/tasks/{id}/diff")).await
    }

    pub async fn task_logs(&self, id: &str, offset: usize) -> Result<TaskLogsResponse> {
        self.get_json(&format!("/tasks/{id}/logs?offset={offset}"))
            .await
    }

    pub async fn task_events(
        &self,
        id: &str,
        after_seq: u64,
        limit: usize,
        wait_ms: u64,
    ) -> Result<TaskEventsResponse> {
        self.get_json(&format!(
            "/tasks/{id}/events?after_seq={after_seq}&limit={limit}&wait_ms={wait_ms}"
        ))
        .await
    }

    pub async fn active_sessions(&self) -> Result<HashMap<String, LiveSessionSnapshot>> {
        self.get_json("/sessions/active").await
    }

    pub async fn check_update(&self, force: bool) -> Result<UpdateInfo> {
        let mut info: UpdateInfo = self
            .get_json(&format!("/updates/check?force={force}"))
            .await?;
        updates::rebase_on_running_program(&mut info);
        Ok(info)
    }

    pub async fn approve_task(&self, id: &str) -> Result<TaskRecord> {
        self.post_empty(&format!("/tasks/{id}/approve")).await
    }

    pub async fn integration_check(&self, id: &str) -> Result<IntegrationCheck> {
        self.get_json(&format!("/tasks/{id}/integration-check"))
            .await
    }

    pub async fn integrate_task(
        &self,
        id: &str,
        strategy: IntegrationStrategy,
        approve_on_success: bool,
        commit_message: Option<&str>,
    ) -> Result<IntegrationResult> {
        self.post_json(
            &format!("/tasks/{id}/integrate"),
            &IntegrateTaskRequest {
                strategy,
                approve_on_success,
                commit_message: commit_message.map(str::to_string),
            },
        )
        .await
    }

    pub async fn cleanup_task_worktree(
        &self,
        id: &str,
        delete_branch: bool,
    ) -> Result<WorktreeCleanupResult> {
        self.post_json(
            &format!("/tasks/{id}/worktree/cleanup"),
            &CleanupWorktreeRequest { delete_branch },
        )
        .await
    }

    pub async fn archive_task(&self, id: &str) -> Result<TaskRecord> {
        self.post_empty(&format!("/tasks/{id}/archive")).await
    }

    pub async fn unarchive_task(&self, id: &str) -> Result<TaskRecord> {
        self.post_empty(&format!("/tasks/{id}/unarchive")).await
    }

    pub async fn task_conflicts(&self) -> Result<HashMap<String, TaskConflictInfo>> {
        self.get_json("/tasks/conflicts").await
    }

    pub async fn request_changes(&self, id: &str, feedback: &str) -> Result<TaskRecord> {
        self.post_json(
            &format!("/tasks/{id}/request-changes"),
            &RequestChangesRequest {
                feedback: feedback.to_string(),
            },
        )
        .await
    }

    pub async fn follow_up_task(&self, id: &str, message: &str) -> Result<TaskRecord> {
        self.post_json(
            &format!("/tasks/{id}/follow-up"),
            &FollowUpRequest {
                message: message.to_string(),
            },
        )
        .await
    }

    pub async fn wait_task(&self, id: &str) -> Result<TaskRecord> {
        self.post_empty(&format!("/tasks/{id}/wait")).await
    }

    pub async fn list_executions(&self, task_id: Option<&str>) -> Result<Vec<ExecutionRecord>> {
        let path = match task_id {
            Some(tid) => format!("/executions?task_id={tid}"),
            None => "/executions".to_string(),
        };
        self.get_json(&path).await
    }

    pub async fn list_projects(&self) -> Result<Vec<ProjectRecord>> {
        self.get_json("/projects").await
    }

    pub async fn add_project(&self, req: &AddProjectRequest) -> Result<ProjectRecord> {
        self.post_json("/projects", req).await
    }

    pub async fn set_project_run_command(
        &self,
        id: &str,
        run_command: Option<&str>,
    ) -> Result<ProjectRecord> {
        self.post_json(
            &format!("/projects/{id}/run-command"),
            &SetRunCommandRequest {
                run_command: run_command.map(str::to_string),
            },
        )
        .await
    }

    pub async fn set_project_checks(
        &self,
        id: &str,
        req: &SetProjectChecksRequest,
    ) -> Result<ProjectRecord> {
        self.post_json(&format!("/projects/{id}/checks"), req).await
    }

    pub async fn remove_project(&self, id: &str) -> Result<serde_json::Value> {
        let resp = self
            .http
            .delete(format!("{}/projects/{id}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        Self::decode(resp).await
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        Self::decode(resp).await
    }

    async fn post_json<B: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        Self::decode(resp).await
    }

    async fn post_empty<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        Self::decode(resp).await
    }

    async fn decode<T: for<'de> Deserialize<'de>>(resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        if !status.is_success() {
            return Err(SteadloopError::Provider(format!("HTTP {status}: {text}")));
        }
        serde_json::from_str(&text).map_err(|e| SteadloopError::Provider(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use steadloop_core::{
        AgentRole, EffortLevel, RoutingPolicy, SteadloopConfig, TaskComplexity, TaskSpec,
    };
    use steadloop_storage::Storage;

    async fn spawn_test_server() -> (String, Arc<RuntimeEngine>) {
        let dir = tempfile::TempDir::new().unwrap();
        let config = SteadloopConfig::for_home(dir.path());
        std::mem::forget(dir);
        let storage = Storage::open_in_memory().unwrap();
        let engine = Arc::new(RuntimeEngine::new(config, storage, Vec::new()));
        let app = build_router(ApiState {
            engine: engine.clone(),
            auth_token: "test-token".into(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (addr.to_string(), engine)
    }

    #[tokio::test]
    async fn api_exposes_checkpoints_diff_logs_and_review_actions() {
        let (addr, engine) = spawn_test_server().await;
        let client = ApiClient::new(&addr, "test-token");
        assert!(client.health().await);

        let task = engine
            .submit_task(&TaskSpec {
                title: "API test".into(),
                prompt: "Original".into(),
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

        let cps = client.task_checkpoints(task.id.as_str()).await.unwrap();
        assert!(cps.is_empty());

        let diff = client.task_diff(task.id.as_str()).await.unwrap();
        assert!(diff.full_diff.is_empty());

        let logs = client.task_logs(task.id.as_str(), 0).await.unwrap();
        assert!(logs.running);

        let events_resp = client
            .task_events(task.id.as_str(), 0, 50, 0)
            .await
            .unwrap();
        assert!(events_resp.events.is_empty());
        assert!(events_resp.running);
        assert_eq!(events_resp.last_seq, 0);

        let active_sessions = client.active_sessions().await.unwrap();
        assert!(active_sessions.is_empty());

        let detail = client.get_task(task.id.as_str()).await.unwrap();
        assert!(detail.live_session.is_none());

        // Transition to ReviewRequired and approve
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

        let approved = client.approve_task(task.id.as_str()).await.unwrap();
        assert_eq!(approved.state, TaskState::Completed);

        let archived = client.archive_task(task.id.as_str()).await.unwrap();
        assert!(archived.archived_at.is_some());

        let unarchived = client.unarchive_task(task.id.as_str()).await.unwrap();
        assert!(unarchived.archived_at.is_none());

        let conflicts = client.task_conflicts().await.unwrap();
        assert!(conflicts.is_empty());

        let proj = client
            .add_project(&AddProjectRequest {
                name: "test-proj".into(),
                repo_path: PathBuf::from("/tmp/repo"),
                default_branch: Some("main".into()),
            })
            .await
            .unwrap();
        let updated_proj = client
            .set_project_run_command(proj.id.as_str(), Some("cargo run"))
            .await
            .unwrap();
        assert_eq!(updated_proj.run_command.as_deref(), Some("cargo run"));

        let sse_resp = reqwest::Client::new()
            .get(format!("http://{addr}/events/stream"))
            .bearer_auth("test-token")
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), StatusCode::OK);
    }

    fn sample_spec() -> TaskSpec {
        TaskSpec {
            title: "SSE test".into(),
            prompt: "Run SSE test".into(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Low,
            effort: EffortLevel::Low,
            repo_path: PathBuf::from("/tmp/repo"),
            base_branch: None,
            routing_policy: RoutingPolicy::Balanced,
            idempotency_key: None,
            acceptance_criteria: vec![],
            depends_on: vec![],
        }
    }

    #[tokio::test]
    async fn an_agent_can_read_tasks_but_not_start_them() {
        let (addr, engine) = spawn_test_server().await;
        let task = engine.submit_task(&sample_spec()).unwrap();
        let client = ApiClient::new(&addr, "test-token").inside_agent(true);

        for refused in [
            client.submit_task(&sample_spec()).await,
            client.resume_task(task.id.as_str()).await,
            client.handoff_task(task.id.as_str(), None, None).await,
        ] {
            assert!(matches!(refused, Err(SteadloopError::Conflict(_))));
        }
        assert_eq!(client.list_tasks().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn sse_stream_sends_hello_and_replays_missed_events_by_last_event_id() {
        let (addr, engine) = spawn_test_server().await;
        let client = ApiClient::new(&addr, "test-token");
        let snap = client.sync_snapshot().await.unwrap();
        assert_eq!(snap.stream_seq, 0);

        let t = engine.submit_task(&sample_spec()).unwrap();
        let mut stream = client
            .subscribe_stream(Some(&format!("{}:0", snap.epoch)))
            .await
            .unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(first, SseFrame::Hello(h) if !h.requires_resync && h.epoch == snap.epoch));
        let second = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            second,
            SseFrame::Envelope(env) if matches!(env.payload, steadloop_core::StreamPayload::TaskUpdated(ref tr) if tr.id == t.id)
        ));
    }

    #[tokio::test]
    async fn sse_stream_emits_agent_event_with_backward_compatible_data_and_id() {
        let (addr, engine) = spawn_test_server().await;
        let client = ApiClient::new(&addr, "test-token");
        let snap = client.sync_snapshot().await.unwrap();

        let agent_ev = AgentEvent {
            task_id: TaskId::from_string("t-compat"),
            execution_id: steadloop_core::ExecutionId::from_string("e-compat"),
            attempt_number: 1,
            seq: 1,
            timestamp: chrono::Utc::now(),
            provider: ProviderId::parse("claude"),
            kind: steadloop_core::AgentEventKind::AssistantDelta {
                text: "hello world".into(),
                is_thinking: false,
            },
        };
        engine
            .event_hub
            .publish(steadloop_core::StreamPayload::AgentEvent(agent_ev.clone()));

        let resp = reqwest::Client::new()
            .get(format!(
                "http://{addr}/events/stream?after_id={}:0",
                snap.epoch
            ))
            .bearer_auth("test-token")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let mut stream = SseStream::from_response(resp);
        let _hello = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match frame {
            SseFrame::Envelope(env) => {
                assert_eq!(env.epoch, snap.epoch);
                assert_eq!(env.seq, 1);
                assert!(matches!(
                    env.payload,
                    steadloop_core::StreamPayload::AgentEvent(ref ev)
                        if ev.task_id == agent_ev.task_id
                            && matches!(
                                ev.kind,
                                steadloop_core::AgentEventKind::AssistantDelta { ref text, .. }
                                    if text == "hello world"
                            )
                ));
            }
            other => panic!("expected Envelope(AgentEvent), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sse_stream_reports_epoch_mismatch_resync_required() {
        let (addr, _engine) = spawn_test_server().await;
        let client = ApiClient::new(&addr, "test-token");
        let mut stream = client
            .subscribe_stream(Some("stale-epoch:42"))
            .await
            .unwrap();

        let first = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(first, SseFrame::Hello(ref h) if h.requires_resync));

        let second = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            second,
            SseFrame::Envelope(env)
                if matches!(
                    env.payload,
                    steadloop_core::StreamPayload::ResyncRequired(ref rr)
                        if rr.reason == ResyncReason::EpochChanged
                )
        ));
    }

    #[tokio::test]
    async fn sse_stream_emits_resync_required_on_lagged() {
        let (addr, engine) = spawn_test_server().await;
        let client = ApiClient::new(&addr, "test-token");
        let mut stream = client.subscribe_stream(None).await.unwrap();

        let first = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(first, SseFrame::Hello(_)));

        // Flood EventHub beyond broadcast capacity (1024) without draining the SSE stream
        // so the server's broadcast::Receiver hits RecvError::Lagged.
        for i in 0..1200 {
            engine
                .event_hub
                .publish(steadloop_core::StreamPayload::ProjectRemoved {
                    id: format!("p-{i}"),
                    repo_path: PathBuf::from("/tmp/lag"),
                });
        }

        let mut saw_lagged = false;
        for _ in 0..10 {
            let next = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let SseFrame::Envelope(env) = next
                && let steadloop_core::StreamPayload::ResyncRequired(rr) = env.payload
            {
                assert_eq!(rr.reason, ResyncReason::Lagged);
                saw_lagged = true;
                break;
            }
        }
        assert!(saw_lagged, "expected ResyncRequired(Lagged) frame");
    }

    #[tokio::test]
    async fn api_exposes_reset_health_pause_handoff_and_reload_token() {
        let (addr, _engine) = spawn_test_server().await;
        let mut client = ApiClient::new(&addr, "test-token");

        let health = client.reset_provider_health("claude").await.unwrap();
        assert_eq!(health.provider, ProviderId::parse("claude"));
        assert!(!health.manually_disabled);

        let pause_err = client.pause_task("missing").await.unwrap_err();
        assert!(pause_err.to_string().contains("404"));

        let handoff_err = client
            .handoff_task("missing", Some("codex"), Some("manual"))
            .await
            .unwrap_err();
        assert!(handoff_err.to_string().contains("404"));

        client.reload_token("wrong-token".into());
        let unauth = client.sync_snapshot().await.unwrap_err();
        assert!(unauth.to_string().contains("401"));
    }

    #[tokio::test]
    async fn api_exposes_integration_check_integrate_and_cleanup() {
        let (addr, engine) = spawn_test_server().await;
        let client = ApiClient::new(&addr, "test-token");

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
        std::fs::write(rp.join("README.md"), "# api test\n").unwrap();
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

        let task = engine
            .submit_task(&TaskSpec {
                title: "API integration task".into(),
                prompt: "p".into(),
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

        let wt = engine
            .worktrees
            .ensure_task_worktree(rp, &task.id, Some("main"))
            .unwrap();
        engine
            .storage
            .set_task_worktree(&task.id, &wt.worktree_path, &wt.branch_name)
            .unwrap();
        std::fs::write(wt.worktree_path.join("api.txt"), "hello api\n").unwrap();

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

        let check = client.integration_check(task.id.as_str()).await.unwrap();
        assert!(check.worktree_dirty);
        assert!(check.can_merge);

        let integrated = client
            .integrate_task(
                task.id.as_str(),
                IntegrationStrategy::MergeNoFf,
                true,
                Some("api commit"),
            )
            .await
            .unwrap();
        assert!(integrated.merged);
        assert!(integrated.approved);

        let cleaned = client
            .cleanup_task_worktree(task.id.as_str(), true)
            .await
            .unwrap();
        assert!(cleaned.removed_worktree);
        assert!(cleaned.deleted_branch);
    }
}
