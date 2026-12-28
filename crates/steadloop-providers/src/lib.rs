pub mod acp;
mod acp_permissions;
pub mod failure;
pub mod project_command;
pub mod shell_path;
pub mod stream_parsers;

use async_trait::async_trait;
use chrono::{DateTime, Local, Utc};
use failure::{ReportedError, classify_cli_failure, limit_reset_in_text};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steadloop_core::{
    AgentEventKind, AgentResult, AgentRole, BillingPolicy, EffortLevel, ExecutionId,
    ExecutionStatus, FailureKind, OutputStream, ProviderHealthRecord, ProviderId, ProviderState,
    Result, SteadloopError, TaskId,
};
use stream_parsers::{AgyStreamParser, ClaudeStreamParser, CodexStreamParser};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone)]
pub struct ProviderStreamEvent {
    pub kind: AgentEventKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub display_name: String,
    pub provider: ProviderId,
}

#[derive(Debug, Clone)]
pub struct ExecutionRequest {
    pub task_id: TaskId,
    pub execution_id: ExecutionId,
    pub role: AgentRole,
    pub model: Option<String>,
    pub effort: EffortLevel,
    pub prompt: String,
    pub worktree_path: PathBuf,
    pub timeout: Duration,
    pub billing_policy: BillingPolicy,
    pub delegation_depth: u32,
    pub max_delegation_depth: u32,
    pub cancel_grace_secs: u64,
    pub log_path: Option<PathBuf>,
    pub event_tx: Option<mpsc::UnboundedSender<ProviderStreamEvent>>,
}

#[async_trait]
pub trait AgentProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    async fn detect(&self) -> bool;
    async fn health(&self) -> ProviderHealthRecord;
    async fn list_models(&self) -> Result<Vec<ModelInfo>>;
    /// Whether the agent can run commands, such as tests, without a person to approve them.
    fn can_run_commands(&self) -> bool {
        true
    }
    async fn execute(
        &self,
        req: ExecutionRequest,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult>;
}

pub fn check_recursion_guard(req: &ExecutionRequest) -> Result<()> {
    if req.delegation_depth >= req.max_delegation_depth {
        return Err(SteadloopError::RecursionLimitExceeded {
            depth: req.delegation_depth,
            max_depth: req.max_delegation_depth,
        });
    }
    Ok(())
}

pub fn apply_billing_and_recursion_env(cmd: &mut Command, req: &ExecutionRequest) {
    cmd.env(
        steadloop_core::DELEGATION_DEPTH_ENV,
        (req.delegation_depth + 1).to_string(),
    );
    remove_paid_api_keys(cmd, &req.billing_policy);
}

/// Strictly enforces subscription-only billing by stripping pay-per-token API keys.
fn remove_paid_api_keys(cmd: &mut Command, billing: &BillingPolicy) {
    if !billing.allow_api_fallback {
        cmd.env_remove("ANTHROPIC_API_KEY");
        cmd.env_remove("OPENAI_API_KEY");
        cmd.env_remove("GEMINI_API_KEY");
        cmd.env_remove("GOOGLE_API_KEY");
    }
}

/// Classifies a failed run and picks the message to show for it.
fn describe_failure(
    exit_code: Option<i32>,
    reported: Option<&ReportedError>,
    agent_started: bool,
    stderr: &str,
) -> (FailureKind, String) {
    let kind = classify_cli_failure(exit_code, reported, agent_started, stderr);
    let message = reported
        .map(|e| e.message.trim())
        .filter(|m| !m.is_empty())
        .unwrap_or(stderr.trim());
    let message = match (message.is_empty(), exit_code) {
        (false, _) => message.to_string(),
        (true, Some(code)) => format!("CLI exited with code {code}"),
        (true, None) => "CLI was terminated by a signal".to_string(),
    };
    (kind, message)
}

/// When the limit that stopped a run ends. `structured` is a time from the CLI's own data.
fn limit_reset(
    kind: FailureKind,
    structured: Option<DateTime<Utc>>,
    message: &str,
) -> Option<DateTime<Utc>> {
    if kind != FailureKind::RateLimit {
        return None;
    }
    structured.or_else(|| limit_reset_in_text(message, &Local::now()))
}

#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
async fn run_command_with_cancel<FOut, FErr>(
    cmd: Command,
    timeout: Duration,
    cancel_rx: watch::Receiver<bool>,
    log_path: Option<&Path>,
    on_stdout_line: FOut,
    on_stderr_line: FErr,
    event_tx: Option<&mpsc::UnboundedSender<ProviderStreamEvent>>,
    model_name: &str,
) -> Result<(Option<i32>, String, String, bool)>
where
    FOut: FnMut(&str) + Send + 'static,
    FErr: FnMut(&str) + Send + 'static,
{
    run_command_with_cancel_grace(
        cmd,
        timeout,
        Duration::from_secs(3),
        cancel_rx,
        log_path,
        on_stdout_line,
        on_stderr_line,
        event_tx,
        model_name,
    )
    .await
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) -> bool {
    cancel_rx.wait_for(|v| *v).await.is_ok()
}

async fn terminate_child(child: &mut tokio::process::Child, grace: Duration) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            let pgid = -(pid as libc::pid_t);
            // SAFETY: pgid is negative of the spawned child's PID (its own process group).
            unsafe {
                libc::kill(pgid, libc::SIGTERM);
            }
            if tokio::time::timeout(grace, child.wait()).await.is_ok() {
                return;
            }
            // SAFETY: escalate to SIGKILL on the process group after grace timeout.
            unsafe {
                libc::kill(pgid, libc::SIGKILL);
            }
            let _ = child.wait().await;
            return;
        }
    }
    let _ = child.kill().await;
}

