//! Steadloop runs the project's own setup and check commands instead of trusting the agent.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use steadloop_core::{
    AgentEventKind, AgentRole, BlockedReason, CheckKind, CheckOutcome, CheckRun, EffortLevel,
    FailureKind, ProviderId, RoutingPolicy, SteadloopConfig, TaskComplexity, TaskRecord, TaskSpec,
    TaskState,
};
use steadloop_providers::{MockBehavior, MockProvider};
use steadloop_runtime::RuntimeEngine;
use steadloop_storage::Storage;
use tempfile::TempDir;

struct Fixture {
    engine: Arc<RuntimeEngine>,
    claude: Arc<MockProvider>,
    codex: Arc<MockProvider>,
    repo: TempDir,
    _home: TempDir,
}

impl Fixture {
    async fn new(setup: Option<&str>, check: Option<&str>) -> Self {
        let home = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
            &["commit", "--allow-empty", "-m", "init"],
        ] {
            let out = Command::new("git")
                .current_dir(repo.path())
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        let codex = Arc::new(MockProvider::new(ProviderId::Codex));
        let cfg = SteadloopConfig::for_home(home.path());
        let storage = Storage::open(&cfg.db_path).unwrap();
        let engine = RuntimeEngine::new(cfg, storage, vec![claude.clone(), codex.clone()]);
        engine.refresh_provider_health().await.unwrap();
        let project = engine.add_project("app", repo.path(), None).unwrap();
        engine
            .set_project_checks(project.id.as_str(), setup, check)
            .unwrap();
        Self {
            engine: Arc::new(engine),
            claude,
            codex,
            repo,
            _home: home,
        }
    }

    fn submit(&self, role: AgentRole) -> TaskRecord {
        self.engine
            .submit_task(&TaskSpec {
                title: "Build feature X".into(),
                prompt: "Implement feature X".into(),
                role,
                complexity: TaskComplexity::Medium,
                effort: EffortLevel::Medium,
                repo_path: self.repo.path().to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::PreferClaude,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap()
    }

    async fn run(&self, task: &TaskRecord) -> TaskRecord {
        self.engine.run_task_to_settlement(&task.id).await.unwrap()
    }

    fn runs(&self, task: &TaskRecord, kind: CheckKind) -> Vec<CheckRun> {
        self.engine
            .storage
            .list_execution_events(&task.id, 0, 1000)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                AgentEventKind::CheckFinished { run } if run.kind == kind => Some(run),
                _ => None,
            })
            .collect()
    }
}

fn writes(file: &str) -> MockBehavior {
    MockBehavior::Succeed {
        output: "all tests pass".into(),
        files_to_write: vec![(file.into(), "x\n".into())],
    }
}

const NEEDS_FIX: &str =
    "test -f fix.txt || { echo 'test result: FAILED. 4 passed; 1 failed;'; exit 1; }";

#[tokio::test]
async fn failed_checks_go_back_to_the_same_agent_until_they_pass() {
    let f = Fixture::new(None, Some(NEEDS_FIX)).await;
    f.claude.push_behavior(writes("feature.txt"));
    f.claude.push_behavior(writes("fix.txt"));
    let task = f.submit(AgentRole::Coder);
    let done = f.run(&task).await;

    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.last_error, None);
    assert_eq!(done.attempt_count, 2);
    assert_eq!(done.handoff_count, 0);
    assert!(f.codex.seen_prompts().is_empty());
    let prompts = f.claude.seen_prompts();
    assert!(prompts[0].contains(NEEDS_FIX));
    assert!(!prompts[0].contains("Last Checks Run"));
    assert!(prompts[1].contains("Checks failed: `test -f fix.txt"));
    assert!(prompts[1].contains("What the checks ask for is part of this task"));
    assert!(prompts[1].contains("(exit status 1; 4 passed, 1 failed)"));
    assert!(prompts[1].contains("> test result: FAILED. 4 passed; 1 failed;\n"));

    let runs = f.runs(&task, CheckKind::Check);
    let outcomes: Vec<_> = runs.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [CheckOutcome::Failed, CheckOutcome::Passed]);
    assert_eq!(runs[1].attempt_number, 2);
}

