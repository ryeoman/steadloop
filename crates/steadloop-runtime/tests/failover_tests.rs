use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use steadloop_core::{
    AgentEventKind, AgentRole, BlockedReason, CriterionState, EffortLevel, ExecutionId,
    ExecutionStatus, FailureKind, ProviderId, ProviderState, RoutingPolicy, SteadloopConfig,
    SteadloopError, TaskComplexity, TaskSpec, TaskState, TestOutcome, parse_test_output,
};
use steadloop_providers::{AgentProvider, MockBehavior, MockProvider};
use steadloop_runtime::RuntimeEngine;
use steadloop_storage::Storage;
use tempfile::TempDir;

fn init_git_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    let p = dir.path();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(p)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed", args);
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(p.join("README.md"), "# test\n").unwrap();
    run(&["add", "README.md"]);
    run(&["commit", "-m", "init"]);
    dir
}

fn setup_engine(home: &TempDir, providers: Vec<Arc<dyn AgentProvider>>) -> RuntimeEngine {
    let cfg = SteadloopConfig::for_home(home.path());
    let storage = Storage::open(&cfg.db_path).unwrap();
    RuntimeEngine::new(cfg, storage, providers)
}

fn make_spec(repo: &TempDir, policy: RoutingPolicy, key: Option<&str>) -> TaskSpec {
    TaskSpec {
        title: "Build feature X".into(),
        prompt: "Implement feature X and tests".into(),
        role: AgentRole::Coder,
        complexity: TaskComplexity::Medium,
        effort: EffortLevel::Medium,
        repo_path: repo.path().to_path_buf(),
        base_branch: Some("main".into()),
        routing_policy: policy,
        idempotency_key: key.map(str::to_string),
        acceptance_criteria: vec!["part1.txt and part2.txt exist".into()],
        depends_on: vec![],
    }
}

#[tokio::test]
async fn both_available_and_single_provider_modes() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));
    let engine = setup_engine(&home, vec![claude.clone(), agy.clone()]);
    engine.refresh_provider_health().await.unwrap();

    // Only Claude available
    agy.set_health_state(ProviderState::Unavailable);
    engine.refresh_provider_health().await.unwrap();
    let t1 = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::Balanced, None))
        .unwrap();
    let done1 = engine.run_task_to_settlement(&t1.id).await.unwrap();
    assert_eq!(done1.state, TaskState::ReviewRequired);
    assert_eq!(done1.assigned_provider, Some(ProviderId::ClaudeCode));

    // Only Antigravity available
    claude.set_health_state(ProviderState::Unavailable);
    agy.set_health_state(ProviderState::Available);
    engine.refresh_provider_health().await.unwrap();
    let t2 = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::PreferClaude, None))
        .unwrap();
    let done2 = engine.run_task_to_settlement(&t2.id).await.unwrap();
    assert_eq!(done2.state, TaskState::ReviewRequired);
    assert_eq!(done2.assigned_provider, Some(ProviderId::Antigravity));
}

#[tokio::test]
async fn neither_provider_available_blocks_and_resumes() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));
    claude.set_health_state(ProviderState::Unavailable);
    agy.set_health_state(ProviderState::Unavailable);

    let engine = setup_engine(&home, vec![claude.clone(), agy]);
    engine.refresh_provider_health().await.unwrap();

    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::Balanced, None))
        .unwrap();
    let blocked = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(blocked.state, TaskState::Blocked);

    // Claude recovers
    claude.set_health_state(ProviderState::Available);
    engine.refresh_provider_health().await.unwrap();
    engine.resume_task(&t.id).unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
}