#[allow(clippy::too_many_arguments)]
async fn run_command_with_cancel_grace<FOut, FErr>(
    mut cmd: Command,
    timeout: Duration,
    cancel_grace: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    log_path: Option<&Path>,
    mut on_stdout_line: FOut,
    mut on_stderr_line: FErr,
    event_tx: Option<&mpsc::UnboundedSender<ProviderStreamEvent>>,
    model_name: &str,
) -> Result<(Option<i32>, String, String, bool)>
where
    FOut: FnMut(&str) + Send + 'static,
    FErr: FnMut(&str) + Send + 'static,
{
    use std::io::Write;
    use tokio::io::{AsyncBufReadExt, BufReader};

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .map_err(|e| SteadloopError::Provider(e.to_string()))?;

    if let Some(tx) = event_tx {
        let _ = tx.send(ProviderStreamEvent {
            kind: AgentEventKind::SessionStarted {
                model: model_name.to_string(),
                provider_session_id: None,
                pid: child.id(),
            },
        });
    }

    let log_file = if let Some(path) = log_path {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(|f| Arc::new(Mutex::new(f)))
    } else {
        None
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let lf_out = log_file.clone();
    let out_task = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(pipe) = stdout_pipe {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                on_stdout_line(&line);
                buf.push_str(&line);
                buf.push('\n');
                if let Some(ref lf) = lf_out
                    && let Ok(mut guard) = lf.lock()
                {
                    let _ = writeln!(guard, "{line}");
                }
            }
        }
        buf
    });

    let lf_err = log_file;
    let err_task = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(pipe) = stderr_pipe {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                on_stderr_line(&line);
                buf.push_str(&line);
                buf.push('\n');
                if let Some(ref lf) = lf_err
                    && let Ok(mut guard) = lf.lock()
                {
                    let _ = writeln!(guard, "[stderr] {line}");
                }
            }
        }
        buf
    });

    tokio::select! {
        res = tokio::time::timeout(timeout, child.wait()) => {
            match res {
                Ok(Ok(status)) => {
                    let stdout = out_task.await.unwrap_or_default();
                    let stderr = err_task.await.unwrap_or_default();
                    Ok((status.code(), stdout, stderr, false))
                }
                Ok(Err(e)) => Err(SteadloopError::Provider(e.to_string())),
                Err(_) => {
                    terminate_child(&mut child, cancel_grace).await;
                    let stdout = out_task.await.unwrap_or_default();
                    let _ = err_task.await;
                    Ok((None, stdout, "execution timed out".to_string(), true))
                }
            }
        }
        true = wait_for_cancel(&mut cancel_rx) => {
            terminate_child(&mut child, cancel_grace).await;
            let stdout = out_task.await.unwrap_or_default();
            let _ = err_task.await;
            Ok((None, stdout, "execution cancelled".to_string(), false))
        }
    }
}

fn emit_events(
    tx: Option<&mpsc::UnboundedSender<ProviderStreamEvent>>,
    kinds: Vec<AgentEventKind>,
) {
    if let Some(sender) = tx {
        for kind in kinds {
            let _ = sender.send(ProviderStreamEvent { kind });
        }
    }
}

fn which_exists(bin: &str) -> bool {
    std::process::Command::new("which")
        .arg(bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Adapter for Claude Code CLI (`claude`).
/// Never passes `--bare` in subscription mode because `--bare` skips OAuth/keychain.
pub struct ClaudeCodeAdapter {
    pub binary: String,
}

impl Default for ClaudeCodeAdapter {
    fn default() -> Self {
        Self {
            binary: "claude".to_string(),
        }
    }
}

/// Lets the agent build and test its work. Shell commands run without a prompt, but only inside
/// Claude Code's sandbox: they can write to the working directory and a temp directory, and reach
/// no host that the user has not allowed. Leaving the sandbox still needs approval, which `-p`
/// denies. Where the sandbox can't run (Linux without bubblewrap), commands stay denied as before.
const CLAUDE_SANDBOX_SETTINGS: &str =
    r#"{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true}}"#;

impl ClaudeCodeAdapter {
    fn build_command(&self, req: &ExecutionRequest, mcp_config: &Path) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&req.worktree_path)
            .arg("-p")
            .arg(&req.prompt)
            // `-p` denies anything that would prompt, including edits. `acceptEdits` approves
            // edits inside the working directory only.
            .arg("--permission-mode")
            .arg("acceptEdits")
            .arg("--settings")
            .arg(CLAUDE_SANDBOX_SETTINGS)
            .arg("--output-format")
            .arg("stream-json")
            .arg("--verbose")
            .arg("--include-partial-messages")
            .arg("--mcp-config")
            .arg(mcp_config)
            .arg("--strict-mcp-config");
        if let Some(ref model) = req.model {
            cmd.arg("--model").arg(model);
        }
        apply_billing_and_recursion_env(&mut cmd, req);
        cmd
    }
}

