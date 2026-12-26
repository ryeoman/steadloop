use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steadloop_core::{
    AgentResult, AgentRole, BillingPolicy, EffortLevel, ExecutionId, ExecutionStatus, FailureKind,
    ProviderHealthRecord, ProviderId, ProviderState, Result, SteadloopError, TaskId,
};
use tokio::process::Command;
use tokio::sync::watch;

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
    pub log_path: Option<PathBuf>,
}

#[async_trait]
pub trait AgentProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    async fn detect(&self) -> bool;
    async fn health(&self) -> ProviderHealthRecord;
    async fn list_models(&self) -> Result<Vec<ModelInfo>>;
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
        "STEADLOOP_DELEGATION_DEPTH",
        (req.delegation_depth + 1).to_string(),
    );
    if !req.billing_policy.allow_api_fallback {
        // Strictly enforce subscription-only billing by stripping pay-per-token API keys.
        cmd.env_remove("ANTHROPIC_API_KEY");
        cmd.env_remove("OPENAI_API_KEY");
        cmd.env_remove("GEMINI_API_KEY");
        cmd.env_remove("GOOGLE_API_KEY");
    }
}

pub fn classify_cli_failure(exit_code: Option<i32>, combined_output: &str) -> FailureKind {
    let lower = combined_output.to_ascii_lowercase();
    if lower.contains("rate_limit")
        || lower.contains("rate limit")
        || lower.contains("429")
        || lower.contains("quota exceeded")
        || lower.contains("too many requests")
    {
        FailureKind::RateLimit
    } else if lower.contains("authentication_failed")
        || lower.contains("not logged in")
        || lower.contains("unauthorized")
        || lower.contains("please login")
        || lower.contains("auth required")
    {
        FailureKind::AuthError
    } else if lower.contains("billing_error")
        || lower.contains("insufficient_quota")
        || lower.contains("billing")
        || lower.contains("subscription")
    {
        FailureKind::BillingError
    } else if lower.contains("model_not_found")
        || lower.contains("unknown model")
        || lower.contains("model unavailable")
    {
        FailureKind::ModelUnavailable
    } else if lower.contains("context length") || lower.contains("context_exhausted") {
        FailureKind::ContextExhausted
    } else if lower.contains("econnreset")
        || lower.contains("etimedout")
        || lower.contains("network")
        || lower.contains("dns")
    {
        FailureKind::TransientNetwork
    } else if exit_code.is_none() {
        FailureKind::CliCrash
    } else {
        FailureKind::ToolOrTaskFailure
    }
}

