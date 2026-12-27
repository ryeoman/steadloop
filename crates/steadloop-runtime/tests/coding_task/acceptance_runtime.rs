//! Copied into the finished worktree by `real_coding_task.rs`. The agents never see it.
use chrono::Utc;
use std::{process::Command, sync::Arc};
use steadloop_core::*;
use steadloop_providers::{MockBehavior, MockProvider};
use steadloop_runtime::RuntimeEngine;
use steadloop_storage::Storage;

async fn cooldown_secs(message: &str) -> i64 {
    let home = tempfile::TempDir::new().unwrap();
    let repo = tempfile::TempDir::new().unwrap();
    for args in [
        "init -b main",
        "-c user.name=T -c user.email=t@example.com commit --allow-empty -m init",
    ] {
        let out = Command::new("git")
            .current_dir(repo.path())
            .args(args.split(' '))
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    let mut cfg = SteadloopConfig::for_home(home.path());
    cfg.rate_limit_cooldown_secs = 300;
    let storage = Storage::open(&cfg.db_path).unwrap();
    let claude = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
    claude.push_behavior(MockBehavior::Fail {
        kind: FailureKind::RateLimit,
        message: message.into(),
        files_to_write: vec![],
    });
    let engine = RuntimeEngine::new(cfg, storage, vec![claude]);
    engine.refresh_provider_health().await.unwrap();
    let task = engine
        .submit_task(&TaskSpec {
            title: "t".into(),
            prompt: "p".into(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Low,
            effort: EffortLevel::Low,
            repo_path: repo.path().to_path_buf(),
            base_branch: Some("main".into()),
            routing_policy: RoutingPolicy::Balanced,
            idempotency_key: None,
            acceptance_criteria: vec![],
            depends_on: vec![],
        })
        .unwrap();
    engine.run_task_to_settlement(&task.id).await.unwrap();
    let health = engine
        .storage
        .get_provider_health(&ProviderId::ClaudeCode)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, ProviderState::RateLimited);
    (health.cooldown_until.unwrap() - Utc::now()).num_seconds()
}

#[tokio::test]
async fn cooldown_follows_the_message() {
    let long = cooldown_secs("usage limit reached, try again in 2 hours").await;
    assert!((7_100..=7_200).contains(&long), "{long}");
    let floor = cooldown_secs("rate limit, try again in 5s").await;
    assert!((20..=31).contains(&floor), "{floor}");
    let fallback = cooldown_secs("HTTP 429 rate_limit exceeded").await;
    assert!((280..=300).contains(&fallback), "{fallback}");
}