#[tokio::test]
async fn repairs_stop_at_the_limit_and_a_follow_up_gets_new_tries() {
    let f = Fixture::new(None, Some("echo broken; exit 1")).await;
    let task = f.submit(AgentRole::Coder);
    let done = f.run(&task).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.attempt_count, 3);
    assert_eq!(
        done.last_error.as_deref(),
        Some(
            "Checks failed: `echo broken; exit 1` (exit status 1). An agent already tried to fix \
             this 2 time(s)."
        )
    );

    f.engine.request_changes(&task.id, "try harder").unwrap();
    assert_eq!(f.run(&task).await.attempt_count, 6);
}

#[tokio::test]
async fn an_agent_that_changes_nothing_after_a_failure_is_not_asked_again() {
    let f = Fixture::new(None, Some("exit 1")).await;
    f.claude.push_behavior(writes("feature.txt"));
    f.claude.push_behavior(MockBehavior::Succeed {
        output: "this failure is not mine".into(),
        files_to_write: vec![],
    });
    let done = f.run(&f.submit(AgentRole::Coder)).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.attempt_count, 2);
    let note = done.last_error.unwrap();
    assert!(note.contains("finished without changing any files"));
    assert!(note.contains("Checks failed: `exit 1`"));
}

#[tokio::test]
async fn a_check_that_cannot_start_is_not_the_agents_fault() {
    let f = Fixture::new(None, Some("no-such-tool-here test")).await;
    let done = f.run(&f.submit(AgentRole::Coder)).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.attempt_count, 1);
    assert!(done.last_error.unwrap().contains("Checks could not run"));
}

#[tokio::test]
async fn the_next_agent_sees_failed_checks_after_a_handoff() {
    let f = Fixture::new(None, Some(NEEDS_FIX)).await;
    f.claude.push_behavior(writes("feature.txt"));
    f.claude.push_behavior(MockBehavior::Fail {
        kind: FailureKind::RateLimit,
        message: "usage limit reached".into(),
        files_to_write: vec![],
    });
    f.codex.push_behavior(writes("fix.txt"));
    let done = f.run(&f.submit(AgentRole::Coder)).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.assigned_provider, Some(ProviderId::Codex));
    assert_eq!(done.last_error, None);
    assert!(f.codex.seen_prompts()[0].contains("Checks failed: `test -f fix.txt"));
}

#[tokio::test]
async fn checks_only_run_when_they_are_set_and_there_is_work_to_check() {
    let f = Fixture::new(None, None).await;
    let task = f.submit(AgentRole::Coder);
    let done = f.run(&task).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert!(f.runs(&task, CheckKind::Check).is_empty());
    assert!(!f.claude.seen_prompts()[0].contains("Project Checks"));

    let f = Fixture::new(None, Some("exit 1")).await;
    f.claude.push_behavior(MockBehavior::Succeed {
        output: "here is what I found".into(),
        files_to_write: vec![],
    });
    let task = f.submit(AgentRole::Researcher);
    let done = f.run(&task).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(done.last_error, None);
    assert!(f.runs(&task, CheckKind::Check).is_empty());
}

#[tokio::test]
async fn setup_runs_once_before_the_agent_and_blocks_the_task_if_it_fails() {
    let f = Fixture::new(Some("echo no network; exit 7"), Some(NEEDS_FIX)).await;
    let task = f.submit(AgentRole::Coder);
    let blocked = f.run(&task).await;
    assert_eq!(blocked.state, TaskState::Blocked);
    assert_eq!(blocked.blocked_reason, Some(BlockedReason::SetupFailed));
    assert!(blocked.last_error.unwrap().contains("(exit status 7)"));
    assert!(f.claude.seen_prompts().is_empty());

    let project = &f.engine.storage.list_projects().unwrap()[0];
    f.engine
        .set_project_checks(project.id.as_str(), Some("mkdir deps"), None)
        .unwrap();
    f.claude.push_behavior(writes("feature.txt"));
    f.claude.push_behavior(writes("fix.txt"));
    f.engine.resume_task(&task.id).unwrap();
    let done = f.run(&task).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert!(done.worktree_path.unwrap().join("deps").exists());
    // `mkdir deps` would fail if the repair attempt had run it again.
    assert_eq!(f.runs(&task, CheckKind::Setup).len(), 2);

    let events = f
        .engine
        .storage
        .list_execution_events(&task.id, 0, 10)
        .unwrap();
    assert!(matches!(events[0].kind, AgentEventKind::UserMessage { .. }));
}

