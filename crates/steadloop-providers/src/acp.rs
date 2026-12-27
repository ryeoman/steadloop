//! Runs agents that the user added with a file, over the Agent Client Protocol (ACP): JSON-RPC
//! messages, one per line, on the agent's stdin and stdout.
//! See https://agentclientprotocol.com/protocol/v1/overview.

use crate::acp_permissions::{Access, ToolRequest, decide};
use crate::failure::{ReportedError, as_status};
use crate::{
    AgentProvider, ExecutionRequest, ModelInfo, ProviderStreamEvent, check_recursion_guard,
    describe_failure, emit_events, limit_reset, terminate_child, wait_for_cancel, which_exists,
};
use async_trait::async_trait;
use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use steadloop_core::{
    AgentBilling, AgentDefinition, AgentEventKind, AgentResult, ExecutionStatus, FailureKind,
    OutputStream, ProviderHealthRecord, ProviderId, ProviderState, Result, ShellCommands,
    SteadloopError, UsageMetadata, is_api_key_var, parse_test_output, truncate_utf8,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};

const PROTOCOL_VERSION: u64 = 1;
const AUTH_REQUIRED: i64 = -32000;
const METHOD_NOT_FOUND: i64 = -32601;
const MAX_PAYLOAD_BYTES: usize = 4000;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// Agents tend to start with `git status`, and some end the whole run when a command is refused.
const NO_SHELL_NOTE: &str = "\nTool limits for this run: shell commands are refused, and a refused \
    command may end the run before the work is done. Do not run shell commands, including `ls` \
    and `git`. List, read, create and edit files with your file tools instead.\n";

pub struct AcpAdapter {
    agent: AgentDefinition,
}

/// What `steadloop agents check` found out, without sending a prompt.
#[derive(Debug, Clone, Serialize)]
pub struct AgentCheck {
    pub installed: bool,
    pub signed_in: bool,
    pub agent_version: Option<String>,
    pub error: Option<String>,
}

impl AcpAdapter {
    pub fn new(agent: AgentDefinition) -> Self {
        Self { agent }
    }

    /// `depth` is how many Steadloop tasks deep the agent runs, itself included.
    fn build_command(&self, cwd: &Path, allow_api_fallback: bool, depth: u32) -> Command {
        let settings = &self.agent.settings;
        let mut cmd = Command::new(&settings.command);
        cmd.args(settings.launch_args()).current_dir(cwd);
        if !(allow_api_fallback && settings.billing == AgentBilling::Api) {
            for key in api_keys_in(std::env::vars_os().map(|(key, _)| key)) {
                cmd.env_remove(key);
            }
        }
        cmd.envs(settings.launch_env())
            .env(steadloop_core::DELEGATION_DEPTH_ENV, depth.to_string());
        cmd
    }

    /// Starts the agent and opens a session, which fails when the user isn't signed in. Uses no
    /// quota, because it sends no prompt.
    pub async fn check(&self) -> AgentCheck {
        let mut found = AgentCheck {
            installed: which_exists(&self.agent.settings.command),
            signed_in: false,
            agent_version: None,
            error: None,
        };
        if !found.installed {
            found.error = Some(self.not_found());
            return found;
        }
        let cwd = std::env::temp_dir().join(format!("steadloop-check-{}", uuid::Uuid::new_v4()));
        let opened = async {
            std::fs::create_dir_all(&cwd)?;
            let mut agent = AgentProcess::spawn(self.build_command(&cwd, false, 1))?;
            let mut turn = Turn::new(&self.agent, &cwd, None, String::new());
            turn.handshake_only = true;
            let end = tokio::time::timeout(CHECK_TIMEOUT, agent.drive(&mut turn, |_| {})).await;
            let stderr = agent.stop(Duration::from_secs(2)).await;
            found.agent_version = turn.agent_version.clone();
            match end {
                Err(_) => Err(SteadloopError::Provider(format!(
                    "no answer within {} seconds",
                    CHECK_TIMEOUT.as_secs()
                ))),
                Ok(End::Done) => Ok(()),
                Ok(End::Failed(e)) => Err(SteadloopError::Provider(e.message)),
                Ok(End::Exited) => Err(SteadloopError::Provider(format!(
                    "the agent stopped before it answered: {}",
                    stderr.trim()
                ))),
            }
        }
        .await;
        let _ = std::fs::remove_dir_all(&cwd);
        found.signed_in = opened.is_ok();
        found.error = opened.err().map(|e| e.to_string());
        found
    }

