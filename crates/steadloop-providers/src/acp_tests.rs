use super::*;
use steadloop_core::{AgentRole, AgentSettings, BillingPolicy, EffortLevel, ExecutionId, TaskId};

fn agent(mode: &str, extra: &str) -> AgentDefinition {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_acp_agent.py");
    let settings: AgentSettings = toml::from_str(&format!(
        "name = \"Fake\"\ncommand = \"python3\"\nargs = ['{script}', '{mode}']\n\
         billing = \"subscription\"\n{extra}"
    ))
    .unwrap();
    AgentDefinition {
        id: ProviderId::Custom("fake".into()),
        path: PathBuf::new(),
        settings,
    }
}

struct Run {
    result: AgentResult,
    worktree: PathBuf,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.worktree);
    }
}

async fn run(mode: &str, extra: &str, cancel: bool) -> Run {
    let worktree = std::env::temp_dir().join(format!("sl-acp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&worktree).unwrap();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let req = ExecutionRequest {
        task_id: TaskId::new(),
        execution_id: ExecutionId::new(),
        role: AgentRole::Coder,
        model: None,
        effort: EffortLevel::Medium,
        prompt: "do it".into(),
        worktree_path: worktree.clone(),
        timeout: Duration::from_secs(20),
        billing_policy: BillingPolicy::default(),
        delegation_depth: 0,
        max_delegation_depth: 2,
        cancel_grace_secs: 1,
        log_path: None,
        event_tx: None,
    };
    let adapter = AcpAdapter::new(agent(mode, extra));
    let execution = adapter.execute(req, cancel_rx);
    let cancelling = async {
        if cancel {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel_tx.send(true).unwrap();
        }
        std::future::pending::<()>().await;
    };
    let result = tokio::select! {
        r = execution => r.unwrap(),
        () = cancelling => unreachable!(),
    };
    Run { result, worktree }
}

#[tokio::test]
async fn edits_land_in_the_worktree_and_nowhere_else() {
    let run = run("write", "", false).await;
    assert_eq!(run.result.status, ExecutionStatus::Succeeded);
    assert!(run.worktree.join("inside.txt").exists());
    assert!(!Path::new("/tmp/steadloop-fake-agent-must-not-write-here").exists());
    // The last action was the refused one.
    assert!(
        run.result
            .error_message
            .as_ref()
            .unwrap()
            .contains("refused")
    );
    assert_eq!(run.result.provider_session_id.as_deref(), Some("s1"));
}

#[tokio::test]
async fn a_reported_limit_keeps_its_reset_time() {
    let run = run("limit", "", false).await;
    assert_eq!(run.result.error_kind, Some(FailureKind::RateLimit));
    let wait = run.result.limit_resets_at.unwrap() - Utc::now();
    assert!((175..=181).contains(&wait.num_minutes()));
}

#[tokio::test]
async fn repeated_token_counts_do_not_hide_a_stuck_agent() {
    let run = run("silent", "silence_limit_secs = 1", false).await;
    assert_eq!(run.result.error_kind, Some(FailureKind::Timeout));
    assert!(run.result.duration_ms < 10_000);
}

#[tokio::test]
async fn a_quiet_tool_is_not_silence() {
    let run = run("slow_tool", "silence_limit_secs = 1", false).await;
    assert_eq!(run.result.status, ExecutionStatus::Succeeded);
}

#[tokio::test]
async fn crashes_sign_in_errors_and_cancelling_are_told_apart() {
    let (crash, signed_out, cancelled) = tokio::join!(
        run("crash", "", false),
        run("signed_out", "", false),
        run("silent", "", true)
    );
    assert_eq!(crash.result.error_kind, Some(FailureKind::CliCrash));
    assert_eq!(signed_out.result.error_kind, Some(FailureKind::AuthError));
    assert_eq!(cancelled.result.status, ExecutionStatus::Failed);
    assert_eq!(
        cancelled.result.error_message.as_deref(),
        Some("execution cancelled")
    );
}

#[test]
fn api_keys_are_kept_from_the_agent() {
    let names = ["OPENAI_API_KEY", "xai_api_key", "GH_TOKEN", "PATH"].map(OsString::from);
    let removed: Vec<OsString> = api_keys_in(names.into_iter()).collect();
    assert_eq!(removed, ["OPENAI_API_KEY", "xai_api_key"]);

    let adapter = AcpAdapter::new(agent("env", "[env]\nFROM_FILE = \"yes\""));
    let cmd = adapter.build_command(Path::new("/"), false, 1);
    let envs: HashMap<_, _> = cmd.as_std().get_envs().collect();
    assert_eq!(envs[std::ffi::OsStr::new("FROM_FILE")].unwrap(), "yes");
    let depth = envs[std::ffi::OsStr::new(steadloop_core::DELEGATION_DEPTH_ENV)];
    assert_eq!(depth.unwrap(), "1");
}

#[tokio::test]
async fn check_tells_signed_in_from_signed_out() {
    let ok = AcpAdapter::new(agent("write", "")).check().await;
    assert!(ok.signed_in);
    assert_eq!(ok.agent_version.as_deref(), Some("7"));

    let signed_out = AcpAdapter::new(agent("signed_out", "")).check().await;
    assert!(signed_out.installed && !signed_out.signed_in);

    let newer = AcpAdapter::new(agent("new_protocol", "")).check().await;
    assert!(newer.error.unwrap().contains("version 99"));
}

fn turn(model: Option<&str>) -> Turn {
    let mut turn = Turn::new(
        &agent("", ""),
        Path::new("/tmp"),
        model.map(str::to_string),
        "p".into(),
    );
    turn.handle_line(r#"{"id":0,"result":{"protocolVersion":1}}"#);
    turn
}

fn update(turn: &mut Turn, update: Value) -> Vec<AgentEventKind> {
    let message = json!({ "method": "session/update", "params": { "update": update } });
    turn.handle_line(&message.to_string()).events
}

#[test]
fn the_model_is_set_only_when_the_agent_offers_it() {
    let session = json!({ "id": 1, "result": { "sessionId": "s", "configOptions": [{
        "id": "m", "category": "model",
        "options": [{ "name": "Group", "options": [{ "value": "big" }] }],
    }] } });
    let step = turn(Some("big")).handle_line(&session.to_string());
    assert_eq!(step.replies[0]["method"], "session/set_config_option");
    assert_eq!(step.replies[0]["params"]["configId"], "m");

    let mut unknown = turn(Some("huge"));
    let end = unknown.handle_line(&session.to_string()).end.unwrap();
    let outcome = unknown.outcome(Stop::Ended(end), None, "", 1);
    assert_eq!(outcome.error_kind, Some(FailureKind::ModelUnavailable));

    let step = turn(None).handle_line(&session.to_string());
    assert_eq!(step.replies[0]["method"], "session/prompt");
}

#[test]
fn a_command_is_announced_once_with_its_input_and_keeps_its_exit_code() {
    let mut turn = turn(None);
    // OpenCode names the tool first, and its input later.
    let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "title": "bash",
        "kind": "execute", "status": "pending", "rawInput": {} });
    assert!(update(&mut turn, call).is_empty());
    let running = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c",
        "status": "in_progress", "rawInput": { "command": "cargo test" } });
    let events = update(&mut turn, running.clone());
    assert!(matches!(&events[..],
        [AgentEventKind::ToolCallStarted { command: Some(c), .. }] if c == "cargo test"));
    assert!(update(&mut turn, running).is_empty());
    let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c",
        "status": "completed",
        "rawOutput": { "output": "test result: FAILED. 1 passed; 2 failed;", "metadata": { "exit": 101 } } });
    let events = update(&mut turn, done);
    assert!(matches!(
        &events[..],
        [AgentEventKind::ToolCallFinished {
            ok: false,
            test_results: Some(_),
            ..
        }]
    ));
}

