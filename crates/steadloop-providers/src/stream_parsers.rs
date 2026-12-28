use crate::failure::{ReportedError, as_status};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use steadloop_core::{
    AgentEventKind, OutputStream, SessionPhase, TestSummary, UsageMetadata, parse_test_output,
    truncate_utf8,
};

const MAX_TOOL_PAYLOAD_BYTES: usize = 4000;

/// True for events that carry the agent's own text or tool calls.
fn has_agent_activity(events: &[AgentEventKind]) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            AgentEventKind::AssistantDelta { .. }
                | AgentEventKind::AssistantMessage { .. }
                | AgentEventKind::ToolCallStarted { .. }
        )
    })
}

fn summarize_value(val: &Value) -> String {
    match val {
        Value::String(s) => truncate_utf8(s, 240),
        Value::Object(map) => {
            if map.is_empty() {
                return String::new();
            }
            if let Some(cmd) = map.get("command").and_then(|v| v.as_str()) {
                return truncate_utf8(cmd, 240);
            }
            if let Some(path) = map
                .get("file_path")
                .or_else(|| map.get("path"))
                .or_else(|| map.get("target_file"))
                .and_then(|v| v.as_str())
            {
                return truncate_utf8(path, 240);
            }
            if let Some(pat) = map.get("pattern").and_then(|v| v.as_str()) {
                return truncate_utf8(pat, 240);
            }
            truncate_utf8(&val.to_string(), 240)
        }
        _ => truncate_utf8(&val.to_string(), 240),
    }
}

/// Finds test totals in a tool's full output: a string, or text blocks as Claude may send it.
fn test_results_in(output: Option<&Value>) -> Option<TestSummary> {
    match output? {
        Value::String(s) => parse_test_output(s),
        Value::Array(blocks) => {
            let text: Vec<&str> = blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect();
            parse_test_output(&text.join("\n"))
        }
        _ => None,
    }
}

/// Codex reports which files an edit touches, but not the text that changed.
fn codex_file_change_started(call_id: Option<String>, item: &Value) -> AgentEventKind {
    let changes: Vec<(&str, &str)> = item
        .get("changes")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let path = c.get("path")?.as_str()?;
            Some((c.get("kind").and_then(|v| v.as_str())?, path))
        })
        .collect();
    let summary: Vec<String> = changes
        .iter()
        .map(|(kind, path)| format!("{kind} {path}"))
        .collect();
    AgentEventKind::ToolCallStarted {
        call_id,
        tool_name: "file_change".to_string(),
        input_summary: truncate_utf8(&summary.join(", "), 240),
        command: None,
        file_path: match changes.as_slice() {
            [(_, path)] => Some(truncate_utf8(path, 512)),
            _ => None,
        },
        old_text: None,
        new_text: None,
        input_json: item
            .get("changes")
            .and_then(|v| serde_json::to_string_pretty(v).ok())
            .map(|s| truncate_utf8(&s, MAX_TOOL_PAYLOAD_BYTES)),
    }
}

fn build_tool_started(
    call_id: Option<String>,
    tool_name: String,
    input: Option<&Value>,
) -> AgentEventKind {
    let command = input
        .and_then(|v| v.get("command"))
        .and_then(|v| v.as_str())
        .map(|s| truncate_utf8(s, MAX_TOOL_PAYLOAD_BYTES));

    let file_path = input
        .and_then(|v| {
            v.get("file_path")
                .or_else(|| v.get("path"))
                .or_else(|| v.get("target_file"))
        })
        .and_then(|v| v.as_str())
        .map(|s| truncate_utf8(s, 512));

    let old_text = input
        .and_then(|v| v.get("old_string").or_else(|| v.get("old_text")))
        .and_then(|v| v.as_str())
        .map(|s| truncate_utf8(s, MAX_TOOL_PAYLOAD_BYTES));

    let new_text = input
        .and_then(|v| {
            v.get("new_string")
                .or_else(|| v.get("new_text"))
                .or_else(|| v.get("content"))
        })
        .and_then(|v| v.as_str())
        .map(|s| truncate_utf8(s, MAX_TOOL_PAYLOAD_BYTES));

    let input_json = input.and_then(|v| {
        if v.as_object().is_some_and(|m| m.is_empty()) || v.is_null() {
            None
        } else {
            serde_json::to_string_pretty(v)
                .ok()
                .map(|s| truncate_utf8(&s, MAX_TOOL_PAYLOAD_BYTES))
        }
    });

    let input_summary = if let Some(ref cmd) = command {
        truncate_utf8(cmd, 240)
    } else if let Some(ref path) = file_path {
        if old_text.is_some() || new_text.is_some() {
            let added = new_text.as_deref().map(|s| s.lines().count()).unwrap_or(0);
            let removed = old_text.as_deref().map(|s| s.lines().count()).unwrap_or(0);
            truncate_utf8(&format!("{path} (+{added}/-{removed})"), 240)
        } else {
            truncate_utf8(path, 240)
        }
    } else if let Some(pat) = input
        .and_then(|v| v.get("pattern"))
        .and_then(|v| v.as_str())
    {
        truncate_utf8(pat, 240)
    } else {
        input.map(summarize_value).unwrap_or_default()
    };

    AgentEventKind::ToolCallStarted {
        call_id,
        tool_name,
        input_summary,
        command,
        file_path,
        old_text,
        new_text,
        input_json,
    }
}