    fn not_found(&self) -> String {
        format!("{} not found in PATH", self.agent.settings.command)
    }
}

#[async_trait]
impl AgentProvider for AcpAdapter {
    fn id(&self) -> ProviderId {
        self.agent.id.clone()
    }

    fn can_run_commands(&self) -> bool {
        self.agent.settings.shell_commands == ShellCommands::Allow
    }

    async fn detect(&self) -> bool {
        which_exists(&self.agent.settings.command)
    }

    async fn health(&self) -> ProviderHealthRecord {
        let installed = self.detect().await;
        ProviderHealthRecord {
            state: if installed {
                ProviderState::Available
            } else {
                ProviderState::Unavailable
            },
            installed,
            authenticated: installed,
            last_error: (!installed).then(|| self.not_found()),
            last_checked_at: Some(Utc::now()),
            ..ProviderHealthRecord::unknown(self.id())
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![])
    }

    async fn execute(
        &self,
        req: ExecutionRequest,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult> {
        check_recursion_guard(&req)?;
        let started = Instant::now();
        let settings = &self.agent.settings;
        let model = req.model.clone().unwrap_or_else(|| "default".to_string());

        let cmd = self.build_command(
            &req.worktree_path,
            req.billing_policy.allow_api_fallback,
            req.delegation_depth + 1,
        );
        let mut agent = AgentProcess::spawn(cmd)?;
        agent.log_to(req.log_path.as_deref());
        agent.forward_stderr_to(req.event_tx.clone());
        emit_events(
            req.event_tx.as_ref(),
            vec![AgentEventKind::SessionStarted {
                model: model.clone(),
                provider_session_id: None,
                pid: agent.child.id(),
            }],
        );

        let prompt = match settings.shell_commands {
            ShellCommands::Deny => format!("{}{NO_SHELL_NOTE}", req.prompt),
            ShellCommands::Allow => req.prompt.clone(),
        };
        let mut turn = Turn::new(&self.agent, &req.worktree_path, req.model.clone(), prompt);
        let silence_limit = Duration::from_secs(settings.silence_limit_secs);

        let stopped = {
            let events = req.event_tx.clone();
            let activity = watch::Sender::new((Instant::now(), false));
            let mut activity_rx = activity.subscribe();
            let drive = agent.drive(&mut turn, |step| {
                activity.send_modify(|(last, tool_running)| {
                    if step.progress {
                        *last = Instant::now();
                    }
                    *tool_running = step.tool_running;
                });
                emit_events(events.as_ref(), step.events);
            });
            let silence = async {
                loop {
                    let (last, tool_running) = *activity_rx.borrow_and_update();
                    let left = silence_limit.saturating_sub(last.elapsed());
                    if tool_running {
                        // Ends with an error when the turn ends, which `select!` sees first.
                        if activity_rx.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    } else if left.is_zero() {
                        return;
                    } else {
                        let _ = tokio::time::timeout(left, activity_rx.changed()).await;
                    }
                }
            };
            tokio::select! {
                biased;
                true = wait_for_cancel(&mut cancel_rx) => Stop::Cancelled,
                end = drive => Stop::Ended(end),
                () = silence => Stop::Silent,
                () = tokio::time::sleep(req.timeout.saturating_sub(started.elapsed())) => {
                    Stop::TimedOut
                }
            }
        };

        let exit_code = match stopped {
            Stop::Ended(End::Exited) => agent.exit_code(Duration::from_secs(1)).await,
            _ => None,
        };
        if matches!(stopped, Stop::Cancelled) {
            agent.cancel(turn.session_id.as_deref()).await;
        }
        let stderr = agent.stop(Duration::from_secs(req.cancel_grace_secs)).await;

        let outcome = turn.outcome(stopped, exit_code, &stderr, settings.silence_limit_secs);
        let limit_resets_at = outcome
            .error_kind
            .and_then(|kind| limit_reset(kind, None, outcome.message.as_deref().unwrap_or("")));
        Ok(AgentResult {
            execution_id: req.execution_id,
            provider: self.id(),
            model,
            status: outcome.status,
            output: if turn.final_text.is_empty() {
                outcome.message.clone().unwrap_or_default()
            } else {
                turn.final_text
            },
            changed_files: vec![],
            test_results: None,
            error_kind: outcome.error_kind,
            error_message: outcome.message,
            limit_resets_at,
            usage_metadata: turn.usage,
            provider_session_id: turn.session_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }
}

/// Why a run stopped.
enum Stop {
    Ended(End),
    Silent,
    TimedOut,
    Cancelled,
}

/// How the conversation with the agent ended.
enum End {
    Done,
    Failed(ReportedError),
    /// The agent closed its output without answering.
    Exited,
}

struct AgentProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    stderr: tokio::task::JoinHandle<String>,
    stderr_events: watch::Sender<Option<mpsc::UnboundedSender<ProviderStreamEvent>>>,
    log: Option<std::fs::File>,
}

impl AgentProcess {
    fn spawn(mut cmd: Command) -> Result<Self> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
        let mut lines = BufReader::new(child.stderr.take().expect("stderr is piped")).lines();
        let stderr_events = watch::Sender::new(None);
        let events: watch::Receiver<Option<mpsc::UnboundedSender<ProviderStreamEvent>>> =
            stderr_events.subscribe();
        let stderr = tokio::spawn(async move {
            let mut all = String::new();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    emit_events(
                        events.borrow().as_ref(),
                        vec![AgentEventKind::RawLine {
                            stream: OutputStream::Stderr,
                            text: line.clone(),
                        }],
                    );
                }
                all.push_str(&line);
                all.push('\n');
            }
            all
        });
        Ok(Self {
            child,
            stdin,
            stdout,
            stderr,
            stderr_events,
            log: None,
        })
    }

    fn forward_stderr_to(&self, tx: Option<mpsc::UnboundedSender<ProviderStreamEvent>>) {
        self.stderr_events.send_replace(tx);
    }

    fn log_to(&mut self, path: Option<&Path>) {
        let Some(path) = path else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        self.log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok();
    }

    async fn send(&mut self, message: &Value) -> std::io::Result<()> {
        self.stdin
            .write_all(format!("{message}\n").as_bytes())
            .await?;
        self.stdin.flush().await
    }

    /// Talks to the agent until the turn ends. `on_step` sees every line that the agent sends.
    async fn drive(&mut self, turn: &mut Turn, mut on_step: impl FnMut(Step)) -> End {
        let mut outgoing = vec![turn.first_message()];
        loop {
            for message in outgoing.drain(..) {
                if self.send(&message).await.is_err() {
                    return End::Exited;
                }
            }
            let Ok(Some(line)) = self.stdout.next_line().await else {
                return End::Exited;
            };
            if let Some(log) = &mut self.log {
                let _ = writeln!(log, "{line}");
            }
            let mut step = turn.handle_line(&line);
            outgoing.append(&mut step.replies);
            let end = step.end.take();
            on_step(step);
            if let Some(end) = end {
                return end;
            }
        }
    }

    async fn cancel(&mut self, session_id: Option<&str>) {
        if let Some(id) = session_id {
            let message = notification("session/cancel", json!({ "sessionId": id }));
            let _ = tokio::time::timeout(Duration::from_secs(1), self.send(&message)).await;
        }
    }

    async fn exit_code(&mut self, wait: Duration) -> Option<i32> {
        tokio::time::timeout(wait, self.child.wait())
            .await
            .ok()?
            .ok()?
            .code()
    }

    /// Ends the agent and everything it started, and returns what it wrote to stderr.
    async fn stop(mut self, grace: Duration) -> String {
        terminate_child(&mut self.child, grace).await;
        tokio::time::timeout(Duration::from_secs(1), self.stderr)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default()
    }
}

