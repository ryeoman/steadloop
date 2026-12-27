mod canvas;
mod daemon;
mod git;
mod stream;

use canvas::RepoSummary;
use daemon::EnsureDaemonResult;
use git::GitDirInfo;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use steadloop_api::{
    AddProjectRequest, ApiClient, DaemonStatus, SetProjectChecksRequest, TaskDetailResponse,
    TaskEventsResponse, TaskLogsResponse,
};
use steadloop_core::{
    Checkpoint, ExecutionRecord, IntegrationCheck, IntegrationResult, IntegrationStrategy,
    LiveSessionSnapshot, ProjectRecord, ProviderHealthRecord, SteadloopConfig, StreamStateSnapshot,
    TaskRecord, TaskSpec, UpdateInfo, WorktreeCleanupResult,
};
use steadloop_worktree::WorktreeDiff;
use stream::StreamSupervisorHandle;
use tauri::{Manager, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::RwLock;

struct GuiState {
    client: Arc<RwLock<ApiClient>>,
}

impl GuiState {
    async fn client(&self) -> ApiClient {
        self.client.read().await.clone()
    }
}

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
async fn ensure_daemon_running(state: State<'_, GuiState>) -> Result<EnsureDaemonResult, String> {
    let client = state.client().await;
    Ok(daemon::ensure_daemon_running(&client).await)
}

#[tauri::command]
async fn get_daemon_status(state: State<'_, GuiState>) -> Result<DaemonStatus, String> {
    state.client().await.status().await.map_err(err_str)
}

#[tauri::command]
async fn list_projects(state: State<'_, GuiState>) -> Result<Vec<ProjectRecord>, String> {
    state.client().await.list_projects().await.map_err(err_str)
}

#[tauri::command]
async fn add_project(
    state: State<'_, GuiState>,
    name: String,
    repo_path: String,
    default_branch: Option<String>,
) -> Result<ProjectRecord, String> {
    state
        .client()
        .await
        .add_project(&AddProjectRequest {
            name,
            repo_path: PathBuf::from(repo_path),
            default_branch,
        })
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn remove_project(state: State<'_, GuiState>, id: String) -> Result<bool, String> {
    let val = state
        .client()
        .await
        .remove_project(&id)
        .await
        .map_err(err_str)?;
    Ok(val.get("removed").and_then(|v| v.as_bool()).unwrap_or(true))
}

#[tauri::command]
async fn pick_directory(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |folder| {
        let _ = tx.send(folder.map(|p| p.to_string()));
    });
    rx.await.map_err(err_str)
}

#[tauri::command]
fn inspect_git_dir(path: String) -> GitDirInfo {
    git::inspect_git_dir(&path)
}

#[tauri::command]
async fn list_tasks(state: State<'_, GuiState>) -> Result<Vec<TaskRecord>, String> {
    state.client().await.list_tasks().await.map_err(err_str)
}

#[tauri::command]
async fn get_task_detail(
    state: State<'_, GuiState>,
    id: String,
) -> Result<TaskDetailResponse, String> {
    state.client().await.get_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn get_task_checkpoints(
    state: State<'_, GuiState>,
    id: String,
) -> Result<Vec<Checkpoint>, String> {
    state
        .client()
        .await
        .task_checkpoints(&id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn get_task_diff(state: State<'_, GuiState>, id: String) -> Result<WorktreeDiff, String> {
    state.client().await.task_diff(&id).await.map_err(err_str)
}

#[tauri::command]
async fn get_task_logs(
    state: State<'_, GuiState>,
    id: String,
    offset: usize,
) -> Result<TaskLogsResponse, String> {
    state
        .client()
        .await
        .task_logs(&id, offset)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn get_task_events(
    state: State<'_, GuiState>,
    id: String,
    after_seq: u64,
    limit: usize,
    wait_ms: u64,
) -> Result<TaskEventsResponse, String> {
    state
        .client()
        .await
        .task_events(&id, after_seq, limit, wait_ms)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn list_active_sessions(
    state: State<'_, GuiState>,
) -> Result<HashMap<String, LiveSessionSnapshot>, String> {
    state
        .client()
        .await
        .active_sessions()
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn submit_task(state: State<'_, GuiState>, spec: TaskSpec) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .submit_task(&spec)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn resume_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client().await.resume_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn cancel_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client().await.cancel_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn pause_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client().await.pause_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn handoff_task(
    state: State<'_, GuiState>,
    id: String,
    target: Option<String>,
    reason: Option<String>,
) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .handoff_task(&id, target.as_deref(), reason.as_deref())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn approve_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .approve_task(&id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn get_task_integration_check(
    state: State<'_, GuiState>,
    id: String,
) -> Result<IntegrationCheck, String> {
    let client = state.client().await;
    client.integration_check(&id).await.map_err(err_str)
}

#[tauri::command]
async fn integrate_task(
    state: State<'_, GuiState>,
    id: String,
    strategy: IntegrationStrategy,
    approve_on_success: bool,
    commit_message: Option<String>,
) -> Result<IntegrationResult, String> {
    let client = state.client().await;
    client
        .integrate_task(&id, strategy, approve_on_success, commit_message.as_deref())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cleanup_task_worktree(
    state: State<'_, GuiState>,
    id: String,
    delete_branch: bool,
) -> Result<WorktreeCleanupResult, String> {
    let client = state.client().await;
    client
        .cleanup_task_worktree(&id, delete_branch)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn archive_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .archive_task(&id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn unarchive_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .unarchive_task(&id)
        .await
        .map_err(err_str)
}

#[tauri::command]
fn get_repo_summary(path: String) -> RepoSummary {
    canvas::get_repo_summary(&path)
}

async fn collect_allowed_paths(client: &ApiClient) -> Result<Vec<PathBuf>, String> {
    let projects = client.list_projects().await.map_err(err_str)?;
    let tasks = client.list_tasks().await.map_err(err_str)?;
    let mut allowed: Vec<PathBuf> = projects.into_iter().map(|p| p.repo_path).collect();
    for t in tasks {
        allowed.push(t.repo_path);
        if let Some(wt) = t.worktree_path {
            allowed.push(wt);
        }
    }
    Ok(allowed)
}

#[tauri::command]
async fn get_task_conflicts(
    state: State<'_, GuiState>,
) -> Result<HashMap<String, steadloop_api::TaskConflictInfo>, String> {
    state.client().await.task_conflicts().await.map_err(err_str)
}

#[tauri::command]
async fn set_project_run_command(
    state: State<'_, GuiState>,
    id: String,
    run_command: Option<String>,
) -> Result<ProjectRecord, String> {
    state
        .client()
        .await
        .set_project_run_command(&id, run_command.as_deref())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn set_project_checks(
    state: State<'_, GuiState>,
    id: String,
    setup_command: Option<String>,
    check_command: Option<String>,
    copy_files: Option<Vec<String>>,
) -> Result<ProjectRecord, String> {
    state
        .client()
        .await
        .set_project_checks(
            &id,
            &SetProjectChecksRequest {
                setup_command,
                check_command,
                copy_files,
            },
        )
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn run_project_command(state: State<'_, GuiState>, project_id: String) -> Result<(), String> {
    let client = state.client().await;
    let projects = client.list_projects().await.map_err(err_str)?;
    let proj = projects
        .into_iter()
        .find(|p| p.id.as_str() == project_id)
        .ok_or_else(|| format!("project {project_id} not found"))?;
    let cmd = proj
        .run_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No local run command configured for this project".to_string())?;
    let allowed = collect_allowed_paths(&client).await?;
    let safe = canvas::validate_allowlisted_path(&proj.repo_path.to_string_lossy(), &allowed)?;
    canvas::run_command_in_terminal(&safe, cmd)
}

#[tauri::command]
async fn open_in_terminal(state: State<'_, GuiState>, path: String) -> Result<(), String> {
    let client = state.client().await;
    let allowed = collect_allowed_paths(&client).await?;
    let safe = canvas::validate_allowlisted_path(&path, &allowed)?;
    canvas::open_in_terminal(&safe)
}

#[tauri::command]
async fn open_in_finder(state: State<'_, GuiState>, path: String) -> Result<(), String> {
    let client = state.client().await;
    let allowed = collect_allowed_paths(&client).await?;
    let safe = canvas::validate_allowlisted_path(&path, &allowed)?;
    canvas::open_in_finder(&safe)
}

#[tauri::command]
async fn open_in_editor(state: State<'_, GuiState>, path: String) -> Result<(), String> {
    let client = state.client().await;
    let allowed = collect_allowed_paths(&client).await?;
    let safe = canvas::validate_allowlisted_path(&path, &allowed)?;
    canvas::open_in_editor(&safe)
}

#[tauri::command]
async fn request_changes(
    state: State<'_, GuiState>,
    id: String,
    feedback: String,
) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .request_changes(&id, &feedback)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn follow_up_task(
    state: State<'_, GuiState>,
    id: String,
    message: String,
) -> Result<TaskRecord, String> {
    state
        .client()
        .await
        .follow_up_task(&id, &message)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn list_providers(state: State<'_, GuiState>) -> Result<Vec<ProviderHealthRecord>, String> {
    state.client().await.providers().await.map_err(err_str)
}

#[tauri::command]
async fn reset_provider_health(
    state: State<'_, GuiState>,
    id: String,
) -> Result<ProviderHealthRecord, String> {
    state
        .client()
        .await
        .reset_provider_health(&id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn enable_provider(state: State<'_, GuiState>, id: String) -> Result<(), String> {
    state
        .client()
        .await
        .enable_provider(&id)
        .await
        .map_err(err_str)?;
    Ok(())
}

#[tauri::command]
async fn disable_provider(state: State<'_, GuiState>, id: String) -> Result<(), String> {
    state
        .client()
        .await
        .disable_provider(&id)
        .await
        .map_err(err_str)?;
    Ok(())
}

#[tauri::command]
async fn list_executions(
    state: State<'_, GuiState>,
    task_id: Option<String>,
) -> Result<Vec<ExecutionRecord>, String> {
    state
        .client()
        .await
        .list_executions(task_id.as_deref())
        .await
        .map_err(err_str)
}

/// The command that continues a session of an agent that the user added with a file.
#[tauri::command]
async fn get_added_agent_resume_command(
    provider: String,
    session_id: String,
) -> Result<Option<String>, String> {
    let cfg = SteadloopConfig::load_or_default().map_err(err_str)?;
    Ok(steadloop_core::AgentFiles::load(&cfg.home_dir)
        .get(&steadloop_core::ProviderId::parse(&provider))
        .and_then(|agent| agent.resume_command(&session_id)))
}

#[tauri::command]
async fn check_for_updates(state: State<'_, GuiState>, force: bool) -> Result<UpdateInfo, String> {
    if let Ok(info) = state.client().await.check_update(force).await {
        return Ok(info);
    }
    let cfg = SteadloopConfig::load_or_default().map_err(err_str)?;
    Ok(steadloop_api::updates::check_for_updates(&cfg, force).await)
}

#[tauri::command]
async fn get_stream_status(
    supervisor: State<'_, StreamSupervisorHandle>,
) -> Result<StreamStateSnapshot, String> {
    Ok(supervisor.status().await)
}

#[tauri::command]
fn trigger_stream_resync(supervisor: State<'_, StreamSupervisorHandle>) -> Result<(), String> {
    supervisor.trigger_resync();
    Ok(())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    if !url.starts_with("https://github.com/ryeoman/steadloop/") {
        return Err("Refusing to open untrusted external URL".to_string());
    }
    let status = if cfg!(target_os = "macos") {
        Command::new("open")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    } else {
        Command::new("xdg-open")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    }
    .map_err(err_str)?;

    if !status.success() {
        return Err("Failed to launch browser for URL".to_string());
    }
    Ok(())
}

pub fn run() {
    let raw_client = daemon::make_api_client().expect("failed to load Steadloop configuration");
    let client = Arc::new(RwLock::new(raw_client));
    let client_for_setup = client.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(GuiState { client })
        .setup(move |app| {
            let handle =
                StreamSupervisorHandle::spawn_singleton(app.handle().clone(), client_for_setup);
            app.manage(handle);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ensure_daemon_running,
            get_daemon_status,
            list_projects,
            add_project,
            remove_project,
            pick_directory,
            inspect_git_dir,
            list_tasks,
            get_task_detail,
            get_task_checkpoints,
            get_task_diff,
            get_task_logs,
            get_task_events,
            list_active_sessions,
            submit_task,
            resume_task,
            cancel_task,
            pause_task,
            handoff_task,
            approve_task,
            get_task_integration_check,
            integrate_task,
            cleanup_task_worktree,
            archive_task,
            unarchive_task,
            get_repo_summary,
            get_task_conflicts,
            set_project_run_command,
            set_project_checks,
            run_project_command,
            open_in_terminal,
            open_in_finder,
            open_in_editor,
            request_changes,
            follow_up_task,
            list_providers,
            reset_provider_health,
            enable_provider,
            disable_provider,
            list_executions,
            get_added_agent_resume_command,
            check_for_updates,
            open_external_url,
            get_stream_status,
            trigger_stream_resync,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Steadloop desktop app")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event
                && let Some(handle) = app_handle.try_state::<StreamSupervisorHandle>()
            {
                handle.shutdown();
            }
        });
}