struct PendingTool {
    call_id: Option<String>,
    tool_name: String,
    initial_input: Option<Value>,
    json_buf: String,
}

/// Pure, infallible NDJSON parser for `claude -p --output-format stream-json --verbose --include-partial-messages`.
#[derive(Default)]
pub struct ClaudeStreamParser {
    pub session_id: Option<String>,
    pub final_text: String,
    pub usage: Option<UsageMetadata>,
    /// Error the CLI reported for this run. Never holds text written by the agent.
    pub reported_error: Option<ReportedError>,
    /// When the subscription limit that refused the last request ends.
    pub limit_resets_at: Option<DateTime<Utc>>,
    /// The agent has replied or called a tool.
    pub agent_started: bool,
    saw_stream_deltas: bool,
    active_tools: HashMap<String, String>,
    emitted_tool_ids: HashSet<String>,
    pending_stream_tools: HashMap<usize, PendingTool>,
}

impl ClaudeStreamParser {
    pub fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let events = self.parse_event_line(line);
        self.agent_started |= has_agent_activity(&events);
        events
    }

    fn parse_event_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return vec![];
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }];
        };

        if let Some(sid) = val.get("session_id").and_then(|v| v.as_str()) {
            self.session_id = Some(sid.to_string());
        }

        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "rate_limit_event" {
            self.track_rate_limit(&val);
        }
        match kind {
            "system" => {
                let subtype = val.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
                if subtype == "init" {
                    let model = val
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("claude")
                        .to_string();
                    return vec![AgentEventKind::SessionStarted {
                        model,
                        provider_session_id: self.session_id.clone(),
                        pid: None,
                    }];
                }
                vec![]
            }
            "stream_event" => self.parse_stream_event(&val),
            "assistant" => self.parse_assistant_message(&val),
            "user" => self.parse_user_tool_results(&val),
            "result" => self.parse_result(&val),
            _ => vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }],
        }
    }

    fn parse_stream_event(&mut self, val: &Value) -> Vec<AgentEventKind> {
        let Some(ev) = val.get("event") else {
            return vec![];
        };
        let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ev_type {
            "content_block_start" => {
                let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let Some(block) = ev.get("content_block") else {
                    return vec![];
                };
                let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if btype == "tool_use" {
                    let call_id = block.get("id").and_then(|v| v.as_str()).map(str::to_string);
                    let tool_name = block
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    if let Some(ref cid) = call_id {
                        self.active_tools.insert(cid.clone(), tool_name.clone());
                    }
                    let initial_input = block.get("input").cloned();
                    self.pending_stream_tools.insert(
                        idx,
                        PendingTool {
                            call_id,
                            tool_name: tool_name.clone(),
                            initial_input,
                            json_buf: String::new(),
                        },
                    );
                    return vec![AgentEventKind::PhaseChanged {
                        phase: SessionPhase::CallingTool,
                        summary: format!("Preparing {tool_name}…"),
                    }];
                } else if btype == "thinking" {
                    return vec![AgentEventKind::PhaseChanged {
                        phase: SessionPhase::Thinking,
                        summary: "Reasoning…".to_string(),
                    }];
                }
                vec![]
            }
            "content_block_delta" => {
                let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let Some(delta) = ev.get("delta") else {
                    return vec![];
                };
                let dtype = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match dtype {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str())
                            && !text.is_empty()
                        {
                            self.saw_stream_deltas = true;
                            self.final_text.push_str(text);
                            return vec![AgentEventKind::AssistantDelta {
                                text: text.to_string(),
                                is_thinking: false,
                            }];
                        }
                        vec![]
                    }
                    "thinking_delta" => {
                        if let Some(text) = delta.get("thinking").and_then(|v| v.as_str())
                            && !text.is_empty()
                        {
                            self.saw_stream_deltas = true;
                            return vec![AgentEventKind::AssistantDelta {
                                text: text.to_string(),
                                is_thinking: true,
                            }];
                        }
                        vec![]
                    }
                    "input_json_delta" => {
                        if let Some(partial) = delta.get("partial_json").and_then(|v| v.as_str())
                            && let Some(pending) = self.pending_stream_tools.get_mut(&idx)
                        {
                            pending.json_buf.push_str(partial);
                        }
                        vec![]
                    }
                    _ => vec![],
                }
            }
            "content_block_stop" => {
                let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if let Some(pending) = self.pending_stream_tools.remove(&idx) {
                    let parsed_input = if !pending.json_buf.trim().is_empty() {
                        serde_json::from_str::<Value>(&pending.json_buf).ok()
                    } else {
                        pending.initial_input
                    };
                    // The full assistant message can arrive before this event.
                    if let Some(ref cid) = pending.call_id
                        && !self.emitted_tool_ids.insert(cid.clone())
                    {
                        return vec![];
                    }
                    return vec![build_tool_started(
                        pending.call_id,
                        pending.tool_name,
                        parsed_input.as_ref(),
                    )];
                }
                vec![]
            }
            _ => vec![],
        }
    }

    /// Claude also sends this event while requests are allowed, with the end of the current window.
    fn track_rate_limit(&mut self, val: &Value) {
        let info = val.get("rate_limit_info");
        let field = |key: &str| info.and_then(|i| i.get(key));
        let rejected = field("status").and_then(|v| v.as_str()) == Some("rejected");
        self.limit_resets_at = field("resetsAt")
            .and_then(|v| v.as_i64())
            .filter(|_| rejected)
            .and_then(|secs| DateTime::from_timestamp(secs, 0));
    }

    /// Claude delivers API errors as an assistant message with a top-level `error` category. A
    /// later regular message means the run recovered. Subagent errors go back to the main agent.
    fn track_api_error(&mut self, val: &Value) {
        if val.get("parent_tool_use_id").is_some_and(|v| !v.is_null()) {
            return;
        }
        self.reported_error = val
            .get("error")
            .and_then(|v| v.as_str())
            .map(|code| ReportedError {
                code: Some(code.to_string()),
                http_status: val.get("api_error_status").and_then(as_status),
                message: val
                    .pointer("/message/content/0/text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
    }

    /// `result` can hold the agent's last reply, so its text only counts as an error message when
    /// the event carries an API status.
    fn track_result_error(&mut self, val: &Value) {
        if val.get("is_error").and_then(|v| v.as_bool()) != Some(true) {
            self.reported_error = None;
            return;
        }
        let text = |key: &str| val.get(key).and_then(|v| v.as_str());
        let http_status = val.get("api_error_status").and_then(as_status);
        let error = self.reported_error.get_or_insert_with(|| ReportedError {
            code: text("subtype")
                .filter(|s| *s != "success")
                .map(str::to_string),
            http_status,
            message: match http_status {
                Some(_) => text("result").unwrap_or("").to_string(),
                None => String::new(),
            },
        });
        if text("terminal_reason") == Some("prompt_too_long") {
            error.code = Some("prompt_too_long".to_string());
        }
    }

    fn parse_assistant_message(&mut self, val: &Value) -> Vec<AgentEventKind> {
        self.track_api_error(val);
        let Some(content) = val
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        else {
            return vec![];
        };
        let mut out = Vec::new();
        for block in content {
            let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match btype {
                "tool_use" => {
                    let call_id = block.get("id").and_then(|v| v.as_str()).map(str::to_string);
                    let already_emitted = call_id
                        .as_ref()
                        .is_some_and(|id| self.emitted_tool_ids.contains(id));
                    if !already_emitted {
                        let tool_name = block
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        if let Some(ref cid) = call_id {
                            self.active_tools.insert(cid.clone(), tool_name.clone());
                            self.emitted_tool_ids.insert(cid.clone());
                        }
                        out.push(build_tool_started(call_id, tool_name, block.get("input")));
                    }
                }
                "text" if !self.saw_stream_deltas => {
                    if let Some(text) = block.get("text").and_then(|v| v.as_str())
                        && !text.is_empty()
                    {
                        self.final_text.push_str(text);
                        out.push(AgentEventKind::AssistantMessage {
                            text: text.to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn parse_user_tool_results(&mut self, val: &Value) -> Vec<AgentEventKind> {
        let Some(content) = val
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        else {
            return vec![];
        };
        let mut out = Vec::new();
        for block in content {
            if block.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                let call_id = block
                    .get("tool_use_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let tool_name = call_id
                    .as_ref()
                    .and_then(|id| self.active_tools.remove(id))
                    .unwrap_or_else(|| "tool".to_string());
                let ok = !block
                    .get("is_error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let output_summary = block
                    .get("content")
                    .map(summarize_value)
                    .unwrap_or_default();
                out.push(AgentEventKind::ToolCallFinished {
                    call_id,
                    tool_name,
                    ok,
                    output_summary,
                    duration_ms: None,
                    test_results: test_results_in(block.get("content")),
                });
            }
        }
        out
    }

    fn parse_result(&mut self, val: &Value) -> Vec<AgentEventKind> {
        self.track_result_error(val);
        let mut out = Vec::new();
        if let Some(res_text) = val.get("result").and_then(|v| v.as_str())
            && !res_text.is_empty()
            && self.final_text.is_empty()
        {
            self.final_text = res_text.to_string();
            out.push(AgentEventKind::AssistantMessage {
                text: res_text.to_string(),
            });
        }
        let input_tokens = val
            .get("usage")
            .and_then(|u| u.get("input_tokens"))
            .and_then(|v| v.as_u64());
        let output_tokens = val
            .get("usage")
            .and_then(|u| u.get("output_tokens"))
            .and_then(|v| v.as_u64());
        let cost_usd = val.get("total_cost_usd").and_then(|v| v.as_f64());
        if input_tokens.is_some() || output_tokens.is_some() || cost_usd.is_some() {
            self.usage = Some(UsageMetadata {
                input_tokens,
                output_tokens,
                cost_usd,
                notes: None,
            });
            out.push(AgentEventKind::UsageUpdated {
                input_tokens,
                output_tokens,
                cost_usd,
            });
        }
        out
    }
}

/// Pure, infallible NDJSON parser for `agy -p --output-format stream-json`.
#[derive(Default)]
pub struct AgyStreamParser {
    pub session_id: Option<String>,
    pub final_text: String,
    pub usage: Option<UsageMetadata>,
    /// Actions that ended the run because headless mode denied them. Empty when the agent carried
    /// on after a denial and finished with a reply.
    pub cut_short_by: Vec<String>,
    /// Error the CLI reported for this run. Never holds text written by the agent.
    pub reported_error: Option<ReportedError>,
    /// The agent has replied or called a tool.
    pub agent_started: bool,
    active_tools: HashMap<String, String>,
    last_step_was_tool: bool,
}

impl AgyStreamParser {
    /// Handles the `{"event": "...", "<event>": {...}}` envelope that agy 1.6 emits.
    fn parse_event(&mut self, event: &str, val: &Value, line: &str) -> Vec<AgentEventKind> {
        let body = val.get(event).unwrap_or(&Value::Null);
        if let Some(sid) = body.get("conversation_id").and_then(|v| v.as_str()) {
            self.session_id = Some(sid.to_string());
        }
        match event {
            "init" => vec![AgentEventKind::SessionStarted {
                model: body
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("antigravity")
                    .to_string(),
                provider_session_id: self.session_id.clone(),
                pid: None,
            }],
            "step_update" => self.parse_step(body),
            "result" => self.parse_envelope_result(body),
            _ => vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }],
        }
    }

    fn track_result_error(&mut self, result: &Value) {
        let status = result.get("status").and_then(|v| v.as_str());
        let error = result.get("error").filter(|e| !e.is_null());
        self.reported_error = match (status, error) {
            (None | Some("SUCCESS"), _) => None,
            (Some(status), None) => Some(ReportedError {
                message: format!("agy ended the run with status {status}"),
                ..Default::default()
            }),
            (Some(_), Some(error)) => Some(ReportedError {
                code: error
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                http_status: error.get("code").and_then(as_status),
                message: error
                    .get("message")
                    .unwrap_or(error)
                    .as_str()
                    .map_or_else(|| error.to_string(), str::to_string),
            }),
        };
    }

    fn parse_step(&mut self, step: &Value) -> Vec<AgentEventKind> {
        match step.get("step_type").and_then(|v| v.as_str()) {
            Some("agent_response") => {
                let text = step
                    .get("text_delta")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if text.is_empty() {
                    return vec![];
                }
                if !text.trim().is_empty() {
                    self.last_step_was_tool = false;
                }
                self.final_text.push_str(text);
                vec![AgentEventKind::AssistantDelta {
                    text: text.to_string(),
                    is_thinking: false,
                }]
            }
            Some("tool") => self.parse_tool_step(step),
            _ => vec![],
        }
    }

    fn parse_tool_step(&mut self, step: &Value) -> Vec<AgentEventKind> {
        self.last_step_was_tool = true;
        let info = step.get("tool_info").unwrap_or(&Value::Null);
        let tool_name = step
            .get("tool_name")
            .or_else(|| info.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("tool")
            .to_string();
        let call_id = step
            .get("step_index")
            .and_then(|v| v.as_u64())
            .map(|i| format!("step-{i}"));
        let key = call_id.clone().unwrap_or_default();

        let mut out = Vec::new();
        if !self.active_tools.contains_key(&key) {
            self.active_tools.insert(key.clone(), tool_name.clone());
            // agy names the shell command `CommandLine`; the shared helper expects `command`.
            let mut params = info.get("parameters").cloned();
            if let Some(Value::Object(map)) = params.as_mut()
                && let Some(cmd) = map.remove("CommandLine")
            {
                map.insert("command".to_string(), cmd);
            }
            out.push(build_tool_started(
                call_id.clone(),
                tool_name.clone(),
                params.as_ref(),
            ));
        }
        let state = step.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if state != "ACTIVE" {
            self.active_tools.remove(&key);
            let error = info.get("error").filter(|e| !e.is_null());
            let output_summary = match error {
                Some(e) => summarize_value(e.get("message").unwrap_or(e)),
                None => info.get("output").map(summarize_value).unwrap_or_default(),
            };
            out.push(AgentEventKind::ToolCallFinished {
                call_id,
                tool_name,
                ok: state == "DONE" && error.is_none(),
                output_summary,
                duration_ms: step
                    .get("duration_seconds")
                    .and_then(|v| v.as_f64())
                    .map(|s| (s * 1000.0) as u64),
                test_results: test_results_in(info.get("output")),
            });
        }
        out
    }

    fn parse_envelope_result(&mut self, result: &Value) -> Vec<AgentEventKind> {
        self.track_result_error(result);
        let mut out = Vec::new();
        let response = result
            .get("response")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !response.trim().is_empty() {
            if self.final_text.is_empty() {
                out.push(AgentEventKind::AssistantMessage {
                    text: response.to_string(),
                });
            }
            self.final_text = response.to_string();
        }
        // agy reports SUCCESS and exits 0 even when a denied action stopped it part way.
        if response.trim().is_empty() || self.last_step_was_tool {
            self.cut_short_by = result
                .get("denied_actions")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|d| d.get("action").and_then(|v| v.as_str()))
                .map(str::to_string)
                .collect();
        }
        out.extend(self.record_usage(result.get("usage")));
        out
    }

    fn record_usage(&mut self, usage: Option<&Value>) -> Option<AgentEventKind> {
        let usage = usage?;
        let input_tokens = usage.get("input_tokens").and_then(|v| v.as_u64());
        let output_tokens = usage.get("output_tokens").and_then(|v| v.as_u64());
        let cost_usd = usage.get("cost_usd").and_then(|v| v.as_f64());
        if input_tokens.is_none() && output_tokens.is_none() && cost_usd.is_none() {
            return None;
        }
        self.usage = Some(UsageMetadata {
            input_tokens,
            output_tokens,
            cost_usd,
            notes: None,
        });
        Some(AgentEventKind::UsageUpdated {
            input_tokens,
            output_tokens,
            cost_usd,
        })
    }

    pub fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let events = self.parse_event_line(line);
        self.agent_started |= has_agent_activity(&events);
        events
    }

    fn parse_event_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return vec![];
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }];
        };

        if let Some(sid) = val
            .get("conversation_id")
            .or_else(|| val.get("session_id"))
            .and_then(|v| v.as_str())
        {
            self.session_id = Some(sid.to_string());
        }

        if let Some(event) = val.get("event").and_then(|v| v.as_str()) {
            return self.parse_event(event, &val, line);
        }

        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "init" | "system" | "session_started" => {
                let model = val
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("antigravity")
                    .to_string();
                vec![AgentEventKind::SessionStarted {
                    model,
                    provider_session_id: self.session_id.clone(),
                    pid: None,
                }]
            }
            "thinking" | "thought" | "reasoning" => {
                let text = val
                    .get("text")
                    .or_else(|| val.get("delta"))
                    .or_else(|| val.get("content"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if text.is_empty() {
                    vec![]
                } else {
                    vec![AgentEventKind::AssistantDelta {
                        text,
                        is_thinking: true,
                    }]
                }
            }
            "delta" | "text_delta" | "assistant_delta" => {
                let text = val
                    .get("text")
                    .or_else(|| val.get("delta"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if text.is_empty() {
                    vec![]
                } else {
                    self.final_text.push_str(&text);
                    vec![AgentEventKind::AssistantDelta {
                        text,
                        is_thinking: false,
                    }]
                }
            }
            "assistant" | "message" => {
                let text = val
                    .get("text")
                    .or_else(|| val.get("content"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if text.is_empty() {
                    vec![]
                } else {
                    self.final_text.push_str(&text);
                    vec![AgentEventKind::AssistantMessage { text }]
                }
            }
            "tool_use" | "tool_call" | "tool_call_started" => {
                let call_id = val
                    .get("call_id")
                    .or_else(|| val.get("id"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let tool_name = val
                    .get("name")
                    .or_else(|| val.get("tool_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let input_val = val.get("input").or_else(|| val.get("arguments"));
                if let Some(ref cid) = call_id {
                    self.active_tools.insert(cid.clone(), tool_name.clone());
                }
                vec![build_tool_started(call_id, tool_name, input_val)]
            }
            "tool_result" | "tool_call_finished" => {
                let call_id = val
                    .get("call_id")
                    .or_else(|| val.get("tool_use_id"))
                    .or_else(|| val.get("id"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let tool_name = val
                    .get("name")
                    .or_else(|| val.get("tool_name"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| call_id.as_ref().and_then(|id| self.active_tools.remove(id)))
                    .unwrap_or_else(|| "tool".to_string());
                let ok = !val
                    .get("is_error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    && val.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
                let output = val
                    .get("output")
                    .or_else(|| val.get("content"))
                    .or_else(|| val.get("result"));
                let output_summary = output.map(summarize_value).unwrap_or_default();
                vec![AgentEventKind::ToolCallFinished {
                    call_id,
                    tool_name,
                    ok,
                    output_summary,
                    duration_ms: val.get("duration_ms").and_then(|v| v.as_u64()),
                    test_results: test_results_in(output),
                }]
            }
            "result" => {
                self.track_result_error(&val);
                let mut out = Vec::new();
                if let Some(res_text) = val
                    .get("result")
                    .or_else(|| val.get("response"))
                    .or_else(|| val.get("text"))
                    .and_then(|v| v.as_str())
                    && !res_text.is_empty()
                    && self.final_text.is_empty()
                {
                    self.final_text = res_text.to_string();
                    out.push(AgentEventKind::AssistantMessage {
                        text: res_text.to_string(),
                    });
                }
                out.extend(self.record_usage(val.get("usage")));
                out
            }
            _ => vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }],
        }
    }
}

/// Pure, infallible NDJSON parser for `codex exec --json`.
#[derive(Default)]
pub struct CodexStreamParser {
    pub session_id: Option<String>,
    pub final_text: String,
    pub usage: Option<UsageMetadata>,
    /// Error the CLI reported for this run. Never holds text written by the agent.
    pub reported_error: Option<ReportedError>,
    /// The agent has replied or called a tool.
    pub agent_started: bool,
}

impl CodexStreamParser {
    pub fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let events = self.parse_event_line(line);
        self.agent_started |= has_agent_activity(&events);
        events
    }

    fn parse_event_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return vec![];
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }];
        };

        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "thread.started" => {
                if let Some(tid) = val.get("thread_id").and_then(|v| v.as_str()) {
                    self.session_id = Some(tid.to_string());
                }
                vec![AgentEventKind::SessionStarted {
                    model: "codex".to_string(),
                    provider_session_id: self.session_id.clone(),
                    pid: None,
                }]
            }
            "item.started" => {
                // `error` items are notices from codex itself, not agent activity.
                if val.pointer("/item/type").and_then(|v| v.as_str()) != Some("error") {
                    self.agent_started = true;
                    self.reported_error = None;
                }
                let Some(item) = val.get("item") else {
                    return vec![];
                };
                let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let call_id = item.get("id").and_then(|v| v.as_str()).map(str::to_string);
                match itype {
                    "command_execution" => {
                        let cmd = item
                            .get("command")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        vec![AgentEventKind::ToolCallStarted {
                            call_id,
                            tool_name: "command_execution".to_string(),
                            input_summary: truncate_utf8(&cmd, 240),
                            command: Some(truncate_utf8(&cmd, MAX_TOOL_PAYLOAD_BYTES)),
                            file_path: None,
                            old_text: None,
                            new_text: None,
                            input_json: None,
                        }]
                    }
                    "file_change" => vec![codex_file_change_started(call_id, item)],
                    _ => vec![],
                }
            }
            "item.completed" => {
                // `error` items are notices from codex itself, not agent activity.
                if val.pointer("/item/type").and_then(|v| v.as_str()) != Some("error") {
                    self.agent_started = true;
                    self.reported_error = None;
                }
                let Some(item) = val.get("item") else {
                    return vec![];
                };
                let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let call_id = item.get("id").and_then(|v| v.as_str()).map(str::to_string);
                match itype {
                    "command_execution" => {
                        let exit_code = item.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(0);
                        let out = item
                            .get("aggregated_output")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        vec![AgentEventKind::ToolCallFinished {
                            call_id,
                            tool_name: "command_execution".to_string(),
                            ok: exit_code == 0,
                            output_summary: truncate_utf8(out, 300),
                            duration_ms: None,
                            test_results: parse_test_output(out),
                        }]
                    }
                    "file_change" => vec![AgentEventKind::ToolCallFinished {
                        call_id,
                        tool_name: "file_change".to_string(),
                        ok: item.get("status").and_then(|v| v.as_str()) == Some("completed"),
                        output_summary: String::new(),
                        duration_ms: None,
                        test_results: None,
                    }],
                    "agent_message" => {
                        let text = item
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if text.is_empty() {
                            vec![]
                        } else {
                            self.final_text.push_str(&text);
                            vec![AgentEventKind::AssistantMessage { text }]
                        }
                    }
                    "reasoning" => {
                        let text = item
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if text.is_empty() {
                            vec![]
                        } else {
                            vec![AgentEventKind::AssistantDelta {
                                text,
                                is_thinking: true,
                            }]
                        }
                    }
                    _ => vec![],
                }
            }
            // `error` also announces retries ("Reconnecting..."). `turn.failed` is final.
            "error" | "turn.failed" => {
                let message = val
                    .pointer("/error/message")
                    .or_else(|| val.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                self.reported_error = Some(ReportedError {
                    message: message.to_string(),
                    ..Default::default()
                });
                vec![AgentEventKind::RawLine {
                    stream: OutputStream::Stdout,
                    text: line.to_string(),
                }]
            }
            "turn.completed" => {
                self.reported_error = None;
                if let Some(usage) = val.get("usage") {
                    let input_tokens = usage.get("input_tokens").and_then(|v| v.as_u64());
                    let output_tokens = usage.get("output_tokens").and_then(|v| v.as_u64());
                    self.usage = Some(UsageMetadata {
                        input_tokens,
                        output_tokens,
                        cost_usd: None,
                        notes: None,
                    });
                    return vec![AgentEventKind::UsageUpdated {
                        input_tokens,
                        output_tokens,
                        cost_usd: None,
                    }];
                }
                vec![]
            }
            _ => vec![AgentEventKind::RawLine {
                stream: OutputStream::Stdout,
                text: line.to_string(),
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_stream_parser_assembles_input_json_delta_for_bash_and_edit() {
        let mut p = ClaudeStreamParser::default();
        let evs = p.parse_line(
            r#"{"type":"system","subtype":"init","session_id":"cl-123","model":"claude-sonnet"}"#,
        );
        assert!(matches!(
            &evs[0],
            AgentEventKind::SessionStarted { provider_session_id: Some(s), .. } if s == "cl-123"
        ));

        // 1. Bash tool_use starts with empty {} input
        let evs = p.parse_line(
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tu-1","name":"Bash","input":{}}}}"#,
        );
        assert!(matches!(&evs[0], AgentEventKind::PhaseChanged { .. }));

        // 2. Arguments stream in as input_json_delta
        assert!(
            p.parse_line(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"cargo "}}}"#,
            )
            .is_empty()
        );
        assert!(
            p.parse_line(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"test\"}"}}}"#,
            )
            .is_empty()
        );

        // 3. content_block_stop emits populated ToolCallStarted
        let evs = p.parse_line(
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        );
        assert!(matches!(
            &evs[0],
            AgentEventKind::ToolCallStarted {
                tool_name,
                command: Some(cmd),
                input_summary,
                ..
            } if tool_name == "Bash" && cmd == "cargo test" && input_summary == "cargo test"
        ));

        // 4. Subsequent assistant message with same call_id does NOT duplicate
        let evs = p.parse_line(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-1","name":"Bash","input":{"command":"cargo test"}}]}}"#,
        );
        assert!(evs.is_empty());

        // The same when that message comes before content_block_stop
        p.parse_line(
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu-3","name":"Bash","input":{}}}}"#,
        );
        let evs = p.parse_line(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-3","name":"Bash","input":{"command":"ls"}}]}}"#,
        );
        assert_eq!(evs.len(), 1);
        let evs = p.parse_line(
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
        );
        assert!(evs.is_empty());

        // 5. Edit tool_use via assistant fallback populates file_path, old_text, new_text
        let evs = p.parse_line(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-2","name":"Edit","input":{"file_path":"src/lib.rs","old_string":"let a = 1;","new_string":"let a = 2;"}}]}}"#,
        );
        assert!(matches!(
            &evs[0],
            AgentEventKind::ToolCallStarted {
                tool_name,
                file_path: Some(fp),
                old_text: Some(old_t),
                new_text: Some(new_t),
                ..
            } if tool_name == "Edit" && fp == "src/lib.rs" && old_t == "let a = 1;" && new_t == "let a = 2;"
        ));
    }

    #[test]
    fn agy_stream_parser_handles_events_and_fallback() {
        let mut p = AgyStreamParser::default();
        let evs = p.parse_line(r#"{"type":"init","conversation_id":"conv-9","model":"gemini"}"#);
        assert!(matches!(
            &evs[0],
            AgentEventKind::SessionStarted { provider_session_id: Some(s), .. } if s == "conv-9"
        ));
        let evs = p.parse_line(
            r#"{"type":"tool_call","call_id":"c1","tool_name":"read_file","input":{"path":"src/lib.rs"}}"#,
        );
        assert!(matches!(
            &evs[0],
            AgentEventKind::ToolCallStarted { tool_name, file_path: Some(fp), .. }
            if tool_name == "read_file" && fp == "src/lib.rs"
        ));
        let evs = p.parse_line("plain text line");
        assert!(matches!(&evs[0], AgentEventKind::RawLine { .. }));
    }

    // The lines below follow the format of a real agy 1.6.4 run.
    const AGY_INIT: &str =
        r#"{"event":"init","conversation_id":"c-1","init":{"cwd":"/w","tools":["run_command"]}}"#;

    #[test]
    fn agy_envelope_yields_reply_and_tool_events() {
        let mut p = AgyStreamParser::default();
        assert!(matches!(
            &p.parse_line(AGY_INIT)[0],
            AgentEventKind::SessionStarted { provider_session_id: Some(s), .. } if s == "c-1"
        ));
        let evs = p.parse_line(r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"}}}}"#);
        assert!(matches!(
            evs.as_slice(),
            [AgentEventKind::ToolCallStarted { command: Some(c), .. }] if c == "ls"
        ));
        let evs = p.parse_line(r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":0.5,"tool_info":{"name":"run_command","output":"a.txt"}}}"#);
        assert!(matches!(
            evs.as_slice(),
            [AgentEventKind::ToolCallFinished {
                ok: true,
                duration_ms: Some(500),
                ..
            }]
        ));
        for (state, text) in [("ACTIVE", "All "), ("ACTIVE", "done"), ("DONE", "\\n")] {
            let line = format!(
                r#"{{"event":"step_update","step_update":{{"step_index":3,"state":"{state}","step_type":"agent_response","text_delta":"{text}"}}}}"#
            );
            assert!(matches!(
                p.parse_line(&line).as_slice(),
                [AgentEventKind::AssistantDelta { .. }]
            ));
        }
        assert_eq!(p.final_text, "All done\n");
        let evs = p.parse_line(r#"{"event":"result","result":{"status":"SUCCESS","response":"All done","usage":{"input_tokens":5,"output_tokens":2},"denied_actions":[{"action":"command"}]}}"#);
        assert!(matches!(
            evs.as_slice(),
            [AgentEventKind::UsageUpdated {
                input_tokens: Some(5),
                ..
            }]
        ));
        assert_eq!(p.final_text, "All done");
        assert!(p.cut_short_by.is_empty(), "the agent finished its reply");
    }

    #[test]
    fn agy_run_ended_by_a_denied_command_is_cut_short() {
        let mut p = AgyStreamParser::default();
        p.parse_line(AGY_INIT);
        p.parse_line(r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"Checking."}}"#);
        let evs = p.parse_line(r#"{"event":"step_update","step_update":{"step_index":2,"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"},"error":{"type":"TOOL_ERROR","message":"permission denied"}}}}"#);
        assert!(matches!(
            evs.as_slice(),
            [
                AgentEventKind::ToolCallStarted { .. },
                AgentEventKind::ToolCallFinished { ok: false, output_summary, .. },
            ] if output_summary == "permission denied"
        ));
        p.parse_line(r#"{"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"command","display_name":"Bash"}]}}"#);
        assert_eq!(p.cut_short_by, ["command"]);
        assert_eq!(p.final_text, "Checking.");
    }

    #[test]
    fn codex_stream_parser_handles_thread_items_and_usage() {
        let mut p = CodexStreamParser::default();
        let evs = p.parse_line(r#"{"type":"thread.started","thread_id":"th-7"}"#);
        assert!(matches!(
            &evs[0],
            AgentEventKind::SessionStarted { provider_session_id: Some(s), .. } if s == "th-7"
        ));
        let evs = p.parse_line(
            r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"All tests pass"}}"#,
        );
        assert!(matches!(
            &evs[0],
            AgentEventKind::AssistantMessage { text } if text == "All tests pass"
        ));
        let evs = p.parse_line(
            r#"{"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":50}}"#,
        );
        assert!(matches!(
            &evs[0],
            AgentEventKind::UsageUpdated {
                input_tokens: Some(100),
                output_tokens: Some(50),
                ..
            }
        ));
    }

    /// The lines are from codex-cli 0.163.0, run against a local server.
    #[test]
    fn codex_file_changes_name_the_files() {
        let mut p = CodexStreamParser::default();
        let started = p.parse_line(r#"{"type":"item.started","item":{"id":"item_0","type":"file_change","changes":[{"path":"/w/a.txt","kind":"update"},{"path":"/w/b.txt","kind":"add"}],"status":"in_progress"}}"#);
        assert!(matches!(
            started.as_slice(),
            [AgentEventKind::ToolCallStarted { call_id: Some(id), tool_name, input_summary, file_path: None, .. }]
                if id == "item_0" && tool_name == "file_change"
                    && input_summary == "update /w/a.txt, add /w/b.txt"
        ));
        for (status, expected) in [("completed", true), ("failed", false)] {
            let finished = p.parse_line(&format!(
                r#"{{"type":"item.completed","item":{{"id":"item_0","type":"file_change","changes":[],"status":"{status}"}}}}"#
            ));
            assert!(matches!(
                finished.as_slice(),
                [AgentEventKind::ToolCallFinished { call_id: Some(id), ok, .. }]
                    if id == "item_0" && *ok == expected
            ));
        }
    }

    #[test]
    fn every_parser_reads_test_totals_past_the_summary_cut() {
        let log = format!(
            "{}\ntest result: FAILED. 3 passed; 1 failed; 0 ignored",
            "test some::long_test_name ... ok\n".repeat(40)
        );
        let json = serde_json::to_string(&log).unwrap();
        let claude = |content: &str| {
            format!(
                r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t","is_error":true,"content":{content}}}]}}}}"#
            )
        };
        let agy = format!(
            r#"{{"event":"step_update","step_update":{{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{{"output":{json}}}}}}}"#
        );
        let agy_flat = format!(r#"{{"type":"tool_result","call_id":"c","output":{json}}}"#);
        let codex = format!(
            r#"{{"type":"item.completed","item":{{"id":"i","type":"command_execution","exit_code":101,"aggregated_output":{json}}}}}"#
        );
        for events in [
            ClaudeStreamParser::default().parse_line(&claude(&json)),
            ClaudeStreamParser::default()
                .parse_line(&claude(&format!(r#"[{{"type":"text","text":{json}}}]"#))),
            AgyStreamParser::default().parse_line(&agy),
            AgyStreamParser::default().parse_line(&agy_flat),
            CodexStreamParser::default().parse_line(&codex),
        ] {
            let Some(AgentEventKind::ToolCallFinished {
                test_results: Some(t),
                output_summary,
                ..
            }) = events.last()
            else {
                panic!("no test results in {events:?}");
            };
            assert_eq!((t.passed, t.failed), (3, 1));
            assert!(!output_summary.contains("test result"));
        }
    }
}