fn api_keys_in(names: impl Iterator<Item = OsString>) -> impl Iterator<Item = OsString> {
    names.filter(|name| name.to_str().is_some_and(is_api_key_var))
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// What one line from the agent led to.
#[derive(Default)]
struct Step {
    events: Vec<AgentEventKind>,
    replies: Vec<Value>,
    end: Option<End>,
    /// The agent is getting somewhere. Copilot repeats its token count while it retries at a usage
    /// limit, so not every message counts.
    progress: bool,
    tool_running: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Initialize,
    NewSession,
    SetModel,
    Prompt,
}

#[derive(Default)]
struct ToolCall {
    request: ToolRequest,
    name: Option<String>,
    output: Option<String>,
    announced: bool,
    finished: bool,
}

/// One prompt and everything that leads up to it. Holds no I/O, so tests can feed it lines.
struct Turn {
    worktree: PathBuf,
    shell_commands: ShellCommands,
    model: Option<String>,
    prompt: String,
    handshake_only: bool,
    waiting: Waiting,
    next_id: u64,
    session_id: Option<String>,
    agent_version: Option<String>,
    tools: HashMap<String, ToolCall>,
    final_text: String,
    usage: Option<UsageMetadata>,
    cost_usd: Option<f64>,
    agent_started: bool,
    message_id: Option<String>,
    /// The next piece of text starts a new message.
    text_break: bool,
    /// The agent's last action, if it was refused.
    refused: Option<String>,
}

struct Outcome {
    status: ExecutionStatus,
    error_kind: Option<FailureKind>,
    message: Option<String>,
}

impl Turn {
    fn new(
        agent: &AgentDefinition,
        worktree: &Path,
        model: Option<String>,
        prompt: String,
    ) -> Self {
        Self {
            worktree: worktree.to_path_buf(),
            shell_commands: agent.settings.shell_commands,
            model,
            prompt,
            handshake_only: false,
            waiting: Waiting::Initialize,
            next_id: 0,
            session_id: None,
            agent_version: None,
            tools: HashMap::new(),
            final_text: String::new(),
            usage: None,
            cost_usd: None,
            agent_started: false,
            message_id: None,
            text_break: false,
            refused: None,
        }
    }

    fn first_message(&self) -> Value {
        request(
            self.next_id,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {},
                "clientInfo": {
                    "name": "steadloop",
                    "title": "Steadloop",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            }),
        )
    }

    fn ask(&mut self, waiting: Waiting, method: &str, params: Value) -> Value {
        self.next_id += 1;
        self.waiting = waiting;
        request(self.next_id, method, params)
    }

    fn handle_line(&mut self, line: &str) -> Step {
        let mut step = Step::default();
        match serde_json::from_str::<Value>(line) {
            Ok(msg) if msg.is_object() => {
                match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
                    (Some(method), Some(id)) => {
                        step.progress = true;
                        self.handle_request(method, id, &msg, &mut step);
                    }
                    (Some("session/update"), None) => {
                        if let Some(update) = msg.pointer("/params/update") {
                            self.handle_update(update, &mut step);
                        }
                    }
                    (Some(_), None) => {}
                    (None, id) if id.and_then(Value::as_u64) == Some(self.next_id) => {
                        step.progress = true;
                        self.handle_response(&msg, &mut step);
                    }
                    (None, _) => {}
                }
            }
            _ if line.trim().is_empty() => {}
            _ => step.events.push(AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }),
        }
        step.tool_running = self.tools.values().any(|t| !t.finished);
        step
    }

    fn handle_response(&mut self, msg: &Value, step: &mut Step) {
        if let Some(error) = msg.get("error") {
            step.end = Some(End::Failed(reported_error(error)));
            return;
        }
        let empty = json!({});
        let result = msg.get("result").unwrap_or(&empty);
        match self.waiting {
            Waiting::Initialize => {
                let version = result.get("protocolVersion").and_then(Value::as_u64);
                if version != Some(PROTOCOL_VERSION) {
                    step.end = Some(End::Failed(ReportedError {
                        message: format!(
                            "the agent speaks version {} of the Agent Client Protocol, but \
                             Steadloop needs version {PROTOCOL_VERSION}",
                            version.map_or("an unknown".to_string(), |v| v.to_string())
                        ),
                        ..Default::default()
                    }));
                    return;
                }
                self.agent_version = text_at(result, "/agentInfo/version");
                let params = json!({ "cwd": self.worktree, "mcpServers": [] });
                step.replies
                    .push(self.ask(Waiting::NewSession, "session/new", params));
            }
            Waiting::NewSession => {
                self.session_id = text_at(result, "/sessionId");
                step.events.push(AgentEventKind::SessionStarted {
                    model: self.model.clone().unwrap_or_else(|| "default".to_string()),
                    provider_session_id: self.session_id.clone(),
                    pid: None,
                });
                if self.handshake_only {
                    step.end = Some(End::Done);
                    return;
                }
                match self.model.clone() {
                    None => step.replies.push(self.ask_prompt()),
                    Some(model) => match model_option(result, &model) {
                        Ok(config_id) => {
                            let params = json!({
                                "sessionId": self.session_id,
                                "configId": config_id,
                                "value": model,
                            });
                            step.replies.push(self.ask(
                                Waiting::SetModel,
                                "session/set_config_option",
                                params,
                            ));
                        }
                        Err(message) => {
                            step.end = Some(End::Failed(ReportedError {
                                code: Some("model_not_found".to_string()),
                                message,
                                ..Default::default()
                            }));
                        }
                    },
                }
            }
            Waiting::SetModel => step.replies.push(self.ask_prompt()),
            Waiting::Prompt => {
                let usage = result.get("usage");
                let tokens = |key: &str| usage?.get(key)?.as_u64().filter(|n| *n > 0);
                let (input_tokens, output_tokens) = (tokens("inputTokens"), tokens("outputTokens"));
                if input_tokens.is_some() || output_tokens.is_some() || self.cost_usd.is_some() {
                    self.usage = Some(UsageMetadata {
                        input_tokens,
                        output_tokens,
                        cost_usd: self.cost_usd,
                        notes: None,
                    });
                    step.events.push(AgentEventKind::UsageUpdated {
                        input_tokens,
                        output_tokens,
                        cost_usd: self.cost_usd,
                    });
                }
                let reason = text_at(result, "/stopReason").unwrap_or_default();
                step.end = Some(match reason.as_str() {
                    "end_turn" => End::Done,
                    "max_tokens" => End::Failed(ReportedError {
                        code: Some("prompt_too_long".to_string()),
                        message: "the agent reached its token limit".to_string(),
                        ..Default::default()
                    }),
                    other => End::Failed(ReportedError {
                        // Not a problem with the agent's account, so match on nothing else.
                        code: Some("error_stop_reason".to_string()),
                        message: format!("the agent stopped early ({other})"),
                        ..Default::default()
                    }),
                });
            }
        }
    }

    fn ask_prompt(&mut self) -> Value {
        let params = json!({
            "sessionId": self.session_id,
            "prompt": [{ "type": "text", "text": self.prompt }],
        });
        self.ask(Waiting::Prompt, "session/prompt", params)
    }

    fn handle_request(&mut self, method: &str, id: &Value, msg: &Value, step: &mut Step) {
        if method != "session/request_permission" {
            step.replies.push(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": METHOD_NOT_FOUND,
                    "message": format!("Steadloop does not support {method}"),
                },
            }));
            return;
        }
        let empty = json!({});
        let call = msg.pointer("/params/toolCall").unwrap_or(&empty);
        let call_id = text_at(call, "/toolCallId").unwrap_or_default();
        let asked = ToolRequest::from_json(call);
        let tool = self.tools.entry(call_id.clone()).or_default();
        // The question may name less than the call it is about, or something else, so both count.
        let access = decide(
            &[&tool.request, &asked],
            &self.worktree,
            self.shell_commands,
        );
        tool.request.merge(asked);
        let title = tool.request.describe();
        Self::announce(&call_id, tool, step);

        // Never "always": the agent decides what that covers and how long it lasts.
        let kinds: &[&str] = match access {
            Access::Allow => &["allow_once"],
            Access::Refuse => &["reject_once", "reject_always"],
        };
        let options = msg.pointer("/params/options").and_then(Value::as_array);
        let chosen = kinds.iter().find_map(|kind| {
            options?
                .iter()
                .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))?
                .get("optionId")
        });
        let outcome = match chosen {
            Some(option) => json!({ "outcome": "selected", "optionId": option }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.refused = (access == Access::Refuse || chosen.is_none()).then_some(title);
        step.replies
            .push(json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }));
    }

    fn handle_update(&mut self, update: &Value, step: &mut Step) {
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        match kind.unwrap_or("") {
            chunk @ ("agent_message_chunk" | "agent_thought_chunk") => {
                let mut text = text_at(update, "/content/text").unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                let is_thinking = chunk == "agent_thought_chunk";
                self.agent_started = true;
                step.progress = true;
                if is_thinking {
                    self.text_break = true;
                } else {
                    let message_id = text_at(update, "/messageId");
                    let new_message = self.text_break || message_id != self.message_id;
                    // Progress notes are only found at the start of a line.
                    if new_message
                        && !self.final_text.is_empty()
                        && !self.final_text.ends_with('\n')
                    {
                        text.insert(0, '\n');
                    }
                    self.text_break = false;
                    self.message_id = message_id;
                    self.final_text.push_str(&text);
                }
                step.events
                    .push(AgentEventKind::AssistantDelta { text, is_thinking });
            }
            "tool_call" | "tool_call_update" => self.handle_tool_update(update, step),
            "usage_update" => {
                self.cost_usd = update
                    .pointer("/cost/amount")
                    .and_then(Value::as_f64)
                    .filter(|_| text_at(update, "/cost/currency").as_deref() == Some("USD"))
                    .filter(|cost| *cost > 0.0)
                    .or(self.cost_usd);
            }
            _ => {}
        }
    }

    fn handle_tool_update(&mut self, update: &Value, step: &mut Step) {
        self.agent_started = true;
        self.text_break = true;
        step.progress = true;
        let call_id = text_at(update, "/toolCallId").unwrap_or_default();
        if !self.tools.contains_key(&call_id) {
            self.refused = None;
        }
        let tool = self.tools.entry(call_id.clone()).or_default();
        tool.request.merge(ToolRequest::from_json(update));
        tool.name = text_at(update, "/name").or(tool.name.take());
        tool.output = tool_output(update).or(tool.output.take());

        let status = text_at(update, "/status").unwrap_or_default();
        let ended = matches!(status.as_str(), "completed" | "failed");
        // The first message about a call often comes before its input is known.
        if ended || status == "in_progress" {
            Self::announce(&call_id, tool, step);
        }
        if ended && !tool.finished {
            tool.finished = true;
            let output = tool.output.as_deref().unwrap_or("");
            step.events.push(AgentEventKind::ToolCallFinished {
                call_id: Some(call_id),
                tool_name: tool.label(),
                ok: status == "completed" && !exited_with_error(update),
                output_summary: truncate_utf8(output, 300),
                duration_ms: None,
                test_results: parse_test_output(output),
            });
        }
    }

    fn announce(call_id: &str, tool: &mut ToolCall, step: &mut Step) {
        if tool.announced {
            return;
        }
        tool.announced = true;
        let request = &tool.request;
        step.events.push(AgentEventKind::ToolCallStarted {
            call_id: Some(call_id.to_string()),
            tool_name: tool.label(),
            input_summary: truncate_utf8(&request.describe(), 240),
            command: request
                .shell_command()
                .map(|c| truncate_utf8(&c, MAX_PAYLOAD_BYTES)),
            file_path: match request.paths.as_slice() {
                [path] => Some(truncate_utf8(path, 512)),
                _ => None,
            },
            old_text: None,
            new_text: None,
            input_json: request
                .input
                .as_ref()
                .and_then(|v| serde_json::to_string_pretty(v).ok())
                .map(|s| truncate_utf8(&s, MAX_PAYLOAD_BYTES)),
        });
    }

    fn outcome(
        &self,
        stopped: Stop,
        exit_code: Option<i32>,
        stderr: &str,
        silence_limit_secs: u64,
    ) -> Outcome {
        let timed_out = |message: String| Outcome {
            status: ExecutionStatus::TimedOut,
            error_kind: Some(FailureKind::Timeout),
            message: Some(message),
        };
        let failed = |(kind, message): (FailureKind, String)| Outcome {
            status: ExecutionStatus::Failed,
            error_kind: Some(kind),
            message: Some(message),
        };
        match stopped {
            Stop::Ended(End::Done) => Outcome {
                status: ExecutionStatus::Succeeded,
                error_kind: None,
                // Still goes to review, but with a warning.
                message: self.refused.as_ref().map(|title| {
                    format!("the agent's last action, \"{title}\", was refused, so the work may be unfinished")
                }),
            },
            Stop::Ended(End::Failed(error)) => failed(describe_failure(
                Some(1),
                Some(&error),
                self.agent_started,
                stderr,
            )),
            Stop::Ended(End::Exited) => {
                let (kind, message) =
                    describe_failure(exit_code, None, self.agent_started, stderr);
                failed((
                    match kind {
                        FailureKind::ToolOrTaskFailure => FailureKind::CliCrash,
                        kind => kind,
                    },
                    format!("the agent stopped before it finished: {message}"),
                ))
            }
            Stop::Silent => timed_out(format!(
                "the agent sent nothing for {silence_limit_secs} seconds; it may be waiting for a usage limit to reset"
            )),
            Stop::TimedOut => timed_out("execution timed out".to_string()),
            Stop::Cancelled => failed((
                FailureKind::CliCrash,
                "execution cancelled".to_string(),
            )),
        }
    }
}