#[tokio::test]
async fn mid_task_failover_claude_to_antigravity_preserves_partial_work() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));

    claude.push_behavior(MockBehavior::Fail {
        kind: steadloop_core::FailureKind::RateLimit,
        message: "429 rate_limit exceeded".into(),
        files_to_write: vec![("part1.txt".into(), "written by claude\n".into())],
    });
    agy.push_behavior(MockBehavior::Succeed {
        output: "completed remaining work".into(),
        files_to_write: vec![("part2.txt".into(), "written by antigravity\n".into())],
    });

    let engine = setup_engine(&home, vec![claude.clone(), agy.clone()]);
    engine.refresh_provider_health().await.unwrap();

    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::PreferClaude, None))
        .unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();

    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.assigned_provider, Some(ProviderId::Antigravity));
    // RateLimit handoffs do not increment handoff_count (guarded by max_cooldown_resumes instead).
    assert_eq!(done.handoff_count, 0);

    let wt = done.worktree_path.as_ref().unwrap();
    assert!(
        wt.join("part1.txt").exists(),
        "partial work from Claude must be preserved"
    );
    assert!(
        wt.join("part2.txt").exists(),
        "remaining work from Antigravity must exist"
    );
    assert!(
        !repo.path().join("part1.txt").exists(),
        "base branch must not be auto-merged"
    );

    let agy_prompts = agy.seen_prompts();
    assert_eq!(agy_prompts.len(), 1);
    assert!(agy_prompts[0].contains("part1.txt"));
    assert!(agy_prompts[0].contains("HANDOFF CHECKPOINT"));

    let claude_health = engine
        .storage
        .get_provider_health(&ProviderId::ClaudeCode)
        .unwrap()
        .unwrap();
    assert_eq!(claude_health.state, ProviderState::RateLimited);
}

#[tokio::test]
async fn reverse_failover_antigravity_to_claude() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));

    agy.push_behavior(MockBehavior::Fail {
        kind: steadloop_core::FailureKind::AuthError,
        message: "authentication_failed".into(),
        files_to_write: vec![("draft.txt".into(), "partial\n".into())],
    });
    claude.push_behavior(MockBehavior::Succeed {
        output: "finished by claude".into(),
        files_to_write: vec![("final.txt".into(), "done\n".into())],
    });

    let engine = setup_engine(&home, vec![claude, agy]);
    engine.refresh_provider_health().await.unwrap();

    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::PreferAntigravity, None))
        .unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.assigned_provider, Some(ProviderId::ClaudeCode));

    let agy_health = engine
        .storage
        .get_provider_health(&ProviderId::Antigravity)
        .unwrap()
        .unwrap();
    assert_eq!(agy_health.state, ProviderState::AuthRequired);
}

#[tokio::test]
async fn startup_recovery_and_recursion_guard() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));
    let engine = setup_engine(&home, vec![claude, agy]);
    engine.refresh_provider_health().await.unwrap();

    // Recursion guard test
    let t_rec = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::Balanced, None))
        .unwrap();
    let rec_err = engine
        .run_task_with_depth(&t_rec.id, engine.config.max_delegation_depth)
        .await
        .unwrap_err();
    assert!(matches!(
        rec_err,
        SteadloopError::RecursionLimitExceeded { .. }
    ));

    // Simulate crashed RUNNING task with partial edit in worktree
    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::Balanced, None))
        .unwrap();
    let wt = engine
        .worktrees
        .ensure_task_worktree(repo.path(), &t.id, Some("main"))
        .unwrap();
    engine
        .storage
        .set_task_worktree(&t.id, &wt.worktree_path, &wt.branch_name)
        .unwrap();
    std::fs::write(wt.worktree_path.join("crash_partial.txt"), "before crash\n").unwrap();

    engine
        .storage
        .transition_task(
            &t.id,
            TaskState::Assigned,
            Some(&ProviderId::ClaudeCode),
            Some("sonnet"),
            None,
            false,
            false,
        )
        .unwrap();
    engine
        .storage
        .transition_task(
            &t.id,
            TaskState::Running,
            Some(&ProviderId::ClaudeCode),
            Some("sonnet"),
            None,
            true,
            false,
        )
        .unwrap();

    // What the agent said before the crash is only in the event log.
    engine
        .storage
        .append_execution_event(
            &t.id,
            &ExecutionId::new(),
            1,
            &ProviderId::ClaudeCode,
            &say("STEADLOOP DONE: wrote crash_partial.txt"),
        )
        .unwrap();

    let recovered = engine.reconcile_on_startup().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, TaskState::Handoff);

    let cp = engine.storage.latest_checkpoint(&t.id).unwrap().unwrap();
    assert!(
        cp.changed_files
            .contains(&PathBuf::from("crash_partial.txt"))
    );
    assert_eq!(cp.progress.completed_steps, ["wrote crash_partial.txt"]);

    let settled = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(settled.state, TaskState::ReviewRequired);
}

