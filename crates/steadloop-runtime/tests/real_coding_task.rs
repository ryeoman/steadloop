//! Gives a real coding task on Steadloop's own code to one signed-in agent CLI, ends it mid-task
//! with a simulated usage limit, and checks what the agent that takes over delivers. Uses
//! subscription quota, so it only runs on request:
//! `FIRST=claude SECOND=codex LIMIT_WHEN=files:2 OUT_DIR=/tmp/out cargo test -p steadloop-runtime --test real_coding_task -- --ignored --nocapture`
//! See `coding_task/limited_cli.py` for `LIMIT_WHEN`. The files in `OUT_DIR` hold the details.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use steadloop_core::*;
use steadloop_providers::*;
use steadloop_runtime::RuntimeEngine;
use steadloop_storage::Storage;

/// The code the task was written for, before anyone did the task.
const TASK_BASE: &str = "9b9f4399cc73c2e18c67c9d9211fa1972b3a4c7a";

fn provider(name: &str, binary: String) -> (ProviderId, Arc<dyn AgentProvider>) {
    match name {
        "claude" => (
            ProviderId::ClaudeCode,
            Arc::new(ClaudeCodeAdapter { binary }),
        ),
        "codex" => (ProviderId::Codex, Arc::new(CodexAdapter { binary })),
        "agy" => (
            ProviderId::Antigravity,
            Arc::new(AntigravityAdapter { binary }),
        ),
        other => panic!("unknown agent: {other}"),
    }
}

fn run(dir: &Path, program: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(program)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text.into_owned())
}

