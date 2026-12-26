use serde_json::Value;
use std::collections::{HashMap, HashSet};
use steadloop_core::{AgentEventKind, OutputStream, SessionPhase, UsageMetadata, truncate_utf8};

const MAX_TOOL_PAYLOAD_BYTES: usize = 4000;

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
    saw_stream_deltas: bool,
    active_tools: HashMap<String, String>,
    emitted_tool_ids: HashSet<String>,
    pending_stream_tools: HashMap<usize, PendingTool>,
}

impl ClaudeStreamParser {
    pub fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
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
                    if let Some(ref cid) = pending.call_id {
                        self.emitted_tool_ids.insert(cid.clone());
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

    fn parse_assistant_message(&mut self, val: &Value) -> Vec<AgentEventKind> {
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
                });
            }
        }
        out
    }

    fn parse_result(&mut self, val: &Value) -> Vec<AgentEventKind> {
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
    active_tools: HashMap<String, String>,
}

impl AgyStreamParser {
    pub fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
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
                let output_summary = val
                    .get("output")
                    .or_else(|| val.get("content"))
                    .or_else(|| val.get("result"))
                    .map(summarize_value)
                    .unwrap_or_default();
                vec![AgentEventKind::ToolCallFinished {
                    call_id,
                    tool_name,
                    ok,
                    output_summary,
                    duration_ms: val.get("duration_ms").and_then(|v| v.as_u64()),
                }]
            }
            "result" => {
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
                if let Some(usage) = val.get("usage") {
                    let input_tokens = usage.get("input_tokens").and_then(|v| v.as_u64());
                    let output_tokens = usage.get("output_tokens").and_then(|v| v.as_u64());
                    let cost_usd = usage.get("cost_usd").and_then(|v| v.as_f64());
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
                }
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
}

impl CodexStreamParser {
    pub fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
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
                    "file_change" => vec![AgentEventKind::PhaseChanged {
                        phase: SessionPhase::Writing,
                        summary: "Editing files".to_string(),
                    }],
                    _ => vec![],
                }
            }
            "item.completed" => {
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
                        }]
                    }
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
            "turn.completed" => {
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
}