#[tokio::test]
async fn parallel_multi_worktree_execution() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));
    for file in ["a.txt", "b.txt", "c.txt"] {
        claude.push_behavior(MockBehavior::Succeed {
            output: format!("wrote {file}"),
            files_to_write: vec![(file.into(), format!("content of {file}\n"))],
        });
    }

    let engine = Arc::new(setup_engine(&home, vec![claude, agy]));
    engine.refresh_provider_health().await.unwrap();

    for name in ["Task A", "Task B", "Task C"] {
        let mut spec = make_spec(&repo, RoutingPolicy::PreferClaude, None);
        spec.title = name.into();
        engine.submit_task(&spec).unwrap();
    }

    let settled = engine.run_pending_parallel(3).await.unwrap();
    assert_eq!(settled.len(), 3);
    for t in &settled {
        assert_eq!(t.state, TaskState::ReviewRequired);
        let wt = t.worktree_path.as_ref().unwrap();
        assert!(wt.exists());
    }

    // Main repo remains completely untouched
    for file in ["a.txt", "b.txt", "c.txt"] {
        assert!(!repo.path().join(file).exists());
    }
}

#[tokio::test]
async fn session_events_persist_across_failover_and_redact_secrets() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();

    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));

    claude.push_behavior(MockBehavior::Scripted {
        events: vec![
            AgentEventKind::ToolCallStarted {
                call_id: Some("c1".into()),
                tool_name: "Bash".into(),
                input_summary: "curl -H 'Authorization: Bearer secret_tok_999'".into(),
                command: Some("curl -H 'Authorization: Bearer secret_tok_999'".into()),
                file_path: None,
                old_text: None,
                new_text: None,
                input_json: None,
            },
            AgentEventKind::AssistantDelta {
                text: "using key sk-ant-api03-verysecret123456".into(),
                is_thinking: false,
            },
        ],
        succeed: false,
        output: String::new(),
        error_kind: Some(FailureKind::RateLimit),
        error_message: Some("429 rate_limit".into()),
        files_to_write: vec![],
    });

    agy.push_behavior(MockBehavior::Scripted {
        events: vec![
            AgentEventKind::ToolCallStarted {
                call_id: Some("a1".into()),
                tool_name: "read_file".into(),
                input_summary: "README.md".into(),
                command: None,
                file_path: Some("README.md".into()),
                old_text: None,
                new_text: None,
                input_json: None,
            },
            AgentEventKind::ToolCallFinished {
                call_id: Some("a1".into()),
                tool_name: "read_file".into(),
                ok: true,
                output_summary: "read 10 bytes".into(),
                duration_ms: Some(5),
                test_results: None,
            },
        ],
        succeed: true,
        output: "completed on antigravity".into(),
        error_kind: None,
        error_message: None,
        files_to_write: vec![("done.txt".into(), "ok\n".into())],
    });

    let engine = setup_engine(&home, vec![claude, agy]);
    engine.refresh_provider_health().await.unwrap();

    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::PreferClaude, None))
        .unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.attempt_count, 2);

    let events = engine.storage.list_execution_events(&t.id, 0, 100).unwrap();
    assert!(events.len() >= 6, "expected events across both attempts");
    // Monotonic seq
    for pair in events.windows(2) {
        assert!(pair[0].seq < pair[1].seq);
    }

    // Secret redaction check
    let serialized = format!("{events:?}");
    assert!(!serialized.contains("secret_tok_999"));
    assert!(!serialized.contains("verysecret123456"));
    assert!(serialized.contains("[REDACTED]"));

    // Handoff marker between attempt 1 (claude) and attempt 2 (antigravity)
    assert!(events.iter().any(|e| matches!(
        &e.kind,
        AgentEventKind::HandoffTriggered { from_provider, .. } if *from_provider == ProviderId::ClaudeCode
    )));
    assert!(
        events
            .iter()
            .any(|e| e.attempt_number == 2 && e.provider == ProviderId::Antigravity)
    );

    // Executions recorded with provider_session_id and finished_at
    let execs = engine.storage.list_executions(Some(&t.id)).unwrap();
    assert_eq!(execs.len(), 2);
    assert_eq!(execs[0].status, ExecutionStatus::Failed);
    assert!(execs[0].provider_session_id.is_some());
    assert!(execs[0].finished_at.is_some());
    assert_eq!(execs[1].status, ExecutionStatus::Succeeded);
    assert!(execs[1].provider_session_id.is_some());
    assert!(execs[1].finished_at.is_some());
}

