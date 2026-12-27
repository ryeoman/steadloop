use crate::{DependencyStatus, RuntimeEngine};
use chrono::Utc;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use steadloop_core::{BlockedReason, ProviderState, TaskId, TaskState};
use tokio::sync::{Semaphore, watch};

pub struct SchedulerLoop;

impl SchedulerLoop {
    pub fn spawn(
        engine: Arc<RuntimeEngine>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let sem = Arc::new(Semaphore::new(engine.config.max_concurrent_tasks.max(1)));
            let in_flight: Arc<Mutex<HashSet<TaskId>>> = Arc::new(Mutex::new(HashSet::new()));

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }

                let sleep_dur = Self::tick(&engine, &sem, &in_flight).await;

                if *shutdown_rx.borrow() {
                    break;
                }

                tokio::select! {
                    _ = engine.scheduler_notify.notified() => {}
                    _ = tokio::time::sleep(sleep_dur) => {}
                    res = shutdown_rx.changed() => {
                        if res.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        })
    }

    async fn tick(
        engine: &Arc<RuntimeEngine>,
        sem: &Arc<Semaphore>,
        in_flight: &Arc<Mutex<HashSet<TaskId>>>,
    ) -> Duration {
        let sweep = Duration::from_secs(engine.config.scheduler_sweep_secs.max(1));

        // 1. Check auto-resumable blocked tasks (CooldownWaiting / NoAvailableProvider only).
        let auto_resumable = engine
            .storage
            .list_auto_resumable_blocked_tasks()
            .unwrap_or_default();

        let mut health_records = engine.storage.list_provider_health().unwrap_or_default();
        let now = Utc::now();
        let has_expired_cooldown = health_records.iter().any(|h| {
            h.state == ProviderState::RateLimited
                && h.cooldown_until.is_some_and(|until| until <= now)
        });
        if !auto_resumable.is_empty() && has_expired_cooldown {
            if let Ok(refreshed) = engine.refresh_provider_health().await {
                health_records = refreshed.clone();
            } else {
                health_records = engine.storage.list_provider_health().unwrap_or_default();
            }
        }

        let mut still_blocked = false;
        for task in auto_resumable {
            let routable = engine
                .router
                .select_provider_with_override(&task, &health_records, &[], None)
                .is_ok();
            if !routable {
                still_blocked = true;
                continue;
            }

            if task.cooldown_retry_count >= engine.config.max_cooldown_resumes {
                let _ = engine.block_task_with_reason(
                    &task.id,
                    BlockedReason::MaxHandoffsReached,
                    Some("max cooldown resumes reached"),
                );
                continue;
            }

            if engine.storage.increment_cooldown_retry(&task.id).is_err() {
                continue;
            }

            let reason_str = task.blocked_reason.map(|r| r.as_str()).unwrap_or("unknown");
            let _ = engine.storage.append_audit_log(
                "task_auto_resumed",
                Some(task.id.as_str()),
                reason_str,
            );
            engine.append_task_log(
                &task.id,
                &format!("Auto-resumed from {reason_str} by scheduler."),
            );
            let _ = engine.transition_and_publish(
                &task.id,
                TaskState::Pending,
                None,
                None,
                None,
                false,
                false,
            );
        }

        // 2. Dispatch HANDOFF and ready PENDING tasks bounded by Semaphore.
        let mut dispatchable = engine
            .storage
            .list_tasks(Some(TaskState::Handoff))
            .unwrap_or_default();
        let pending = engine
            .storage
            .list_tasks(Some(TaskState::Pending))
            .unwrap_or_default();
        for task in pending {
            match engine.check_dependencies(&task) {
                Ok(DependencyStatus::Ready) => dispatchable.push(task),
                Ok(DependencyStatus::BlockedByFailed(dep_id)) => {
                    let _ = engine.block_task_with_reason(
                        &task.id,
                        BlockedReason::DependencyFailed,
                        Some(&format!("upstream dependency {dep_id} did not complete")),
                    );
                }
                Ok(DependencyStatus::Waiting(_)) | Err(_) => {}
            }
        }

        for task in dispatchable {
            let already_running = {
                in_flight
                    .lock()
                    .expect("in_flight poisoned")
                    .contains(&task.id)
            } || engine.is_task_active(&task.id);
            if already_running {
                continue;
            }

            let Ok(permit) = sem.clone().try_acquire_owned() else {
                break;
            };

            {
                in_flight
                    .lock()
                    .expect("in_flight poisoned")
                    .insert(task.id.clone());
            }

            let engine_clone = Arc::clone(engine);
            let in_flight_clone = Arc::clone(in_flight);
            let tid = task.id.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Err(e) = engine_clone.run_task_to_settlement(&tid).await {
                    engine_clone.append_task_log(&tid, &format!("scheduler execution failed: {e}"));
                }
                in_flight_clone
                    .lock()
                    .expect("in_flight poisoned")
                    .remove(&tid);
                engine_clone.notify_scheduler();
            });
        }

        // 3. Compute next wake interval: min(earliest_cooldown, scheduler_sweep_secs).
        if still_blocked {
            let now = Utc::now();
            if let Some(earliest) = health_records
                .iter()
                .filter(|h| h.state == ProviderState::RateLimited)
                .filter_map(|h| h.cooldown_until)
                .filter(|until| *until > now)
                .min()
                && let Ok(wait) = (earliest - now).to_std()
            {
                let padded = wait + Duration::from_millis(5);
                return sweep.min(padded);
            }
        }

        sweep
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as ChronoDuration, Utc};
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;
    use steadloop_core::{
        AgentRole, BlockedReason, EffortLevel, ProviderHealthRecord, ProviderId, ProviderState,
        RoutingPolicy, SteadloopConfig, TaskComplexity, TaskSpec, TaskState,
    };
    use steadloop_providers::{MockBehavior, MockProvider};
    use steadloop_storage::Storage;

    fn init_git_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("git command failed");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init"]);
        run(&["config", "user.email", "test@steadloop.dev"]);
        run(&["config", "user.name", "Steadloop Test"]);
        std::fs::write(dir.join("README.md"), "# test\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);
    }

    #[tokio::test]
    async fn scheduler_auto_resumes_cooldown_and_skips_human_gated_blocks() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        init_git_repo(&repo_dir);

        let mut cfg = SteadloopConfig::for_home(tmp.path().join("home"));
        cfg.scheduler_sweep_secs = 30;
        let storage = Storage::open_in_memory().unwrap();
        let mock = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        mock.push_behavior(MockBehavior::Succeed {
            output: "resumed ok".to_string(),
            files_to_write: vec![("out.txt".to_string(), "ok\n".to_string())],
        });
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![mock]));
        engine
            .storage
            .upsert_provider_health(&ProviderHealthRecord {
                provider: ProviderId::ClaudeCode,
                state: ProviderState::RateLimited,
                installed: true,
                authenticated: true,
                manually_disabled: false,
                cooldown_until: Some(Utc::now() + ChronoDuration::milliseconds(150)),
                consecutive_failures: 1,
                last_error: Some("rate limit".to_string()),
                last_checked_at: Some(Utc::now()),
            })
            .unwrap();

        let cooldown_task = engine
            .submit_task(&TaskSpec {
                title: "Cooldown Task".into(),
                prompt: "Do work".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir.clone(),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        engine
            .storage
            .transition_task(
                &cooldown_task.id,
                TaskState::Blocked,
                None,
                None,
                Some("cooldown"),
                false,
                false,
            )
            .unwrap();
        engine
            .storage
            .set_task_blocked_reason(&cooldown_task.id, Some(BlockedReason::CooldownWaiting))
            .unwrap();

        let manual_task = engine
            .submit_task(&TaskSpec {
                title: "Manual Pause Task".into(),
                prompt: "Wait for human".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir,
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        engine
            .storage
            .transition_task(
                &manual_task.id,
                TaskState::Blocked,
                None,
                None,
                Some("paused by user"),
                false,
                false,
            )
            .unwrap();
        engine
            .storage
            .set_task_blocked_reason(&manual_task.id, Some(BlockedReason::ManualPause))
            .unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = SchedulerLoop::spawn(Arc::clone(&engine), shutdown_rx);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let t = engine.storage.get_task(&cooldown_task.id).unwrap();
            if t.state == TaskState::ReviewRequired {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "cooldown task did not auto-resume and complete; state={:?}",
                    t.state
                );
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let manual_after = engine.storage.get_task(&manual_task.id).unwrap();
        assert_eq!(manual_after.state, TaskState::Blocked);
        assert_eq!(
            manual_after.blocked_reason,
            Some(BlockedReason::ManualPause)
        );

        let resumed_after = engine.storage.get_task(&cooldown_task.id).unwrap();
        // Clean Succeeded attempt resets cooldown_retry_count back to 0.
        assert_eq!(resumed_after.cooldown_retry_count, 0);

        let _ = shutdown_tx.send(true);
        let _ = handle.await;
    }

    #[tokio::test]
    async fn graceful_shutdown_drains_fast_task_and_preempts_slow_task_on_second_signal() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        init_git_repo(&repo_dir);

        let mut cfg = SteadloopConfig::for_home(tmp.path().join("home"));
        cfg.shutdown_drain_secs = 2;
        cfg.cancel_grace_secs = 1;
        let storage = Storage::open_in_memory().unwrap();
        let mock = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        mock.push_behavior(MockBehavior::DelaySucceed {
            delay_ms: 80,
            ignore_cancel: false,
            output: "fast ok".to_string(),
            files_to_write: vec![("fast.txt".to_string(), "fast\n".to_string())],
        });
        let engine = Arc::new(RuntimeEngine::new(cfg.clone(), storage, vec![mock]));
        engine.refresh_provider_health().await.unwrap();

        let fast_task = engine
            .submit_task(&TaskSpec {
                title: "Fast Task".into(),
                prompt: "Finish quickly".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir.clone(),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let engine_run = Arc::clone(&engine);
        let fast_id = fast_task.id.clone();
        let run_handle =
            tokio::spawn(async move { engine_run.run_task_to_settlement(&fast_id).await });

        // Wait until fast_task is active in provider.execute
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !engine.is_task_active(&fast_task.id) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "fast task never became active"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (_force_tx, force_rx) = tokio::sync::oneshot::channel();
        engine.graceful_shutdown(force_rx).await;
        let _ = run_handle.await;

        let settled_fast = engine.storage.get_task(&fast_task.id).unwrap();
        assert_eq!(settled_fast.state, TaskState::ReviewRequired);

        // Now test slow task + force_now_rx (second signal) -> preempted to HANDOFF without penalizing handoff_count or provider health
        let storage2 = Storage::open_in_memory().unwrap();
        let mock2 = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        mock2.push_behavior(MockBehavior::DelaySucceed {
            delay_ms: 10_000,
            ignore_cancel: false,
            output: "slow".to_string(),
            files_to_write: vec![],
        });
        let engine2 = Arc::new(RuntimeEngine::new(cfg, storage2, vec![mock2]));
        engine2.refresh_provider_health().await.unwrap();

        let slow_task = engine2
            .submit_task(&TaskSpec {
                title: "Slow Task".into(),
                prompt: "Take forever".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir,
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let engine2_run = Arc::clone(&engine2);
        let slow_id = slow_task.id.clone();
        let run_handle2 =
            tokio::spawn(async move { engine2_run.run_task_to_settlement(&slow_id).await });

        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(2);
        while !engine2.is_task_active(&slow_task.id) {
            assert!(
                tokio::time::Instant::now() < deadline2,
                "slow task never became active"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (force_tx2, force_rx2) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = force_tx2.send(());
        });
        engine2.graceful_shutdown(force_rx2).await;
        let _ = run_handle2.await;

        let settled_slow = engine2.storage.get_task(&slow_task.id).unwrap();
        assert_eq!(settled_slow.state, TaskState::Handoff);
        assert_eq!(settled_slow.handoff_count, 0);
        let health = engine2
            .storage
            .get_provider_health(&ProviderId::ClaudeCode)
            .unwrap()
            .unwrap();
        assert_eq!(health.state, ProviderState::Available);
    }

    #[tokio::test]
    async fn scheduler_skips_legacy_null_blocked_reason_and_enforces_max_cooldown_resumes() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        init_git_repo(&repo_dir);

        let mut cfg = SteadloopConfig::for_home(tmp.path().join("home"));
        cfg.max_cooldown_resumes = 1;
        cfg.scheduler_sweep_secs = 30;
        let storage = Storage::open_in_memory().unwrap();
        let mock = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![mock]));
        engine.refresh_provider_health().await.unwrap();

        let legacy_task = engine
            .submit_task(&TaskSpec {
                title: "Legacy Blocked".into(),
                prompt: "No reason".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir.clone(),
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        engine
            .storage
            .transition_task(
                &legacy_task.id,
                TaskState::Blocked,
                None,
                None,
                Some("legacy"),
                false,
                false,
            )
            .unwrap();

        let capped_task = engine
            .submit_task(&TaskSpec {
                title: "Capped Cooldown".into(),
                prompt: "Too many retries".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir,
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();
        engine
            .storage
            .transition_task(
                &capped_task.id,
                TaskState::Blocked,
                None,
                None,
                Some("cooldown"),
                false,
                false,
            )
            .unwrap();
        engine
            .storage
            .set_task_blocked_reason(&capped_task.id, Some(BlockedReason::CooldownWaiting))
            .unwrap();
        engine
            .storage
            .increment_cooldown_retry(&capped_task.id)
            .unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = SchedulerLoop::spawn(Arc::clone(&engine), shutdown_rx);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let capped_after = engine.storage.get_task(&capped_task.id).unwrap();
            if capped_after.blocked_reason == Some(BlockedReason::MaxHandoffsReached) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "capped task was not transitioned to MaxHandoffsReached; reason={:?}",
                    capped_after.blocked_reason
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let legacy_after = engine.storage.get_task(&legacy_task.id).unwrap();
        assert_eq!(legacy_after.state, TaskState::Blocked);
        assert_eq!(legacy_after.blocked_reason, None);

        let _ = shutdown_tx.send(true);
        let _ = handle.await;
    }

    #[tokio::test]
    async fn execute_loop_sets_blocked_reason_on_no_routable_provider() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        init_git_repo(&repo_dir);

        let cfg = SteadloopConfig::for_home(tmp.path().join("home"));
        let storage = Storage::open_in_memory().unwrap();
        let mock = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![mock]));
        engine
            .storage
            .upsert_provider_health(&ProviderHealthRecord {
                provider: ProviderId::ClaudeCode,
                state: ProviderState::RateLimited,
                installed: true,
                authenticated: true,
                manually_disabled: false,
                cooldown_until: Some(Utc::now() + ChronoDuration::seconds(60)),
                consecutive_failures: 1,
                last_error: Some("rate limit".to_string()),
                last_checked_at: Some(Utc::now()),
            })
            .unwrap();

        let task = engine
            .submit_task(&TaskSpec {
                title: "RateLimited Task".into(),
                prompt: "Run".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir,
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let settled = engine.run_task_to_settlement(&task.id).await.unwrap();
        assert_eq!(settled.state, TaskState::Blocked);
        assert_eq!(settled.blocked_reason, Some(BlockedReason::CooldownWaiting));
    }

    #[tokio::test]
    async fn request_changes_notifies_scheduler_and_redispatches() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        init_git_repo(&repo_dir);

        let mut cfg = SteadloopConfig::for_home(tmp.path().join("home"));
        cfg.scheduler_sweep_secs = 30;
        let storage = Storage::open_in_memory().unwrap();
        let mock = Arc::new(MockProvider::new(ProviderId::ClaudeCode));
        mock.push_behavior(MockBehavior::Succeed {
            output: "first pass".to_string(),
            files_to_write: vec![("a.txt".to_string(), "1\n".to_string())],
        });
        mock.push_behavior(MockBehavior::Succeed {
            output: "second pass".to_string(),
            files_to_write: vec![("a.txt".to_string(), "2\n".to_string())],
        });
        let engine = Arc::new(RuntimeEngine::new(cfg, storage, vec![mock]));
        engine.refresh_provider_health().await.unwrap();

        let task = engine
            .submit_task(&TaskSpec {
                title: "Review Cycle".into(),
                prompt: "Initial".into(),
                role: AgentRole::Coder,
                complexity: TaskComplexity::Low,
                effort: EffortLevel::Low,
                repo_path: repo_dir,
                base_branch: None,
                routing_policy: RoutingPolicy::Balanced,
                idempotency_key: None,
                acceptance_criteria: vec![],
                depends_on: vec![],
            })
            .unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = SchedulerLoop::spawn(Arc::clone(&engine), shutdown_rx);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let t = engine.storage.get_task(&task.id).unwrap();
            if t.state == TaskState::ReviewRequired && t.attempt_count == 1 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "first pass did not settle"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        // request_changes should notify_scheduler() immediately (well under the 30s sweep).
        let updated = engine.request_changes(&task.id, "please update").unwrap();
        assert_eq!(updated.state, TaskState::Pending);

        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let t = engine.storage.get_task(&task.id).unwrap();
            if t.state == TaskState::ReviewRequired && t.attempt_count == 2 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline2,
                "request_changes did not wake scheduler for second attempt; state={:?} attempt={}",
                t.state,
                t.attempt_count
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let _ = shutdown_tx.send(true);
        let _ = handle.await;
    }
}
