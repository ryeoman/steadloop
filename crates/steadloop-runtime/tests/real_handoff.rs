//! Hands one task from one real, signed-in agent CLI to another. Uses subscription quota, so it
//! only runs on request:
//! `FIRST=claude SECOND=codex cargo test -p steadloop-runtime --test real_handoff -- --ignored --nocapture`
//! `FIRST` and `SECOND` accept `claude`, `codex`, `agy`, and the id of any ready-made agent file.

use std::{path::Path, process::Command, sync::Arc, time::Duration};
use steadloop_core::*;
use steadloop_providers::*;
use steadloop_runtime::RuntimeEngine;
use steadloop_storage::Storage;

fn provider(name: &str, home: &Path) -> (ProviderId, Arc<dyn AgentProvider>) {
    match name {
        "claude" => (
            ProviderId::ClaudeCode,
            Arc::new(ClaudeCodeAdapter::default()),
        ),
        "codex" => (ProviderId::Codex, Arc::new(CodexAdapter::default())),
        "agy" => (
            ProviderId::Antigravity,
            Arc::new(AntigravityAdapter::default()),
        ),
        // Goes through a file on disk, as it does for a user.
        added => {
            let template = agent_template(added).expect("a built-in or ready-made agent");
            std::fs::create_dir_all(agents_dir(home)).unwrap();
            std::fs::write(agents_dir(home).join(format!("{added}.toml")), template).unwrap();
            let id = ProviderId::parse(added);
            let agent = AgentFiles::load(home).get(&id).unwrap().clone();
            (id, Arc::new(acp::AcpAdapter::new(agent)))
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs real agent CLIs"]
async fn real_handoff() {
    let first = std::env::var("FIRST").unwrap();
    let second = std::env::var("SECOND").unwrap();
    let home = tempfile::TempDir::new().unwrap();
    let repo = tempfile::TempDir::new().unwrap();
    let p = repo.path().canonicalize().unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let o = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    git(&p, &["init", "-b", "main"]);
    git(&p, &["config", "user.email", "t@example.com"]);
    git(&p, &["config", "user.name", "T"]);
    std::fs::write(p.join("README.md"), "# scratch\n").unwrap();
    git(&p, &["add", "."]);
    git(&p, &["commit", "-m", "init"]);

    let (a, pa) = provider(&first, home.path());
    let (b, pb) = provider(&second, home.path());
    let mut cfg = SteadloopConfig::for_home(home.path());
    cfg.execution_timeout_secs = 300;
    let storage = Storage::open(&cfg.db_path).unwrap();
    // Only the first agent is routable at the start; the handoff names the second.
    let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![pa, pb]));
    engine.refresh_provider_health().await.unwrap();
    engine.set_provider_disabled(&b, true).unwrap();
    let files: Vec<String> = (1..=8).map(|i| format!("step{i}.txt")).collect();
    let task = engine.submit_task(&TaskSpec {
        title: "Write eight step files".into(),
        prompt: "Create step1.txt to step8.txt in the current directory, in order. stepN.txt holds one line: your agent product name, then 'wrote step N'. Use your file editing tool with a separate edit for each file, never several files in one edit and never through a shell command. Keep going in this run until all eight files exist; do not stop early. Do not commit. Leave step files that already exist unchanged.".into(),
        role: AgentRole::Coder, complexity: TaskComplexity::Low, effort: EffortLevel::Low,
        repo_path: p.clone(), base_branch: Some("main".into()),
        routing_policy: RoutingPolicy::Balanced, idempotency_key: None,
        acceptance_criteria: vec!["step1.txt to step8.txt all exist".into()], depends_on: vec![],
    }).unwrap();
    let wt = p.join(".steadloop/worktrees").join(task.id.as_str());
    let (e2, id2) = (engine.clone(), task.id.clone());
    let run = tokio::spawn(async move { e2.run_task_to_settlement(&id2).await });
    for _ in 0..2400 {
        if wt.join("step2.txt").exists() || run.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    engine.set_provider_disabled(&b, false).unwrap();
    let h = engine.handoff_task(&task.id, Some(b.as_str()), Some("real handoff test"));
    println!("HANDOFF {a:?} -> {b:?}: {:?}", h.map(|t| t.state));
    let done = run.await.unwrap().unwrap();
    println!(
        "STATE {:?} blocked={:?} err={:?} lineage={:?}",
        done.state, done.blocked_reason, done.last_error, done.provider_lineage
    );
    for f in &files {
        println!("{f}: {:?}", std::fs::read_to_string(wt.join(f)));
    }
    // Shows whether the first agent wrote its progress notes, and what the second one was told.
    for cp in engine.storage.list_checkpoints(&task.id).unwrap() {
        println!("CHECKPOINT PROGRESS {:#?}", cp.progress);
    }
    println!("WORKTREE STATUS\n{}", git(&wt, &["status", "--porcelain"]));
    println!("MAIN STATUS\n{}", git(&p, &["status", "--porcelain"]));
    for x in engine.storage.list_executions(Some(&task.id)).unwrap() {
        println!(
            "EXEC {:?} {:?} {:?} {}ms {:.600}",
            x.provider, x.status, x.failure_kind, x.duration_ms, x.output
        );
    }
    let (log, _) = engine.read_task_logs(&task.id, 0).unwrap();
    println!(
        "LOG TAIL\n{}",
        log.lines()
            .rev()
            .take(15)
            .map(|l| l.chars().take(400).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_eq!(done.state, TaskState::ReviewRequired);
    assert!(files.iter().all(|f| wt.join(f).exists()));
}