fn no_op() -> MockBehavior {
    MockBehavior::Succeed {
        output: "I was not allowed to edit files.".into(),
        files_to_write: vec![],
    }
}

#[tokio::test]
async fn clean_exit_without_changes_blocks_instead_of_review() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();
    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    claude.push_behavior(no_op());
    let engine = setup_engine(&home, vec![claude.clone()]);
    engine.refresh_provider_health().await.unwrap();

    let mut spec = make_spec(&repo, RoutingPolicy::Balanced, None);
    spec.acceptance_criteria.clear();
    let t = engine.submit_task(&spec).unwrap();
    let blocked = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(blocked.state, TaskState::Blocked);
    assert_eq!(blocked.blocked_reason, Some(BlockedReason::NoChanges));
    assert!(
        blocked
            .last_error
            .unwrap()
            .contains("without changing any files")
    );

    // The next attempt edits a file (mock default), so the task reaches review normally.
    engine.resume_task(&t.id).unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.last_error, None);

    // A follow-up that changes nothing keeps the earlier work reviewable, but says so.
    engine
        .request_changes(&t.id, "please also add docs")
        .unwrap();
    claude.push_behavior(no_op());
    let noop = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(noop.state, TaskState::ReviewRequired);
    assert!(noop.last_error.unwrap().contains("earlier attempts"));
}

#[tokio::test]
async fn text_only_roles_reach_review_without_changes() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();
    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    claude.push_behavior(no_op());
    let engine = setup_engine(&home, vec![claude]);
    engine.refresh_provider_health().await.unwrap();

    let mut spec = make_spec(&repo, RoutingPolicy::Balanced, None);
    spec.role = AgentRole::Reviewer;
    spec.acceptance_criteria.clear();
    let t = engine.submit_task(&spec).unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.last_error, None);
}

#[tokio::test]
async fn run_cut_short_after_edits_reaches_review_with_a_warning() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));
    agy.push_behavior(MockBehavior::Scripted {
        events: vec![],
        succeed: true,
        output: "partial".into(),
        error_kind: None,
        error_message: Some("antigravity stopped before finishing".into()),
        files_to_write: vec![("part1.txt".into(), "partial\n".into())],
    });
    let engine = setup_engine(&home, vec![agy]);
    engine.refresh_provider_health().await.unwrap();

    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::Balanced, None))
        .unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
    let warning = done.last_error.unwrap();
    assert!(warning.contains("stopped before finishing"), "{warning}");
    assert!(warning.contains("may be incomplete"), "{warning}");
}

fn say(text: &str) -> AgentEventKind {
    AgentEventKind::AssistantDelta {
        text: text.into(),
        is_thinking: false,
    }
}

