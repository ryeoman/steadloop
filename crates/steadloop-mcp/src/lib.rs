use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use steadloop_api::ApiClient;
use steadloop_core::{AgentRole, EffortLevel, Result, RoutingPolicy, TaskComplexity, TaskSpec};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "steadloop_status",
            "description": "Get Steadloop daemon health, queue summary, and active executions",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "steadloop_provider_health",
            "description": "Get availability state and cooldowns for configured execution providers",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "steadloop_submit_task",
            "description": "Submit a provider-agnostic coding task to Steadloop",
            "inputSchema": {
                "type": "object",
                "required": ["title", "prompt", "repo_path"],
                "properties": {
                    "title": { "type": "string" },
                    "prompt": { "type": "string" },
                    "repo_path": { "type": "string" },
                    "role": { "type": "string", "default": "coder" },
                    "complexity": { "type": "string", "default": "medium" },
                    "effort": { "type": "string", "default": "medium" },
                    "base_branch": { "type": "string" },
                    "routing_policy": { "type": "string", "default": "balanced" },
                    "idempotency_key": { "type": "string" },
                    "acceptance_criteria": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "steadloop_get_task",
            "description": "Retrieve task state, current owner, and latest checkpoint",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": { "task_id": { "type": "string" } }
            }
        },
        {
            "name": "steadloop_wait_for_task",
            "description": "Wait until a task reaches a terminal, blocked, or review-required state",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": { "task_id": { "type": "string" } }
            }
        },
        {
            "name": "steadloop_list_tasks",
            "description": "List tasks tracked by Steadloop",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "steadloop_resume_task",
            "description": "Resume a blocked or paused task from its latest checkpoint",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": { "task_id": { "type": "string" } }
            }
        },
        {
            "name": "steadloop_pause_task",
            "description": "Pause a running or queued task and checkpoint its worktree state",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": { "task_id": { "type": "string" } }
            }
        },
        {
            "name": "steadloop_handoff_task",
            "description": "Manually hand off a task to another provider",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": {
                    "task_id": { "type": "string" },
                    "target_provider": { "type": "string" },
                    "reason": { "type": "string" }
                }
            }
        },
        {
            "name": "steadloop_cancel_task",
            "description": "Cancel a queued or running task",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": { "task_id": { "type": "string" } }
            }
        },
        {
            "name": "steadloop_get_execution_history",
            "description": "Inspect provider execution attempts, models used, durations, and handoffs",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": { "type": "string" } }
            }
        },
        {
            "name": "steadloop_get_session_events",
            "description": "Retrieve normalized live session events (tool calls, assistant output, handoffs) for a task using cursor pagination",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": {
                    "task_id": { "type": "string" },
                    "after_seq": { "type": "integer", "default": 0 },
                    "limit": { "type": "integer", "default": 50 }
                }
            }
        },
        {
            "name": "steadloop_get_artifacts",
            "description": "Retrieve changed files and diff summaries for a task worktree",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": { "task_id": { "type": "string" } }
            }
        }
    ])
}

pub async fn handle_rpc(client: &ApiClient, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
    let id = req.id?;
    let res = match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "steadloop-mcp", "version": env!("CARGO_PKG_VERSION") }
        })),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = req
                .params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(client, name, args).await {
                Ok(val) => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&val).unwrap_or_default()
                    }]
                })),
                Err(e) => Ok(json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": e.to_string() }]
                })),
            }
        }
        other => Err(json!({ "code": -32601, "message": format!("Method not found: {other}") })),
    };

    match res {
        Ok(result) => Some(JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }),
        Err(error) => Some(JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(error),
        }),
    }
}