#[async_trait]
impl AgentProvider for ClaudeCodeAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::ClaudeCode
    }

    async fn detect(&self) -> bool {
        which_exists(&self.binary)
    }

    async fn health(&self) -> ProviderHealthRecord {
        let installed = self.detect().await;
        ProviderHealthRecord {
            provider: self.id(),
            state: if installed {
                ProviderState::Available
            } else {
                ProviderState::Unavailable
            },
            installed,
            authenticated: installed,
            manually_disabled: false,
            cooldown_until: None,
            consecutive_failures: 0,
            last_error: if installed {
                None
            } else {
                Some("claude CLI not found in PATH".to_string())
            },
            last_checked_at: Some(Utc::now()),
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![
            ModelInfo {
                id: "opus".to_string(),
                display_name: "Claude Opus".to_string(),
                provider: self.id(),
            },
            ModelInfo {
                id: "sonnet".to_string(),
                display_name: "Claude Sonnet".to_string(),
                provider: self.id(),
            },
            ModelInfo {
                id: "haiku".to_string(),
                display_name: "Claude Haiku".to_string(),
                provider: self.id(),
            },
        ])
    }

    async fn execute(
        &self,
        req: ExecutionRequest,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult> {
        check_recursion_guard(&req)?;
        let started = Instant::now();

        let empty_mcp =
            std::env::temp_dir().join(format!("steadloop-empty-mcp-{}.json", req.execution_id));
        let _ = std::fs::write(&empty_mcp, r#"{"mcpServers":{}}"#);

        let cmd = self.build_command(&req, &empty_mcp);

        let parser = Arc::new(Mutex::new(ClaudeStreamParser::default()));
        let parser_out = parser.clone();
        let tx_out = req.event_tx.clone();
        let tx_err = req.event_tx.clone();
        let model_name = req.model.clone().unwrap_or_else(|| "default".to_string());

        let (code, stdout, stderr, timed_out) = run_command_with_cancel_grace(
            cmd,
            req.timeout,
            Duration::from_secs(req.cancel_grace_secs),
            cancel_rx,
            req.log_path.as_deref(),
            move |line| {
                let events = parser_out.lock().unwrap().parse_line(line);
                emit_events(tx_out.as_ref(), events);
            },
            move |line| {
                if !line.trim().is_empty() {
                    emit_events(
                        tx_err.as_ref(),
                        vec![AgentEventKind::RawLine {
                            stream: OutputStream::Stderr,
                            text: line.to_string(),
                        }],
                    );
                }
            },
            req.event_tx.as_ref(),
            &model_name,
        )
        .await?;
        let _ = std::fs::remove_file(&empty_mcp);
        let duration_ms = started.elapsed().as_millis() as u64;
        let parsed = parser.lock().unwrap();
        let output_text = if parsed.final_text.is_empty() {
            stdout.clone()
        } else {
            parsed.final_text.clone()
        };
        let provider_session_id = parsed.session_id.clone();
        let usage_metadata = parsed.usage.clone();

        if timed_out {
            return Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::TimedOut,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(FailureKind::Timeout),
                error_message: Some(stderr),
                limit_resets_at: None,
                usage_metadata,
                provider_session_id,
                duration_ms,
            });
        }

        if code == Some(0) {
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::Succeeded,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: None,
                error_message: None,
                limit_resets_at: None,
                usage_metadata,
                provider_session_id,
                duration_ms,
            })
        } else {
            let (kind, message) = describe_failure(
                code,
                parsed.reported_error.as_ref(),
                parsed.agent_started,
                &stderr,
            );
            let limit_resets_at = limit_reset(kind, parsed.limit_resets_at, &message);
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::Failed,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(kind),
                error_message: Some(message),
                limit_resets_at,
                usage_metadata,
                provider_session_id,
                duration_ms,
            })
        }
    }
}

/// Adapter for Google Antigravity CLI (`agy`).
pub struct AntigravityAdapter {
    pub binary: String,
}

impl Default for AntigravityAdapter {
    fn default() -> Self {
        Self {
            binary: "agy".to_string(),
        }
    }
}

/// `agy -p` ends the whole run, still with exit code 0, when a shell command is denied. Agents
/// tend to start with `git status`, so tell them to stay with the tools they are allowed to use.
const AGY_TOOL_NOTE: &str = "\nTool limits for this run: shell commands that need approval are \
    denied, and a denied command ends the run before the work is done. Do not run shell commands, \
    including `ls` and `git`. List, read, create and edit files with your file tools instead.\n";

impl AntigravityAdapter {
    fn build_command(&self, req: &ExecutionRequest) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&req.worktree_path)
            .arg("-p")
            .arg(format!("{}{AGY_TOOL_NOTE}", req.prompt))
            // Approves file edits inside the workspace only. Set explicitly because the default
            // mode depends on the account, the OS and the user's `agentMode` setting.
            .arg("--mode")
            .arg("accept-edits")
            .arg("--output-format")
            .arg("stream-json")
            .arg("--disable-slash-commands")
            .arg("--effort")
            .arg(req.effort.as_str());
        if let Some(ref model) = req.model {
            cmd.arg("--model").arg(model);
        }
        apply_billing_and_recursion_env(&mut cmd, req);
        cmd
    }
}

#[async_trait]
impl AgentProvider for AntigravityAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Antigravity
    }

    /// `agy -p` ends the whole run when a command is denied, so the prompt forbids commands.
    fn can_run_commands(&self) -> bool {
        false
    }

    async fn detect(&self) -> bool {
        which_exists(&self.binary)
    }

    async fn health(&self) -> ProviderHealthRecord {
        let installed = self.detect().await;
        ProviderHealthRecord {
            provider: self.id(),
            state: if installed {
                ProviderState::Available
            } else {
                ProviderState::Unavailable
            },
            installed,
            authenticated: installed,
            manually_disabled: false,
            cooldown_until: None,
            consecutive_failures: 0,
            last_error: if installed {
                None
            } else {
                Some("agy CLI not found in PATH".to_string())
            },
            last_checked_at: Some(Utc::now()),
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let out = Command::new(&self.binary).arg("models").output().await;
        match out {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                Ok(parse_agy_models_output(&stdout, self.id()))
            }
            _ => Ok(vec![]),
        }
    }

    async fn execute(
        &self,
        req: ExecutionRequest,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult> {
        check_recursion_guard(&req)?;
        let started = Instant::now();

        let cmd = self.build_command(&req);

        let parser = Arc::new(Mutex::new(AgyStreamParser::default()));
        let parser_out = parser.clone();
        let tx_out = req.event_tx.clone();
        let tx_err = req.event_tx.clone();
        let model_name = req.model.clone().unwrap_or_else(|| "default".to_string());

        let (code, stdout, stderr, timed_out) = run_command_with_cancel_grace(
            cmd,
            req.timeout,
            Duration::from_secs(req.cancel_grace_secs),
            cancel_rx,
            req.log_path.as_deref(),
            move |line| {
                let events = parser_out.lock().unwrap().parse_line(line);
                emit_events(tx_out.as_ref(), events);
            },
            move |line| {
                if !line.trim().is_empty() {
                    emit_events(
                        tx_err.as_ref(),
                        vec![AgentEventKind::RawLine {
                            stream: OutputStream::Stderr,
                            text: line.to_string(),
                        }],
                    );
                }
            },
            req.event_tx.as_ref(),
            &model_name,
        )
        .await?;
        let duration_ms = started.elapsed().as_millis() as u64;
        let parsed = parser.lock().unwrap();
        let cut_short = (!parsed.cut_short_by.is_empty()).then(|| {
            format!(
                "{} stopped before finishing because a \"{}\" action was denied",
                self.id(),
                parsed.cut_short_by.join("\", \"")
            )
        });
        let output_text = if parsed.final_text.is_empty() {
            cut_short.clone().unwrap_or_else(|| stdout.clone())
        } else {
            parsed.final_text.clone()
        };
        let provider_session_id = parsed.session_id.clone();
        let usage_metadata = parsed.usage.clone();

        if timed_out {
            return Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::TimedOut,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(FailureKind::Timeout),
                error_message: Some(stderr),
                limit_resets_at: None,
                usage_metadata,
                provider_session_id,
                duration_ms,
            });
        }

        if code == Some(0) {
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::Succeeded,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: None,
                // Exit code 0 with an error status still goes to review, but with a warning.
                error_message: cut_short
                    .or_else(|| parsed.reported_error.as_ref().map(|e| e.message.clone())),
                limit_resets_at: None,
                usage_metadata,
                provider_session_id,
                duration_ms,
            })
        } else {
            // The result often only says that the run failed. The stderr line then has the cause.
            let reported = parsed
                .reported_error
                .clone()
                .filter(|e| e.kind().is_some())
                .or_else(|| {
                    stderr
                        .lines()
                        .rev()
                        .find_map(ReportedError::from_agy_stderr)
                })
                .or_else(|| parsed.reported_error.clone());
            let (kind, message) =
                describe_failure(code, reported.as_ref(), parsed.agent_started, &stderr);
            let limit_resets_at = limit_reset(kind, None, &message);
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::Failed,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(kind),
                error_message: Some(message),
                limit_resets_at,
                usage_metadata,
                provider_session_id,
                duration_ms,
            })
        }
    }
}