impl ToolCall {
    /// Progress tracking recognizes edits by the word "edit".
    fn label(&self) -> String {
        let kind = match self.request.kind.as_deref() {
            Some("edit" | "delete" | "move") => "edit",
            Some(kind) => kind,
            None => "tool",
        };
        match &self.name {
            Some(name) if kind != "edit" => name.clone(),
            _ => kind.to_string(),
        }
    }
}

fn text_at(value: &Value, pointer: &str) -> Option<String> {
    value.pointer(pointer)?.as_str().map(str::to_string)
}

/// Finds the setting that picks the model, and checks that it offers `model`.
fn model_option(session: &Value, model: &str) -> std::result::Result<String, String> {
    let option = session
        .get("configOptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        .ok_or("the agent does not let Steadloop choose a model")?;
    // Options may be grouped, with the values one level down.
    let offers = |options: &Value| {
        options
            .as_array()
            .into_iter()
            .flatten()
            .any(|o| o.get("value").and_then(Value::as_str) == Some(model))
    };
    let options = option.get("options").unwrap_or(&Value::Null);
    let grouped = options
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("options"))
        .any(offers);
    if !offers(options) && !grouped {
        return Err(format!("the agent does not offer the model \"{model}\""));
    }
    text_at(option, "/id").ok_or_else(|| "the agent's model setting has no id".to_string())
}