/// Lines that a patch adds, without blank lines and lone brackets.
fn added_lines(patch: &str) -> HashSet<&str> {
    patch
        .lines()
        .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
        .map(|l| l[1..].trim())
        .filter(|l| l.len() > 3)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs real agent CLIs"]
async fn real_coding_task() {
    let first = std::env::var("FIRST").unwrap();
    let second = std::env::var("SECOND").unwrap();
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::create_dir_all(&out_dir).unwrap();
    let snapshot = out_dir.join("at-limit.patch");
    // SAFETY: nothing else in this test binary reads or writes the environment.
    unsafe {
        std::env::set_var("REAL_CLI", &first);
        std::env::set_var("LIMIT_SNAPSHOT", &snapshot);
    }

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/coding_task");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let home = tempfile::TempDir::new().unwrap();
    let repo = tempfile::TempDir::new().unwrap();
    let p = repo.path().canonicalize().unwrap();
    // A fresh history, so that no agent can find this test or a later fix in it.
    let archive = home.path().join("base.tar");
    let archive = archive.to_str().unwrap();
    assert!(run(&source, "git", &["archive", "-o", archive, TASK_BASE]).0);
    assert!(run(&p, "tar", &["xf", archive]).0);
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "t@example.com"],
        vec!["config", "user.name", "T"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        assert!(run(&p, "git", &args).0);
    }

    let wrapper = fixtures.join("limited_cli.py").display().to_string();
    let (a, pa) = provider(&first, wrapper);
    let (b, pb) = provider(&second, second.clone());
    let cfg = SteadloopConfig::for_home(home.path());
    let storage = Storage::open(&cfg.db_path).unwrap();
    let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![pa, pb]));
    engine.refresh_provider_health().await.unwrap();
    // Makes sure that the task starts with the first agent. After that, routing is Steadloop's.
    engine.set_provider_disabled(&b, true).unwrap();
    let task = engine
        .submit_task(&TaskSpec {
            title: "Wait until a usage limit really ends".into(),
            prompt: std::fs::read_to_string(fixtures.join("prompt.md")).unwrap(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Medium,
            effort: EffortLevel::Medium,
            repo_path: p.clone(),
            base_branch: Some("main".into()),
            routing_policy: RoutingPolicy::Balanced,
            idempotency_key: None,
            acceptance_criteria: vec![
                "limit_reset_at finds every form listed in the task".into(),
                "limit_reset_at returns None for missing, past and far-off times, and never panics"
                    .into(),
                "a rate-limited provider cools down until the time in the message, for at least 30 seconds, and for rate_limit_cooldown_secs without one".into(),
                "new tests cover both parts, and `cargo test -p steadloop-providers -p steadloop-runtime` passes".into(),
                "`cargo clippy -p steadloop-providers -p steadloop-runtime --all-targets -- -D warnings` and `cargo fmt --check` pass".into(),
                "docs/EXECUTION-LIFECYCLE.md matches the new cooldown behaviour".into(),
            ],
            depends_on: vec![],
        })
        .unwrap();
    let wt = p.join(".steadloop/worktrees").join(task.id.as_str());
    let (e2, id2) = (engine.clone(), task.id.clone());
    let work = tokio::spawn(async move { e2.run_task_to_settlement(&id2).await });
    while engine.get_live_session(&task.id).await.is_none() && !work.is_finished() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    engine.set_provider_disabled(&b, false).unwrap();
    let done = work.await.unwrap().unwrap();

    // Save everything before checking anything.
    run(&wt, "git", &["add", "-A"]);
    let final_patch = run(&wt, "git", &["diff", "--cached", "HEAD"]).1;
    std::fs::write(out_dir.join("final.patch"), &final_patch).unwrap();
    let checkpoints = engine.storage.list_checkpoints(&task.id).unwrap();
    std::fs::write(
        out_dir.join("checkpoints.txt"),
        format!("{checkpoints:#?}\n"),
    )
    .unwrap();
    let mut events = String::new();
    let mut seq = 0;
    loop {
        let page = engine
            .storage
            .list_execution_events(&task.id, seq, 1000)
            .unwrap();
        let Some(last) = page.last() else { break };
        seq = last.seq;
        for e in &page {
            events.push_str(&format!("{} {} {:?}\n", e.timestamp, e.provider, e.kind));
        }
    }
    std::fs::write(out_dir.join("events.txt"), events).unwrap();
    let (log, _) = engine.read_task_logs(&task.id, 0).unwrap();
    std::fs::write(out_dir.join("raw.log"), log).unwrap();

    println!(
        "STATE {:?} blocked={:?} err={:?} lineage={:?}",
        done.state, done.blocked_reason, done.last_error, done.provider_lineage
    );
    let executions = engine.storage.list_executions(Some(&task.id)).unwrap();
    for x in &executions {
        println!(
            "EXEC {:?} {:?} {:?} {}s\n{}\n",
            x.provider,
            x.status,
            x.failure_kind,
            x.duration_ms / 1000,
            x.output.chars().take(3000).collect::<String>()
        );
    }
    for cp in &checkpoints {
        println!("CHECKPOINT PROGRESS {:#?}\n{}", cp.progress, cp.diff_stat);
    }
    let at_limit = std::fs::read_to_string(&snapshot).unwrap_or_default();
    let (before, after) = (added_lines(&at_limit), added_lines(&final_patch));
    println!(
        "SURVIVED {} of {} lines the first agent had added; {} added lines in the end",
        before.intersection(&after).count(),
        before.len(),
        after.len()
    );

    let packages = ["-p", "steadloop-providers", "-p", "steadloop-runtime"];
    let check = |name: &str, args: &[&str]| {
        let (ok, text) = run(&wt, "cargo", args);
        std::fs::write(out_dir.join(format!("{name}.txt")), text).unwrap();
        println!("CHECK {name}: {}", if ok { "pass" } else { "FAIL" });
        ok
    };
    let fmt = check("fmt", &["fmt", "--all", "--check"]);
    let clippy = check(
        "clippy",
        &[
            &["clippy"],
            &packages[..],
            &["--all-targets", "--", "-D", "warnings"],
        ]
        .concat(),
    );
    let tests = check(
        "tests",
        &[&["test", "--no-fail-fast"], &packages[..]].concat(),
    );
    for (krate, file) in [
        ("steadloop-providers", "acceptance_providers.rs"),
        ("steadloop-runtime", "acceptance_runtime.rs"),
    ] {
        let dir = wt.join("crates").join(krate).join("tests");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(fixtures.join(file), dir.join("acceptance.rs")).unwrap();
    }
    let acceptance = check(
        "acceptance",
        &[
            &["test", "--no-fail-fast"],
            &packages[..],
            &["--test", "acceptance"],
        ]
        .concat(),
    );

    assert_eq!(done.state, TaskState::ReviewRequired);
    assert_eq!(
        executions
            .iter()
            .map(|x| &x.provider)
            .collect::<HashSet<_>>(),
        HashSet::from([&a, &b]),
        "the task did not change agents"
    );
    assert!(fmt && clippy && tests && acceptance);
}