#[tokio::test]
async fn a_dependent_task_builds_on_approved_but_unmerged_work() {
    let f = Fixture::new(None, None).await;
    f.claude.push_behavior(writes("x.txt"));
    f.claude.push_behavior(writes("y.txt"));
    let x = f.submit(AgentRole::Coder);
    let submit_dependent = || {
        f.engine
            .submit_task(&TaskSpec {
                title: "Build on X".into(),
                prompt: "Use X".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Medium,
                effort: EffortLevel::Medium,
                repo_path: f.repo.path().to_path_buf(),
                base_branch: Some("main".into()),
                routing_policy: RoutingPolicy::PreferClaude,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![x.id.clone()],
            })
            .unwrap()
    };
    let y = submit_dependent();
    f.run(&x).await;
    assert_eq!(f.run(&y).await.state, TaskState::Pending);
    f.engine.approve_task(&x.id).unwrap();

    let done = f.run(&y).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    let worktree = done.worktree_path.unwrap();
    assert!(worktree.join("x.txt").exists() && worktree.join("y.txt").exists());
    assert!(f.claude.seen_prompts()[1].contains("- Build feature X\n"));
    let warnings = f.engine.integration_check(&y.id).unwrap().warnings;
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("from 'Build feature X'")),
        "{warnings:?}"
    );

    // X's work alone is not work of the next task.
    f.claude.push_behavior(MockBehavior::Succeed {
        output: "nothing to do".into(),
        files_to_write: vec![],
    });
    let idle = f.run(&submit_dependent()).await;
    assert_eq!(idle.blocked_reason, Some(BlockedReason::NoChanges));

    // Main moves on in a way that X's work does not fit.
    std::fs::write(f.repo.path().join("x.txt"), "other\n").unwrap();
    for args in [&["add", "x.txt"][..], &["commit", "-m", "other x"]] {
        let git = Command::new("git")
            .current_dir(f.repo.path())
            .args(args)
            .output();
        assert!(git.unwrap().status.success());
    }
    let blocked = f.run(&submit_dependent()).await;
    assert_eq!(
        blocked.blocked_reason,
        Some(BlockedReason::DependencyConflict)
    );
}

#[tokio::test]
async fn listed_ignored_files_are_there_before_setup() {
    let f = Fixture::new(Some("grep -q A=1 .env"), None).await;
    std::fs::write(f.repo.path().join(".git/info/exclude"), ".env\nmissing\n").unwrap();
    std::fs::write(f.repo.path().join(".env"), "A=1\n").unwrap();
    let project = &f.engine.storage.list_projects().unwrap()[0];
    let set = |files: &[&str]| {
        let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
        f.engine
            .set_project_copy_files(project.id.as_str(), &files)
            .map(|p| p.copy_files)
    };
    assert!(set(&["../secret"]).is_err());
    assert!(set(&["tracked.txt"]).is_err());
    assert_eq!(
        set(&[" .env ", "", ".env", "missing"]).unwrap(),
        [".env", "missing"]
    );

    let task = f.submit(AgentRole::Coder);
    f.claude.push_behavior(writes("feature.txt"));
    let done = f.run(&task).await;
    assert_eq!(done.state, TaskState::ReviewRequired);
    f.engine.approve_task(&task.id).unwrap();
    let diff = f.engine.integration_check(&task.id).unwrap();
    assert!(!format!("{diff:?}").contains(".env"));
}

async fn wait_for(path: &Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} never appeared", path.display());
}

#[tokio::test]
async fn running_commands_can_be_cancelled_and_paused() {
    for (setup, check) in [
        (Some("touch started; sleep 60"), None),
        (None, Some("touch started; sleep 60")),
    ] {
        for pause in [false, true] {
            let f = Fixture::new(setup, check).await;
            let task = f.submit(AgentRole::Coder);
            let (engine, id) = (f.engine.clone(), task.id.clone());
            let run = tokio::spawn(async move { engine.run_task_to_settlement(&id).await });
            let worktrees = f.repo.path().join(".steadloop/worktrees");
            wait_for(&worktrees.join(task.id.as_str()).join("started")).await;
            if pause {
                f.engine.pause_task(&task.id).unwrap();
            } else {
                f.engine.cancel_task(&task.id).unwrap();
            }
            let ended = tokio::time::timeout(Duration::from_secs(20), run)
                .await
                .expect("the command was not stopped")
                .unwrap()
                .unwrap();
            if pause {
                assert_eq!(ended.blocked_reason, Some(BlockedReason::ManualPause));
            } else {
                assert_eq!(ended.state, TaskState::Cancelled);
            }
            assert_eq!(f.claude.seen_prompts().len(), usize::from(setup.is_none()));
        }
    }
}