/// The agent's own report of why a request failed.
fn reported_error(error: &Value) -> ReportedError {
    let mut message = text_at(error, "/message").unwrap_or_default();
    for detail in ["/data", "/data/message", "/data/details"] {
        if let Some(detail) = text_at(error, detail)
            && !message.contains(&detail)
        {
            message = format!("{message}: {detail}");
        }
    }
    let code = error.get("code").and_then(Value::as_i64);
    let mut reported = ReportedError {
        http_status: error
            .get("code")
            .and_then(as_status)
            .or_else(|| error.pointer("/data/status").and_then(as_status)),
        message,
        code: None,
    };
    // Some agents use the sign-in code for other errors too, so what the text says wins.
    if code == Some(AUTH_REQUIRED) && reported.kind().is_none() {
        reported.code = Some("authentication_failed".to_string());
    }
    reported
}

fn tool_output(update: &Value) -> Option<String> {
    let blocks = update.get("content").and_then(Value::as_array);
    let text: Vec<&str> = blocks
        .into_iter()
        .flatten()
        .filter_map(|b| b.pointer("/content/text")?.as_str())
        .collect();
    if !text.is_empty() {
        return Some(text.join("\n"));
    }
    let raw = update.get("rawOutput")?;
    raw.as_str()
        .or_else(|| raw.get("output")?.as_str())
        .map(str::to_string)
}

/// Agents report a command that ran as completed, whatever its exit code was.
fn exited_with_error(update: &Value) -> bool {
    ["/exitCode", "/exit_code", "/metadata/exit"]
        .iter()
        .any(|key| {
            update
                .pointer(&format!("/rawOutput{key}"))
                .and_then(Value::as_i64)
                .is_some_and(|code| code != 0)
        })
}

#[cfg(test)]
#[path = "acp_tests.rs"]
mod tests;
