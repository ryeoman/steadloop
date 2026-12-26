use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use steadloop_core::{
    AgentRole, EffortLevel, ProviderId, ProviderState, RoutingPolicy, SteadloopConfig,
    SteadloopError, TaskComplexity, TaskSpec, TaskState,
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
    assert_eq!(done.handoff_count, 1);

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

    let recovered = engine.reconcile_on_startup().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, TaskState::Handoff);

    let cp = engine.storage.latest_checkpoint(&t.id).unwrap().unwrap();
    assert!(
        cp.changed_files
            .contains(&PathBuf::from("crash_partial.txt"))
    );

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