fn run_tests(call_id: &str, output: &str, ok: bool) -> [AgentEventKind; 2] {
    [
        AgentEventKind::ToolCallStarted {
            call_id: Some(call_id.into()),
            tool_name: "Bash".into(),
            input_summary: "cargo test".into(),
            command: Some("cargo test".into()),
            file_path: None,
            old_text: None,
            new_text: None,
            input_json: None,
        },
        AgentEventKind::ToolCallFinished {
            call_id: Some(call_id.into()),
            tool_name: "Bash".into(),
            ok,
            output_summary: "running 3 tests".into(),
            duration_ms: None,
            test_results: parse_test_output(output),
        },
    ]
}

fn stopped_by(kind: FailureKind, events: Vec<AgentEventKind>, file: &str) -> MockBehavior {
    MockBehavior::Scripted {
        events,
        succeed: false,
        output: String::new(),
        error_kind: Some(kind),
        error_message: Some("usage limit reached".into()),
        files_to_write: vec![(file.into(), "partial\n".into())],
    }
}

#[tokio::test]
async fn mid_task_handoffs_carry_work_tests_and_criteria_to_every_later_agent() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();
    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let codex = Arc::new(MockProvider::new(ProviderId::Codex));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));

    let mut events = vec![say("STEADLOOP DONE: added the par")];
    events.push(say("ser\nSTEADLOOP CRITERION 1 MET: parser tests pass\n"));
    events.extend(run_tests(
        "c1",
        "test cli::help ... FAILED\ntest result: FAILED. 2 passed; 1 failed;",
        false,
    ));
    events.push(say("STEADLOOP CRITERION 2 NOT MET: help text is missing\n\
         Next I will write the help text with key sk-ant-api03-verysecret123456."));
    claude.push_behavior(stopped_by(FailureKind::RateLimit, events, "parser.rs"));
    // The second agent stops before it does anything, which must not lose Claude's progress.
    codex.push_behavior(stopped_by(
        FailureKind::AuthError,
        vec![say("Please log in.")],
        "parser.rs",
    ));

    let engine = setup_engine(&home, vec![claude.clone(), codex.clone(), agy.clone()]);
    engine.refresh_provider_health().await.unwrap();
    engine
        .set_provider_disabled(&ProviderId::Antigravity, true)
        .unwrap();
    let mut spec = make_spec(&repo, RoutingPolicy::PreferClaude, None);
    spec.acceptance_criteria = vec![
        "parser works".into(),
        "--help is documented".into(),
        "changelog updated".into(),
    ];
    let t = engine.submit_task(&spec).unwrap();
    let blocked = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(blocked.state, TaskState::Blocked);
    engine
        .set_provider_disabled(&ProviderId::Antigravity, false)
        .unwrap();
    engine.refresh_provider_health().await.unwrap();
    engine.resume_task(&t.id).unwrap();
    let done = engine.run_task_to_settlement(&t.id).await.unwrap();
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.assigned_provider, Some(ProviderId::Antigravity));

    let first = &claude.seen_prompts()[0];
    assert!(first.contains("STEADLOOP CRITERION <number> MET"));
    assert!(!first.contains("HANDOFF CHECKPOINT"));

    for prompt in [&codex.seen_prompts()[0], &agy.seen_prompts()[0]] {
        for expected in [
            "HANDOFF CHECKPOINT",
            "may be incomplete",
            "- added the parser\n",
            "- FAILED: `cargo test` (2 passed, 1 failed; failing: cli::help)\n",
            "1. MET: parser works (parser tests pass)\n",
            "2. NOT MET: --help is documented (help text is missing)\n",
            "3. NOT REPORTED: changelog updated\n",
            "> Next I will write the help text",
            "parser.rs",
        ] {
            assert!(
                prompt.contains(expected),
                "missing {expected:?} in:\n{prompt}"
            );
        }
        assert!(!prompt.contains("verysecret123456"));
        assert!(!prompt.contains("Please log in."));
    }

    let cps = engine.storage.list_checkpoints(&t.id).unwrap();
    assert_eq!(cps.len(), 2);
    assert_eq!(cps[0].progress, cps[1].progress);
    let run = &cps[0].progress.last_test_results[0];
    assert_eq!(run.outcome, TestOutcome::Failed);
    assert_eq!(run.provider, ProviderId::ClaudeCode);
    let met = &cps[0].progress.criteria[0];
    assert_eq!(met.state, CriterionState::Met);
    assert_eq!(met.reported_by, Some(ProviderId::ClaudeCode));
    assert!(cps[0].completed_summary.contains("added the parser"));
    assert!(cps[0].remaining_work.contains("changelog updated"));
    assert!(!cps[0].remaining_work.contains("parser works"));
}