async fn run_command_with_cancel(
    mut cmd: Command,
    timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    log_path: Option<&Path>,
) -> Result<(Option<i32>, String, String, bool)> {
    use std::io::Write;
    use tokio::io::{AsyncBufReadExt, BufReader};

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| SteadloopError::Provider(e.to_string()))?;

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
                    let _ = child.kill().await;
                    let stdout = out_task.await.unwrap_or_default();
                    let _ = err_task.await;
                    Ok((None, stdout, "execution timed out".to_string(), true))
                }
            }
        }
        _ = cancel_rx.changed() => {
            let _ = child.kill().await;
            let stdout = out_task.await.unwrap_or_default();
            let _ = err_task.await;
            Ok((None, stdout, "execution cancelled".to_string(), false))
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

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&req.worktree_path)
            .arg("-p")
            .arg(&req.prompt)
            .arg("--mcp-config")
            .arg(&empty_mcp)
            .arg("--strict-mcp-config");
        if let Some(ref model) = req.model {
            cmd.arg("--model").arg(model);
        }
        apply_billing_and_recursion_env(&mut cmd, &req);

        let (code, stdout, stderr, timed_out) =
            run_command_with_cancel(cmd, req.timeout, cancel_rx, req.log_path.as_deref()).await?;
        let _ = std::fs::remove_file(&empty_mcp);
        let duration_ms = started.elapsed().as_millis() as u64;

        if timed_out {
            return Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::TimedOut,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(FailureKind::Timeout),
                error_message: Some(stderr),
                usage_metadata: None,
                duration_ms,
            });
        }

        if code == Some(0) {
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::Succeeded,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: None,
                error_message: None,
                usage_metadata: None,
                duration_ms,
            })
        } else {
            let combined = format!("{stdout}\n{stderr}");
            let kind = classify_cli_failure(code, &combined);
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::Failed,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(kind),
                error_message: Some(stderr.trim().to_string()),
                usage_metadata: None,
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

#[async_trait]
impl AgentProvider for AntigravityAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Antigravity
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

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&req.worktree_path)
            .arg("-p")
            .arg(&req.prompt)
            .arg("--output-format")
            .arg("json")
            .arg("--disable-slash-commands")
            .arg("--effort")
            .arg(req.effort.as_str());
        if let Some(ref model) = req.model {
            cmd.arg("--model").arg(model);
        }
        apply_billing_and_recursion_env(&mut cmd, &req);

        let (code, stdout, stderr, timed_out) =
            run_command_with_cancel(cmd, req.timeout, cancel_rx, req.log_path.as_deref()).await?;
        let duration_ms = started.elapsed().as_millis() as u64;

        if timed_out {
            return Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::TimedOut,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(FailureKind::Timeout),
                error_message: Some(stderr),
                usage_metadata: None,
                duration_ms,
            });
        }

        if code == Some(0) {
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::Succeeded,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: None,
                error_message: None,
                usage_metadata: None,
                duration_ms,
            })
        } else {
            let combined = format!("{stdout}\n{stderr}");
            let kind = classify_cli_failure(code, &combined);
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::Failed,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(kind),
                error_message: Some(stderr.trim().to_string()),
                usage_metadata: None,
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

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&req.worktree_path)
            .arg("exec")
            .arg(&req.prompt);
        apply_billing_and_recursion_env(&mut cmd, &req);

        let (code, stdout, stderr, timed_out) =
            run_command_with_cancel(cmd, req.timeout, cancel_rx, req.log_path.as_deref()).await?;
        let duration_ms = started.elapsed().as_millis() as u64;

        if timed_out {
            return Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::TimedOut,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(FailureKind::Timeout),
                error_message: Some(stderr),
                usage_metadata: None,
                duration_ms,
            });
        }

        if code == Some(0) {
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::Succeeded,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: None,
                error_message: None,
                usage_metadata: None,
                duration_ms,
            })
        } else {
            let combined = format!("{stdout}\n{stderr}");
            let kind = classify_cli_failure(code, &combined);
            Ok(AgentResult {
                execution_id: req.execution_id,
                provider: self.id(),
                model: req.model.unwrap_or_else(|| "default".to_string()),
                status: ExecutionStatus::Failed,
                output: stdout,
                changed_files: vec![],
                test_results: None,
                error_kind: Some(kind),
                error_message: Some(stderr.trim().to_string()),
                usage_metadata: None,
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
        _cancel_rx: watch::Receiver<bool>,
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
                    files_to_write: vec![],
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

        match behavior {
            MockBehavior::Succeed {
                output,
                files_to_write,
            } => {
                let changed = write_files(&files_to_write, &req.worktree_path);
                Ok(AgentResult {
                    execution_id: req.execution_id,
                    provider: self.id.clone(),
                    model: req.model.unwrap_or_else(|| "mock-model".to_string()),
                    status: ExecutionStatus::Succeeded,
                    output,
                    changed_files: changed,
                    test_results: None,
                    error_kind: None,
                    error_message: None,
                    usage_metadata: None,
                    duration_ms: 10,
                })
            }
            MockBehavior::Fail {
                kind,
                message,
                files_to_write,
            } => {
                let changed = write_files(&files_to_write, &req.worktree_path);
                Ok(AgentResult {
                    execution_id: req.execution_id,
                    provider: self.id.clone(),
                    model: req.model.unwrap_or_else(|| "mock-model".to_string()),
                    status: ExecutionStatus::Failed,
                    output: String::new(),
                    changed_files: changed,
                    test_results: None,
                    error_kind: Some(kind),
                    error_message: Some(message),
                    usage_metadata: None,
                    duration_ms: 10,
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
    fn failure_classification_covers_rate_limit_auth_billing() {
        assert_eq!(
            classify_cli_failure(Some(1), "HTTP 429 rate_limit exceeded"),
            FailureKind::RateLimit
        );
        assert_eq!(
            classify_cli_failure(Some(1), "authentication_failed: please login"),
            FailureKind::AuthError
        );
        assert_eq!(
            classify_cli_failure(Some(1), "billing_error: insufficient_quota"),
            FailureKind::BillingError
        );
    }

    #[test]
    fn parses_agy_models_cli_output() {
        let sample = "Fetching available models...\ngemini-4-neon-high\tGemini Neon (High)\ngemini-helium-medium\tGemini Helium (Medium)\n";
        let models = parse_agy_models_output(sample, ProviderId::Antigravity);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-4-neon-high");
        assert_eq!(models[0].display_name, "Gemini Neon (High)");
        assert_eq!(models[1].id, "gemini-helium-medium");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_with_cancel_wires_null_stdin() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat && printf 'eof-ok'"]);
        let (_tx, rx) = watch::channel(false);

        let (code, stdout, stderr, timed_out) =
            run_command_with_cancel(cmd, Duration::from_secs(5), rx, None)
                .await
                .expect("command should run");

        assert!(!timed_out);
        assert_eq!(code, Some(0));
        assert_eq!(stdout.trim(), "eof-ok");
        assert!(stderr.is_empty(), "unexpected stderr: {stderr}");
    }
}
