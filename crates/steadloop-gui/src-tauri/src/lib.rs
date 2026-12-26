mod canvas;
mod daemon;
mod git;

use canvas::RepoSummary;
use daemon::EnsureDaemonResult;
use git::GitDirInfo;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use steadloop_api::{
    AddProjectRequest, ApiClient, DaemonStatus, TaskDetailResponse, TaskEventsResponse,
    TaskLogsResponse,
};
use steadloop_core::{
    Checkpoint, ExecutionRecord, LiveSessionSnapshot, ProjectRecord, ProviderHealthRecord,
    SteadloopConfig, TaskRecord, TaskSpec, UpdateInfo,
};
use steadloop_worktree::WorktreeDiff;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

struct GuiState {
    client: ApiClient,
}

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
async fn ensure_daemon_running(state: State<'_, GuiState>) -> Result<EnsureDaemonResult, String> {
    Ok(daemon::ensure_daemon_running(&state.client).await)
}

#[tauri::command]
async fn get_daemon_status(state: State<'_, GuiState>) -> Result<DaemonStatus, String> {
    state.client.status().await.map_err(err_str)
}

#[tauri::command]
async fn list_projects(state: State<'_, GuiState>) -> Result<Vec<ProjectRecord>, String> {
    state.client.list_projects().await.map_err(err_str)
}

#[tauri::command]
async fn add_project(
    state: State<'_, GuiState>,
    name: String,
    repo_path: String,
    default_branch: Option<String>,
) -> Result<ProjectRecord, String> {
    state
        .client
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
    let val = state.client.remove_project(&id).await.map_err(err_str)?;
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
    state.client.list_tasks().await.map_err(err_str)
}

#[tauri::command]
async fn get_task_detail(
    state: State<'_, GuiState>,
    id: String,
) -> Result<TaskDetailResponse, String> {
    state.client.get_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn get_task_checkpoints(
    state: State<'_, GuiState>,
    id: String,
) -> Result<Vec<Checkpoint>, String> {
    state.client.task_checkpoints(&id).await.map_err(err_str)
}

#[tauri::command]
async fn get_task_diff(state: State<'_, GuiState>, id: String) -> Result<WorktreeDiff, String> {
    state.client.task_diff(&id).await.map_err(err_str)
}

#[tauri::command]
async fn get_task_logs(
    state: State<'_, GuiState>,
    id: String,
    offset: usize,
) -> Result<TaskLogsResponse, String> {
    state.client.task_logs(&id, offset).await.map_err(err_str)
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
        .client
        .task_events(&id, after_seq, limit, wait_ms)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn list_active_sessions(
    state: State<'_, GuiState>,
) -> Result<HashMap<String, LiveSessionSnapshot>, String> {
    state.client.active_sessions().await.map_err(err_str)
}

#[tauri::command]
async fn submit_task(state: State<'_, GuiState>, spec: TaskSpec) -> Result<TaskRecord, String> {
    state.client.submit_task(&spec).await.map_err(err_str)
}

#[tauri::command]
async fn resume_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client.resume_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn cancel_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client.cancel_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn approve_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client.approve_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn archive_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client.archive_task(&id).await.map_err(err_str)
}

#[tauri::command]
async fn unarchive_task(state: State<'_, GuiState>, id: String) -> Result<TaskRecord, String> {
    state.client.unarchive_task(&id).await.map_err(err_str)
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
    state.client.task_conflicts().await.map_err(err_str)
}

#[tauri::command]
async fn set_project_run_command(
    state: State<'_, GuiState>,
    id: String,
    run_command: Option<String>,
) -> Result<ProjectRecord, String> {
    state
        .client
        .set_project_run_command(&id, run_command.as_deref())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn run_project_command(
    state: State<'_, GuiState>,
    project_id: String,
) -> Result<(), String> {
    let projects = state.client.list_projects().await.map_err(err_str)?;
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
    let allowed = collect_allowed_paths(&state.client).await?;
    let safe = canvas::validate_allowlisted_path(&proj.repo_path.to_string_lossy(), &allowed)?;
    canvas::run_command_in_terminal(&safe, cmd)
}

#[tauri::command]
async fn open_in_terminal(state: State<'_, GuiState>, path: String) -> Result<(), String> {
    let allowed = collect_allowed_paths(&state.client).await?;
    let safe = canvas::validate_allowlisted_path(&path, &allowed)?;
    canvas::open_in_terminal(&safe)
}

#[tauri::command]
async fn open_in_finder(state: State<'_, GuiState>, path: String) -> Result<(), String> {
    let allowed = collect_allowed_paths(&state.client).await?;
    let safe = canvas::validate_allowlisted_path(&path, &allowed)?;
    canvas::open_in_finder(&safe)
}

#[tauri::command]
async fn open_in_editor(state: State<'_, GuiState>, path: String) -> Result<(), String> {
    let allowed = collect_allowed_paths(&state.client).await?;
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
        .client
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
        .client
        .follow_up_task(&id, &message)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn list_providers(state: State<'_, GuiState>) -> Result<Vec<ProviderHealthRecord>, String> {
    state.client.providers().await.map_err(err_str)
}

#[tauri::command]
async fn enable_provider(state: State<'_, GuiState>, id: String) -> Result<(), String> {
    state.client.enable_provider(&id).await.map_err(err_str)?;
    Ok(())
}

#[tauri::command]
async fn disable_provider(state: State<'_, GuiState>, id: String) -> Result<(), String> {
    state.client.disable_provider(&id).await.map_err(err_str)?;
    Ok(())
}

#[tauri::command]
async fn list_executions(
    state: State<'_, GuiState>,
    task_id: Option<String>,
) -> Result<Vec<ExecutionRecord>, String> {
    state
        .client
        .list_executions(task_id.as_deref())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn check_for_updates(state: State<'_, GuiState>, force: bool) -> Result<UpdateInfo, String> {
    if let Ok(info) = state.client.check_update(force).await {
        return Ok(info);
    }
    let cfg = SteadloopConfig::load_or_default().map_err(err_str)?;
    Ok(steadloop_api::updates::check_for_updates(&cfg, force).await)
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
    let client = daemon::make_api_client().expect("failed to load Steadloop configuration");
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(GuiState { client })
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
            approve_task,
            archive_task,
            unarchive_task,
            get_repo_summary,
            get_task_conflicts,
            set_project_run_command,
            run_project_command,
            open_in_terminal,
            open_in_finder,
            open_in_editor,
            request_changes,
            follow_up_task,
            list_providers,
            enable_provider,
            disable_provider,
            list_executions,
            check_for_updates,
            open_external_url,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Steadloop desktop app");
}