/// Adapter for OpenAI Codex CLI (`codex`).
pub struct CodexAdapter {
    pub binary: String,
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self {
            binary: "codex".to_string(),
        }
    }
}

impl CodexAdapter {
    fn build_command(&self, req: &ExecutionRequest) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&req.worktree_path)
            .arg("exec")
            .arg("--json")
            // `codex exec` is read-only by default. `workspace-write` limits writes to the
            // working directory and temp directories.
            .arg("--sandbox")
            .arg("workspace-write")
            .arg(&req.prompt);
        apply_billing_and_recursion_env(&mut cmd, req);
        cmd
    }
}

#[async_trait]
impl AgentProvider for CodexAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Codex
    }

    async fn detect(&self) -> bool {
        which_exists(&self.binary)
    }

    async fn health(&self) -> ProviderHealthRecord {
        let installed = self.detect().await;
        ProviderHealthRecord {
            provider: self.id(),
            state: if installed {
                ProviderState::Available
            } else {
                ProviderState::Unavailable
            },
            installed,
            authenticated: installed,
            manually_disabled: false,
            cooldown_until: None,
            consecutive_failures: 0,
            last_error: if installed {
                None
            } else {
                Some("codex CLI not found in PATH".to_string())
            },
            last_checked_at: Some(Utc::now()),
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![ModelInfo {
            id: "o3".to_string(),
            display_name: "Codex o3".to_string(),
            provider: self.id(),
        }])
    }

    async fn execute(
        &self,
        req: ExecutionRequest,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult> {
        check_recursion_guard(&req)?;
        let started = Instant::now();

        let cmd = self.build_command(&req);

        let parser = Arc::new(Mutex::new(CodexStreamParser::default()));
        let parser_out = parser.clone();
        let tx_out = req.event_tx.clone();
        let tx_err = req.event_tx.clone();
        let model_name = req.model.clone().unwrap_or_else(|| "default".to_string());

        let (code, stdout, stderr, timed_out) = run_command_with_cancel_grace(
            cmd,
            req.timeout,
            Duration::from_secs(req.cancel_grace_secs),
            cancel_rx,
            req.log_path.as_deref(),
            move |line| {
                let events = parser_out.lock().unwrap().parse_line(line);
                emit_events(tx_out.as_ref(), events);
            },
            move |line| {
                if !line.trim().is_empty() {
                    emit_events(
                        tx_err.as_ref(),
                        vec![AgentEventKind::RawLine {
                            stream: OutputStream::Stderr,
                            text: line.to_string(),
                        }],
                    );
                }
            },
            req.event_tx.as_ref(),
            &model_name,
        )
        .await?;
        let duration_ms = started.elapsed().as_millis() as u64;
        let parsed = parser.lock().unwrap();
        let output_text = if parsed.final_text.is_empty() {
            stdout.clone()
        } else {
            parsed.final_text.clone()
        };
        let provider_session_id = parsed.session_id.clone();
        let usage_metadata = parsed.usage.clone();

        if timed_out {
            return Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::TimedOut,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(FailureKind::Timeout),
                error_message: Some(stderr),
                limit_resets_at: None,
                usage_metadata,
                provider_session_id,
                duration_ms,
            });
        }

        if code == Some(0) {
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::Succeeded,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: None,
                error_message: None,
                limit_resets_at: None,
                usage_metadata,
                provider_session_id,
                duration_ms,
            })
        } else {
            let (kind, message) = describe_failure(
                code,
                parsed.reported_error.as_ref(),
                parsed.agent_started,
                &stderr,
            );
            let limit_resets_at = limit_reset(kind, None, &message);
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: model_name,
                status: ExecutionStatus::Failed,
                output: output_text,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(kind),
                error_message: Some(message),
                limit_resets_at,
                usage_metadata,
                provider_session_id,
                duration_ms,
            })
        }
    }
}

#[derive(Clone)]
pub enum MockBehavior {
    Succeed {
        output: String,
        files_to_write: Vec<(String, String)>,
    },
    Fail {
        kind: FailureKind,
        message: String,
        files_to_write: Vec<(String, String)>,
    },
    Scripted {
        events: Vec<AgentEventKind>,
        succeed: bool,
        output: String,
        error_kind: Option<FailureKind>,
        error_message: Option<String>,
        files_to_write: Vec<(String, String)>,
    },
    DelaySucceed {
        delay_ms: u64,
        ignore_cancel: bool,
        output: String,
        files_to_write: Vec<(String, String)>,
    },
}