async fn call_tool(client: &ApiClient, name: &str, args: Value) -> Result<Value> {
    match name {
        "steadloop_status" => Ok(serde_json::to_value(client.status().await?).unwrap()),
        "steadloop_provider_health" => Ok(serde_json::to_value(client.providers().await?).unwrap()),
        "steadloop_submit_task" => {
            let spec = TaskSpec {
                title: args["title"].as_str().unwrap_or("Untitled").to_string(),
                prompt: args["prompt"].as_str().unwrap_or("").to_string(),
                role: serde_json::from_value(args["role"].clone()).unwrap_or(AgentRole::Coder),
                complexity: serde_json::from_value(args["complexity"].clone())
                    .unwrap_or(TaskComplexity::Medium),
                effort: serde_json::from_value(args["effort"].clone())
                    .unwrap_or(EffortLevel::Medium),
                repo_path: PathBuf::from(args["repo_path"].as_str().unwrap_or(".")),
                base_branch: args["base_branch"].as_str().map(str::to_string),
                routing_policy: serde_json::from_value(args["routing_policy"].clone())
                    .unwrap_or(RoutingPolicy::Balanced),
                idempotency_key: args["idempotency_key"].as_str().map(str::to_string),
                acceptance_criteria: serde_json::from_value(args["acceptance_criteria"].clone())
                    .unwrap_or_default(),
                depends_on: serde_json::from_value(args["depends_on"].clone())
                    .unwrap_or_default(),
            };
            Ok(serde_json::to_value(client.submit_task(&spec).await?).unwrap())
        }
        "steadloop_get_task" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            Ok(serde_json::to_value(client.get_task(tid).await?).unwrap())
        }
        "steadloop_wait_for_task" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            Ok(serde_json::to_value(client.wait_task(tid).await?).unwrap())
        }
        "steadloop_list_tasks" => Ok(serde_json::to_value(client.list_tasks().await?).unwrap()),
        "steadloop_resume_task" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            Ok(serde_json::to_value(client.resume_task(tid).await?).unwrap())
        }
        "steadloop_pause_task" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            Ok(serde_json::to_value(client.pause_task(tid).await?).unwrap())
        }
        "steadloop_handoff_task" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            let target = args["target_provider"].as_str();
            let reason = args["reason"].as_str();
            Ok(serde_json::to_value(client.handoff_task(tid, target, reason).await?).unwrap())
        }
        "steadloop_cancel_task" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            Ok(serde_json::to_value(client.cancel_task(tid).await?).unwrap())
        }
        "steadloop_get_execution_history" => {
            let tid = args["task_id"].as_str();
            Ok(serde_json::to_value(client.list_executions(tid).await?).unwrap())
        }
        "steadloop_get_session_events" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            let after_seq = args["after_seq"].as_u64().unwrap_or(0);
            let limit = args["limit"].as_u64().unwrap_or(50) as usize;
            Ok(serde_json::to_value(client.task_events(tid, after_seq, limit, 0).await?).unwrap())
        }
        "steadloop_get_artifacts" => {
            let tid = args["task_id"].as_str().unwrap_or("");
            let detail = client.get_task(tid).await?;
            Ok(json!({
                "task_id": tid,
                "worktree_snapshot": detail.worktree_snapshot,
                "latest_checkpoint": detail.latest_checkpoint
            }))
        }
        other => Err(steadloop_core::SteadloopError::NotFound(format!(
            "unknown MCP tool: {other}"
        ))),
    }
}

pub async fn serve_stdio(client: ApiClient) -> Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut lines = stdin.lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(req) = serde_json::from_str::<JsonRpcRequest>(trimmed)
            && let Some(resp) = handle_rpc(&client, req).await
        {
            let encoded = serde_json::to_string(&resp).unwrap();
            stdout.write_all(encoded.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mcp_initialize_and_tools_list() {
        let client = ApiClient::new("127.0.0.1:47821", "tok");
        let init = handle_rpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "initialize".into(),
                params: json!({}),
            },
        )
        .await
        .unwrap();
        assert!(init.result.is_some());

        let list = handle_rpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/list".into(),
                params: json!({}),
            },
        )
        .await
        .unwrap();
        let tools = list.result.unwrap()["tools"].as_array().unwrap().len();
        assert_eq!(tools, 13);
    }
}