#[tokio::test]
async fn handoff_after_a_reviewed_run_uses_the_newest_progress() {
    let home = TempDir::new().unwrap();
    let repo = init_git_repo();
    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    let agy = Arc::new(MockProvider::new(ProviderId::Antigravity));
    claude.push_behavior(stopped_by(
        FailureKind::RateLimit,
        run_tests("c1", "test result: FAILED. 2 passed; 1 failed;", false).into(),
        "part1.txt",
    ));
    agy.push_behavior(MockBehavior::Scripted {
        events: run_tests("a1", "test result: ok. 3 passed; 0 failed;", true).into(),
        succeed: true,
        output: "done".into(),
        error_kind: None,
        error_message: None,
        files_to_write: vec![("part2.txt".into(), "done\n".into())],
    });

    let engine = setup_engine(&home, vec![claude, agy.clone()]);
    engine.refresh_provider_health().await.unwrap();
    let t = engine
        .submit_task(&make_spec(&repo, RoutingPolicy::PreferClaude, None))
        .unwrap();
    engine.run_task_to_settlement(&t.id).await.unwrap();
    engine.request_changes(&t.id, "add docs").unwrap();
    engine.run_task_to_settlement(&t.id).await.unwrap();

    let prompts = agy.seen_prompts();
    assert!(prompts[0].contains("- FAILED: `cargo test` (2 passed, 1 failed)"));
    assert!(prompts[1].contains("- PASSED: `cargo test` (3 passed, 0 failed)"));
    assert!(!prompts[1].contains("- FAILED"));
}

#[tokio::test]
async fn review_names_the_criteria_that_were_not_confirmed() {
    for (reply, expected) in [
        (
            "STEADLOOP CRITERION 1 MET: cargo test passes\n\
             STEADLOOP CRITERION 2 NOT MET: could not run cargo clippy\n",
            Some(
                "The agent confirmed 1 of 3 acceptance criteria (reported as not met: 2; not \
                 reported: 3).",
            ),
        ),
        (
            "STEADLOOP CRITERION 1 MET: a\nSTEADLOOP CRITERION 2 MET: b\n\
             STEADLOOP CRITERION 3 MET: c\n",
            None,
        ),
    ] {
        let home = TempDir::new().unwrap();
        let repo = init_git_repo();
        let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        claude.push_behavior(MockBehavior::Succeed {
            output: reply.into(),
            files_to_write: vec![("part1.txt".into(), "done\n".into())],
        });
        let engine = setup_engine(&home, vec![claude]);
        engine.refresh_provider_health().await.unwrap();
        let mut spec = make_spec(&repo, RoutingPolicy::Balanced, None);
        spec.acceptance_criteria = vec!["tests".into(), "clippy".into(), "docs".into()];
        let t = engine.submit_task(&spec).unwrap();
        let done = engine.run_task_to_settlement(&t.id).await.unwrap();
        assert_eq!(done.state, TaskState::ReviewRequired);
        assert_eq!(done.last_error.as_deref(), expected);

        let approved = engine.approve_task(&t.id).unwrap();
        assert_eq!(approved.last_error, None);
    }
}