/// Deterministic mock provider for testing failover and recovery without consuming real quota.
pub struct MockProvider {
    id: ProviderId,
    installed: Arc<Mutex<bool>>,
    health_state: Arc<Mutex<ProviderState>>,
    behaviors: Arc<Mutex<VecDeque<MockBehavior>>>,
    seen_prompts: Arc<Mutex<Vec<String>>>,
}

impl MockProvider {
    pub fn new(id: ProviderId) -> Self {
        Self {
            id,
            installed: Arc::new(Mutex::new(true)),
            health_state: Arc::new(Mutex::new(ProviderState::Available)),
            behaviors: Arc::new(Mutex::new(VecDeque::new())),
            seen_prompts: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn push_behavior(&self, b: MockBehavior) {
        self.behaviors.lock().unwrap().push_back(b);
    }

    pub fn set_health_state(&self, state: ProviderState) {
        *self.health_state.lock().unwrap() = state;
    }

    pub fn seen_prompts(&self) -> Vec<String> {
        self.seen_prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl AgentProvider for MockProvider {
    fn id(&self) -> ProviderId {
        self.id.clone()
    }

    async fn detect(&self) -> bool {
        *self.installed.lock().unwrap()
    }

    async fn health(&self) -> ProviderHealthRecord {
        let state = *self.health_state.lock().unwrap();
        let installed = *self.installed.lock().unwrap();
        ProviderHealthRecord {
            provider: self.id.clone(),
            state,
            installed,
            authenticated: matches!(state, ProviderState::Available | ProviderState::Degraded),
            manually_disabled: false,
            cooldown_until: None,
            consecutive_failures: 0,
            last_error: None,
            last_checked_at: Some(Utc::now()),
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![ModelInfo {
            id: format!("{}-mock-model", self.id),
            display_name: format!("Mock {}", self.id),
            provider: self.id.clone(),
        }])
    }

    async fn execute(
        &self,
        req: ExecutionRequest,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult> {
        check_recursion_guard(&req)?;
        self.seen_prompts.lock().unwrap().push(req.prompt.clone());

        let behavior =
            self.behaviors
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(MockBehavior::Succeed {
                    output: "mock ok".to_string(),
                    files_to_write: vec![(
                        "mock-output.txt".to_string(),
                        format!("{}\n", req.execution_id),
                    )],
                });

        let write_files = |files: &[(String, String)], base: &Path| -> Vec<PathBuf> {
            let mut out = Vec::new();
            for (rel, content) in files {
                let p = base.join(rel);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&p, content);
                out.push(PathBuf::from(rel));
            }
            out
        };

        let mock_session_id = format!("mock-session-{}", req.execution_id);
        let model_name = req
            .model
            .clone()
            .unwrap_or_else(|| "mock-model".to_string());
        if let Some(ref tx) = req.event_tx {
            let _ = tx.send(ProviderStreamEvent {
                kind: AgentEventKind::SessionStarted {
                    model: model_name.clone(),
                    provider_session_id: Some(mock_session_id.clone()),
                    pid: None,
                },
            });
        }

        match behavior {
            MockBehavior::Succeed {
                output,
                files_to_write,
            } => {
                if let Some(ref tx) = req.event_tx {
                    let _ = tx.send(ProviderStreamEvent {
                        kind: AgentEventKind::AssistantMessage {
                            text: output.clone(),
                        },
                    });
                }
                let changed = write_files(&files_to_write, &req.worktree_path);
                Ok(AgentResult {
                    execution_id: req.execution_id,
                    provider: self.id.clone(),
                    model: model_name,
                    status: ExecutionStatus::Succeeded,
                    output,
                    changed_files: changed,
                    test_results: None,
                    error_kind: None,
                    error_message: None,
                    limit_resets_at: None,
                    usage_metadata: None,
                    provider_session_id: Some(mock_session_id),
                    duration_ms: 10,
                })
            }
            MockBehavior::Fail {
                kind,
                message,
                files_to_write,
            } => {
                if let Some(ref tx) = req.event_tx {
                    let _ = tx.send(ProviderStreamEvent {
                        kind: AgentEventKind::RawLine {
                            stream: OutputStream::Stderr,
                            text: message.clone(),
                        },
                    });
                }
                let changed = write_files(&files_to_write, &req.worktree_path);
                Ok(AgentResult {
                    execution_id: req.execution_id,
                    provider: self.id.clone(),
                    model: model_name,
                    status: ExecutionStatus::Failed,
                    output: String::new(),
                    changed_files: changed,
                    test_results: None,
                    error_kind: Some(kind),
                    error_message: Some(message),
                    limit_resets_at: None,
                    usage_metadata: None,
                    provider_session_id: Some(mock_session_id),
                    duration_ms: 10,
                })
            }
            MockBehavior::Scripted {
                events,
                succeed,
                output,
                error_kind,
                error_message,
                files_to_write,
            } => {
                if let Some(ref tx) = req.event_tx {
                    for kind in events {
                        let _ = tx.send(ProviderStreamEvent { kind });
                    }
                }
                let changed = write_files(&files_to_write, &req.worktree_path);
                Ok(AgentResult {
                    execution_id: req.execution_id,
                    provider: self.id.clone(),
                    model: model_name,
                    status: if succeed {
                        ExecutionStatus::Succeeded
                    } else {
                        ExecutionStatus::Failed
                    },
                    output,
                    changed_files: changed,
                    test_results: None,
                    error_kind,
                    error_message,
                    limit_resets_at: None,
                    usage_metadata: None,
                    provider_session_id: Some(mock_session_id),
                    duration_ms: 10,
                })
            }
            MockBehavior::DelaySucceed {
                delay_ms,
                ignore_cancel,
                output,
                files_to_write,
            } => {
                if ignore_cancel {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                        true = wait_for_cancel(&mut cancel_rx) => {
                            return Ok(AgentResult {
                                execution_id: req.execution_id,
                                provider: self.id.clone(),
                                model: model_name,
                                status: ExecutionStatus::Cancelled,
                                output: "cancelled".to_string(),
                                changed_files: vec![],
                                test_results: None,
                                error_kind: None,
                                error_message: Some("execution cancelled".to_string()),
                                limit_resets_at: None,
                                usage_metadata: None,
                                provider_session_id: Some(mock_session_id),
                                duration_ms: 10,
                            });
                        }
                    }
                }
                let changed = write_files(&files_to_write, &req.worktree_path);
                Ok(AgentResult {
                    execution_id: req.execution_id,
                    provider: self.id.clone(),
                    model: model_name,
                    status: ExecutionStatus::Succeeded,
                    output,
                    changed_files: changed,
                    test_results: None,
                    error_kind: None,
                    error_message: None,
                    limit_resets_at: None,
                    usage_metadata: None,
                    provider_session_id: Some(mock_session_id),
                    duration_ms: delay_ms,
                })
            }
        }
    }
}

pub fn parse_agy_models_output(stdout: &str, provider: ProviderId) -> Vec<ModelInfo> {
    stdout
        .lines()
        .filter_map(|line| {
            let (id, display_name) = line.split_once('\t')?;
            let id = id.trim();
            let display_name = display_name.trim();
            if id.is_empty() || display_name.is_empty() {
                return None;
            }
            Some(ModelInfo {
                id: id.to_string(),
                display_name: display_name.to_string(),
                provider: provider.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_models_cli_output() {
        let sample = "Fetching available models...\ngemini-4-neon-high\tGemini Neon (High)\ngemini-helium-medium\tGemini Helium (Medium)\n";
        let models = parse_agy_models_output(sample, ProviderId::Antigravity);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-4-neon-high");
        assert_eq!(models[0].display_name, "Gemini Neon (High)");
        assert_eq!(models[1].id, "gemini-helium-medium");
    }

    fn test_request() -> ExecutionRequest {
        ExecutionRequest {
            task_id: TaskId::new(),
            execution_id: ExecutionId::new(),
            role: AgentRole::Coder,
            model: None,
            effort: EffortLevel::Medium,
            prompt: "Task: edit a file".to_string(),
            worktree_path: PathBuf::from("/repo/.steadloop/worktrees/t1"),
            timeout: Duration::from_secs(1),
            billing_policy: BillingPolicy::default(),
            delegation_depth: 0,
            max_delegation_depth: 1,
            cancel_grace_secs: 1,
            log_path: None,
            event_tx: None,
        }
    }

    fn args_of(cmd: &Command) -> Vec<String> {
        cmd.as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn adapters_grant_edits_scoped_to_the_worktree() {
        let req = test_request();
        let cases = [
            (
                ClaudeCodeAdapter::default().build_command(&req, Path::new("/tmp/mcp.json")),
                ["--permission-mode", "acceptEdits"],
            ),
            (
                AntigravityAdapter::default().build_command(&req),
                ["--mode", "accept-edits"],
            ),
            (
                CodexAdapter::default().build_command(&req),
                ["--sandbox", "workspace-write"],
            ),
        ];
        for (cmd, expected) in cases {
            let args = args_of(&cmd);
            assert!(
                args.windows(2).any(|w| w == expected),
                "missing {expected:?} in {args:?}"
            );
            assert!(args.iter().any(|a| a.starts_with(&req.prompt)));
            assert_eq!(
                cmd.as_std().get_current_dir(),
                Some(req.worktree_path.as_path())
            );
            for forbidden in ["dangerously", "bypass", "danger-full-access", "--add-dir"] {
                assert!(
                    !args.iter().any(|a| a.contains(forbidden)),
                    "{forbidden} must never be passed: {args:?}"
                );
            }
        }
    }

    #[test]
    fn claude_runs_shell_commands_only_in_its_sandbox() {
        let cmd =
            ClaudeCodeAdapter::default().build_command(&test_request(), Path::new("/tmp/mcp.json"));
        let args = args_of(&cmd);
        let at = args.iter().position(|a| a == "--settings").unwrap();
        let settings: serde_json::Value = serde_json::from_str(&args[at + 1]).unwrap();
        assert_eq!(
            settings,
            serde_json::json!({
                "sandbox": { "enabled": true, "autoAllowBashIfSandboxed": true }
            })
        );
    }

    #[cfg(unix)]
    #[derive(Clone, Copy, Debug)]
    enum Cli {
        Claude,
        Agy,
        Codex,
    }

    /// Runs the real adapter against a fake CLI that prints the given output and exits.
    #[cfg(unix)]
    async fn run_fake_cli(cli: Cli, stdout: &str, stderr: &str, exit: &str) -> AgentResult {
        let dir = std::env::temp_dir().join(format!("steadloop-fake-{}", ExecutionId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("out"), format!("{stdout}\n")).unwrap();
        std::fs::write(dir.join("err"), stderr).unwrap();
        let bin = dir.join("cli");
        let script = format!("#!/bin/sh\ncat out\ncat err >&2\n{exit}\n");
        std::fs::write(dir.join("script"), script).unwrap();
        // Another process creates the executable. If this one did, a child that a parallel test
        // starts meanwhile could inherit the open file, and running it would fail as "busy".
        let installed = std::process::Command::new("install")
            .args(["-m", "755"])
            .args([&dir.join("script"), &bin])
            .status()
            .unwrap();
        assert!(installed.success());
        let binary = bin.to_string_lossy().into_owned();
        let adapter: Box<dyn AgentProvider> = match cli {
            Cli::Claude => Box::new(ClaudeCodeAdapter { binary }),
            Cli::Agy => Box::new(AntigravityAdapter { binary }),
            Cli::Codex => Box::new(CodexAdapter { binary }),
        };
        let mut req = test_request();
        req.worktree_path = dir.clone();
        req.timeout = Duration::from_secs(10);
        let (_tx, rx) = watch::channel(false);
        let result = adapter.execute(req, rx).await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_reports_a_run_cut_short_by_a_denied_command() {
        let result = run_fake_cli(
            Cli::Agy,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"command"}]}}"#,
            "",
            "exit 0",
        )
        .await;

        assert_eq!(result.status, ExecutionStatus::Succeeded);
        let warning = result.error_message.unwrap();
        assert!(
            warning.contains("\"command\" action was denied"),
            "{warning}"
        );
        assert_eq!(result.output, warning, "raw JSON must not be the output");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_error_status_with_exit_zero_is_a_warning() {
        let result = run_fake_cli(
            Cli::Agy,
            r#"{"event":"result","result":{"status":"ERROR","response":"Done","error":"stream interrupted"}}"#,
            "",
            "exit 0",
        )
        .await;
        assert_eq!(result.status, ExecutionStatus::Succeeded);
        assert_eq!(result.error_message.as_deref(), Some("stream interrupted"));
    }

    /// The Claude lines are trimmed from claude 2.1.358 and the Codex lines from codex-cli
    /// 0.180.0, both run against a local server that returned each error. The agy lines follow
    /// its headless docs and user reports, not a captured run.
    #[cfg(unix)]
    #[tokio::test]
    async fn provider_failures_are_detected() {
        let claude = |code: &str, status: &str, reason: &str, text: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"model":"<synthetic>","content":[{{"type":"text","text":"{text}"}}]}},"parent_tool_use_id":null,"error":"{code}","is_api_error_message":true,"api_error_status":{status}}}
{{"type":"result","subtype":"success","is_error":true,"api_error_status":{status},"terminal_reason":"{reason}","result":"{text}"}}"#
            )
        };
        let codex = |text: &str| {
            format!(
                r#"{{"type":"thread.started","thread_id":"t"}}
{{"type":"turn.started"}}
{{"type":"item.completed","item":{{"id":"i0","type":"agent_message","text":"Working on it."}}}}
{{"type":"error","message":"{text}"}}
{{"type":"turn.failed","error":{{"message":"{text}"}}}}"#
            )
        };
        let agy = |error: &str| {
            format!(
                r#"{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"Working on it."}}}}
{{"event":"result","result":{{"status":"ERROR","response":"","error":"{error}"}}}}"#
            )
        };
        let cases = [
            (
                Cli::Claude,
                claude(
                    "rate_limit",
                    "429",
                    "api_error",
                    "API Error: Request rejected (429) · This request would exceed your account's rate limit.",
                ),
                FailureKind::RateLimit,
            ),
            (
                Cli::Claude,
                claude(
                    "authentication_failed",
                    "null",
                    "api_error",
                    "Not logged in · Please run /login",
                ),
                FailureKind::AuthError,
            ),
            (
                Cli::Claude,
                claude(
                    "billing_error",
                    "400",
                    "api_error",
                    "Credit balance is too low",
                ),
                FailureKind::BillingError,
            ),
            (
                Cli::Claude,
                claude(
                    "model_not_found",
                    "404",
                    "api_error",
                    "There's an issue with the selected model",
                ),
                FailureKind::ModelUnavailable,
            ),
            (
                Cli::Claude,
                claude(
                    "invalid_request",
                    "400",
                    "prompt_too_long",
                    "Prompt is too long",
                ),
                FailureKind::ContextExhausted,
            ),
            (
                Cli::Claude,
                claude(
                    "server_error",
                    "529",
                    "api_error",
                    "API Error: 529 Overloaded.",
                ),
                FailureKind::TransientNetwork,
            ),
            (
                Cli::Codex,
                codex(
                    "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again later.",
                ),
                FailureKind::RateLimit,
            ),
            (
                Cli::Codex,
                codex(
                    "exceeded retry limit, last status: 429 Too Many Requests. Try again later. If this keeps happening, check your provider's rate limits.",
                ),
                FailureKind::RateLimit,
            ),
            (
                Cli::Codex,
                codex("Quota exceeded. Check your plan and billing details."),
                FailureKind::BillingError,
            ),
            (
                Cli::Codex,
                codex(
                    "unexpected status 401 Unauthorized: Incorrect API key provided, url: http://127.0.0.1/v1/responses",
                ),
                FailureKind::AuthError,
            ),
            (
                Cli::Codex,
                codex("The model `nope` does not exist or you do not have access to it."),
                FailureKind::ModelUnavailable,
            ),
            (
                Cli::Codex,
                codex(
                    "Codex ran out of room in the model's context window. Start a new thread or clear earlier history before retrying.",
                ),
                FailureKind::ContextExhausted,
            ),
            (
                Cli::Codex,
                codex(
                    "unexpected status 503 Service Unavailable: down, url: http://127.0.0.1/v1/responses",
                ),
                FailureKind::TransientNetwork,
            ),
            (
                Cli::Agy,
                agy(
                    "RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).",
                ),
                FailureKind::RateLimit,
            ),
        ];
        for (cli, stdout, expected) in cases {
            let result = run_fake_cli(cli, &stdout, "", "exit 1").await;
            assert_eq!(result.status, ExecutionStatus::Failed);
            assert_eq!(result.error_kind, Some(expected), "{cli:?}: {stdout}");
            let message = result.error_message.unwrap();
            assert!(
                stdout.contains(&message),
                "the CLI's error is shown: {message}"
            );
        }

        // agy's result can be vague while its stderr line has the cause.
        let result = run_fake_cli(
            Cli::Agy,
            &agy("Agent execution terminated due to error"),
            r#"AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429)","status":"RESOURCE_EXHAUSTED","error_code":429}"#,
            "exit 1",
        )
        .await;
        assert_eq!(result.error_kind, Some(FailureKind::RateLimit));
    }

    /// Every phrase that used to trigger a provider penalty, written by the agent or its tools.
    #[cfg(unix)]
    /// The Claude lines are trimmed from claude 2.1.358, run against a local server that refused the
    /// request as a used-up subscription does.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_end_of_a_usage_limit_is_reported() {
        let claude = |status: &str, code: &str| {
            format!(
                r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"{status}","resetsAt":1798393142,"rateLimitType":"five_hour"}}}}
{{"type":"assistant","message":{{"model":"<synthetic>","content":[{{"type":"text","text":"You've hit your 5-hour limit · resets 5:39pm (UTC)"}}]}},"parent_tool_use_id":null,"error":"{code}","api_error_status":null}}
{{"type":"result","subtype":"success","is_error":true,"api_error_status":null,"terminal_reason":"api_error","result":"x"}}"#
            )
        };
        let reset = DateTime::from_timestamp(1_798_393_142, 0);
        for (status, code, expected) in [
            ("rejected", "rate_limit", reset),
            // The end of a window that still has room is not the end of a limit.
            ("allowed_warning", "rate_limit", None),
            ("rejected", "authentication_failed", None),
        ] {
            let result = run_fake_cli(Cli::Claude, &claude(status, code), "", "1").await;
            assert_eq!(result.limit_resets_at, expected, "{status} {code}");
        }

        let codex = r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.failed","error":{"message":"You’ve hit your usage limit. Try again in 3 hours."}}"#;
        let agy = r#"{"event":"result","result":{"status":"ERROR","response":"","error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 3h0m0s."}}"#;
        for (cli, stdout) in [(Cli::Codex, codex), (Cli::Agy, agy)] {
            let result = run_fake_cli(cli, stdout, "", "1").await;
            assert_eq!(result.error_kind, Some(FailureKind::RateLimit), "{cli:?}");
            let left = result.limit_resets_at.unwrap() - Utc::now();
            assert!((10_700..=10_800).contains(&left.num_seconds()), "{cli:?}");
        }
    }

    const TRICKY: &str = "Fixed the 429 rate limit retry, unauthorized login, billing_error, \
        subscription, insufficient_quota, model_not_found, context length and dns network code. \
        API Error: status 429, usage limit, not logged in";

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_text_never_blames_the_provider() {
        let runs = [
            (
                Cli::Claude,
                format!(
                    r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{TRICKY}"}},{{"type":"tool_use","id":"t1","name":"Bash","input":{{"command":"echo '{TRICKY}'"}}}}]}},"parent_tool_use_id":null}}
{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"{TRICKY}"}}]}}}}"#
                ),
                format!(
                    r#"{{"type":"result","subtype":"success","is_error":true,"api_error_status":null,"result":"{TRICKY}"}}"#
                ),
            ),
            (
                Cli::Codex,
                format!(
                    r#"{{"type":"item.completed","item":{{"id":"i0","type":"agent_message","text":"{TRICKY}"}}}}
{{"type":"item.completed","item":{{"id":"i1","type":"command_execution","command":"{TRICKY}","aggregated_output":"{TRICKY}","exit_code":1}}}}"#
                ),
                r#"{"type":"turn.failed","error":{"message":"turn aborted"}}"#.to_string(),
            ),
            (
                Cli::Agy,
                format!(
                    r#"{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"{TRICKY}"}}}}
{{"event":"step_update","step_update":{{"step_index":2,"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{{"parameters":{{"CommandLine":"{TRICKY}"}},"error":{{"type":"TOOL_ERROR","message":"{TRICKY}"}}}}}}}}"#
                ),
                format!(
                    r#"{{"event":"result","result":{{"status":"ERROR","response":"{TRICKY}","error":"The run was aborted"}}}}"#
                ),
            ),
        ];
        for (cli, activity, end) in runs {
            // With a final error event, and with the CLI stopping before it could send one.
            for stdout in [format!("{activity}\n{end}"), activity] {
                for (exit, expected) in [
                    ("exit 1", FailureKind::ToolOrTaskFailure),
                    ("kill -9 $$", FailureKind::CliCrash),
                ] {
                    let result = run_fake_cli(cli, &stdout, TRICKY, exit).await;
                    assert_eq!(
                        result.error_kind,
                        Some(expected),
                        "{cli:?} {exit}: {stdout}"
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn errors_the_run_recovered_from_are_forgotten() {
        let claude = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"API Error"}]},"parent_tool_use_id":null,"error":"rate_limit","api_error_status":429}
{"type":"assistant","message":{"content":[{"type":"text","text":"Back to work"}]},"parent_tool_use_id":null}
{"type":"assistant","message":{"content":[{"type":"text","text":"API Error"}]},"parent_tool_use_id":"subagent","error":"rate_limit","api_error_status":429}
{"type":"result","subtype":"error_max_turns","is_error":true}"#;
        let codex = r#"{"type":"error","message":"Reconnecting... last status: 429 Too Many Requests"}
{"type":"item.completed","item":{"id":"i0","type":"agent_message","text":"Back to work"}}"#;
        for (cli, stdout) in [(Cli::Claude, claude), (Cli::Codex, codex)] {
            let result = run_fake_cli(cli, stdout, "", "exit 1").await;
            assert_eq!(
                result.error_kind,
                Some(FailureKind::ToolOrTaskFailure),
                "{cli:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failure_without_any_message_names_the_exit_code() {
        let result = run_fake_cli(Cli::Claude, "", "", "exit 7").await;
        assert_eq!(result.error_kind, Some(FailureKind::ToolOrTaskFailure));
        assert_eq!(
            result.error_message.as_deref(),
            Some("CLI exited with code 7")
        );
    }

    #[test]
    fn agy_prompt_warns_that_denied_commands_end_the_run() {
        let args = args_of(&AntigravityAdapter::default().build_command(&test_request()));
        assert!(args[1].contains("Do not run shell commands"), "{args:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_with_cancel_wires_null_stdin() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat && printf 'eof-ok'"]);
        let (_tx, rx) = watch::channel(false);

        let (code, stdout, stderr, timed_out) = run_command_with_cancel(
            cmd,
            Duration::from_secs(5),
            rx,
            None,
            |_| {},
            |_| {},
            None,
            "sh",
        )
        .await
        .expect("command should run");

        assert!(!timed_out);
        assert_eq!(code, Some(0));
        assert_eq!(stdout.trim(), "eof-ok");
        assert!(stderr.is_empty(), "unexpected stderr: {stderr}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_with_cancel_terminates_process_group_on_signal() {
        let (tx, rx) = watch::channel(false);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        let handle = tokio::spawn(async move {
            run_command_with_cancel(
                cmd,
                Duration::from_secs(10),
                rx,
                None,
                |_| {},
                |_| {},
                None,
                "m",
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        tx.send(true).unwrap();
        let res = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!res.3); // not timeout
    }
}