#[test]
fn progress_notes_start_on_their_own_line() {
    let mut turn = turn(None);
    let say = |text: &str| {
        json!({ "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": text } })
    };
    update(&mut turn, say("Wrote "));
    update(&mut turn, say("a.rs"));
    update(
        &mut turn,
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed" }),
    );
    update(&mut turn, say("STEADLOOP DONE: a.rs"));
    assert_eq!(turn.final_text, "Wrote a.rs\nSTEADLOOP DONE: a.rs");
}

#[test]
fn text_from_the_agent_is_never_read_as_a_limit() {
    let mut turn = turn(None);
    turn.handle_line(r#"{"id":1,"result":{"sessionId":"s"}}"#);
    update(
        &mut turn,
        json!({ "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "I fixed the rate limit bug (429)" } }),
    );
    let end = turn
        .handle_line(r#"{"id":2,"result":{"stopReason":"refusal"}}"#)
        .end
        .unwrap();
    let outcome = turn.outcome(Stop::Ended(end), None, "", 1);
    assert_eq!(outcome.error_kind, Some(FailureKind::ToolOrTaskFailure));
}

#[test]
fn the_sign_in_code_with_a_limit_message_is_a_limit() {
    let error = json!({ "code": -32000, "message": "Rate limit exceeded" });
    assert_eq!(reported_error(&error).kind(), Some(FailureKind::RateLimit));
}
