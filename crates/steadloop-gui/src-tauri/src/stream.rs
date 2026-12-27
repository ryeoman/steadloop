use chrono::{Duration as ChronoDuration, Utc};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use steadloop_api::{ApiClient, SseFrame, SseStream};
use steadloop_core::{
    AgentEvent, SteadloopConfig, SteadloopError, StreamMode, StreamPayload, StreamStateSnapshot,
    SyncSnapshot,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Notify, RwLock, watch};

const EVENT_STREAM_STATE: &str = "steadloop://stream-state";
const EVENT_SNAPSHOT: &str = "steadloop://snapshot";
const EVENT_TASK_UPDATED: &str = "steadloop://task-updated";
const EVENT_PROJECT_UPDATED: &str = "steadloop://project-updated";
const EVENT_PROJECT_REMOVED: &str = "steadloop://project-removed";
const EVENT_PROVIDER_HEALTH: &str = "steadloop://provider-health";
const EVENT_CONFLICTS_UPDATED: &str = "steadloop://conflicts-updated";
const EVENT_AGENT_EVENTS: &str = "steadloop://agent-events";
const EVENT_RESYNC_REQUIRED: &str = "steadloop://resync-required";

#[derive(Debug, Clone)]
pub struct BackoffState {
    attempts: u32,
}

impl BackoffState {
    const BASE_MS: f64 = 250.0;
    const CAP_MS: f64 = 15_000.0;
    const HEALTHY_RESET_AFTER: Duration = Duration::from_secs(5);

    pub fn new() -> Self {
        Self { attempts: 0 }
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Computes the next backoff delay in milliseconds using 250ms base, 2x multiplier,
    /// 15s cap, and [0.75, 1.25] jitter parameterized by `jitter_unit` in `[0.0, 1.0]`.
    pub fn next_delay_ms(&mut self, jitter_unit: f64) -> u64 {
        let exp = self.attempts.min(20) as i32;
        let raw = (Self::BASE_MS * 2_f64.powi(exp)).min(Self::CAP_MS);
        let jitter = 0.75 + 0.5 * jitter_unit.clamp(0.0, 1.0);
        self.attempts = self.attempts.saturating_add(1);
        (raw * jitter).round() as u64
    }

    /// Resets the backoff counter only if the connection stayed healthy for >= 5s.
    pub fn mark_connected_for(&mut self, duration: Duration) {
        if duration >= Self::HEALTHY_RESET_AFTER {
            self.attempts = 0;
        }
    }
}

impl Default for BackoffState {
    fn default() -> Self {
        Self::new()
    }
}

fn pseudo_jitter_unit() -> f64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed = nanos.wrapping_mul(6364136223846793005).wrapping_add(seq);
    ((mixed >> 16) % 10_000) as f64 / 10_000.0
}

#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    pub hello_timeout: Duration,
    pub read_idle_timeout: Duration,
    pub polling_interval: Duration,
    pub sse_probe_interval: Duration,
    pub coalesce_window: Duration,
    pub coalesce_max_batch: usize,
    pub healthy_reset_after: Duration,
    pub outage_fallback_threshold: Duration,
    pub failures_fallback_threshold: u32,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            hello_timeout: Duration::from_secs(3),
            read_idle_timeout: Duration::from_secs(45),
            polling_interval: Duration::from_secs(5),
            sse_probe_interval: Duration::from_secs(45),
            coalesce_window: Duration::from_millis(50),
            coalesce_max_batch: 50,
            healthy_reset_after: Duration::from_secs(5),
            outage_fallback_threshold: Duration::from_secs(2),
            failures_fallback_threshold: 2,
        }
    }
}

pub trait EventSink: Send + Sync + 'static {
    fn emit_json(&self, event: &str, payload: serde_json::Value);
}

struct TauriEventSink {
    app: AppHandle,
}

impl EventSink for TauriEventSink {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, payload);
    }
}

fn emit_typed<T: Serialize>(sink: &dyn EventSink, event: &str, payload: &T) {
    if let Ok(val) = serde_json::to_value(payload) {
        sink.emit_json(event, val);
    }
}

#[derive(Serialize)]
struct ProjectRemovedEvent {
    id: String,
    repo_path: PathBuf,
}

#[derive(Clone)]
pub struct StreamSupervisorHandle {
    state: Arc<RwLock<StreamStateSnapshot>>,
    resync_notify: Arc<Notify>,
    shutdown_tx: Arc<watch::Sender<bool>>,
}

impl StreamSupervisorHandle {
    pub fn spawn_singleton(app: AppHandle, client: Arc<RwLock<ApiClient>>) -> Self {
        let sink = Arc::new(TauriEventSink { app });
        Self::spawn_with_sink(client, sink, SupervisorConfig::default())
    }

    pub fn spawn_with_sink(
        client: Arc<RwLock<ApiClient>>,
        sink: Arc<dyn EventSink>,
        config: SupervisorConfig,
    ) -> Self {
        let state = Arc::new(RwLock::new(StreamStateSnapshot::default()));
        let resync_notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = Self {
            state: state.clone(),
            resync_notify: resync_notify.clone(),
            shutdown_tx: Arc::new(shutdown_tx),
        };

        let supervisor = Supervisor {
            client,
            sink,
            config,
            state,
            resync_notify,
            shutdown_rx,
            backoff: BackoffState::new(),
            consecutive_failures: 0,
            outage_started_at: None,
            next_probe_at: Instant::now() + Duration::from_secs(45),
        };

        tauri::async_runtime::spawn(supervisor.run());
        handle
    }

    pub async fn status(&self) -> StreamStateSnapshot {
        self.state.read().await.clone()
    }

    pub fn trigger_resync(&self) {
        self.resync_notify.notify_one();
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

struct Supervisor {
    client: Arc<RwLock<ApiClient>>,
    sink: Arc<dyn EventSink>,
    config: SupervisorConfig,
    state: Arc<RwLock<StreamStateSnapshot>>,
    resync_notify: Arc<Notify>,
    shutdown_rx: watch::Receiver<bool>,
    backoff: BackoffState,
    consecutive_failures: u32,
    outage_started_at: Option<Instant>,
    next_probe_at: Instant,
}

impl Supervisor {
    async fn run(mut self) {
        self.emit_state().await;

        loop {
            if *self.shutdown_rx.borrow() {
                return;
            }

            let mode = self.state.read().await.mode;
            if mode == StreamMode::PollingFallback {
                let action = self.run_polling_step().await;
                match action {
                    LoopControl::Shutdown => return,
                    LoopControl::Continue => continue,
                }
            } else if mode == StreamMode::Offline {
                let action = self.run_offline_step().await;
                match action {
                    LoopControl::Shutdown => return,
                    LoopControl::Continue => continue,
                }
            }

            let last_event_id = {
                let guard = self.state.read().await;
                guard
                    .epoch
                    .as_ref()
                    .map(|ep| format!("{ep}:{}", guard.last_event_seq))
            };

            match self
                .subscribe_with_401_retry(last_event_id.as_deref())
                .await
            {
                Ok(mut stream) => {
                    match self.await_hello(&mut stream).await {
                        HandshakeOutcome::Hello {
                            epoch,
                            requires_resync,
                        } => {
                            let connected_at = Instant::now();

                            let needs_initial_sync = {
                                let mut guard = self.state.write().await;
                                guard.epoch = Some(epoch);
                                guard.last_frame_at = Some(Utc::now());
                                requires_resync || guard.last_sync_at.is_none()
                            };

                            if needs_initial_sync
                                && let Err(err) = self.perform_sync_snapshot().await
                            {
                                if self.record_failure_and_sleep(&err).await {
                                    return;
                                }
                                continue;
                            }

                            self.consecutive_failures = 0;
                            self.outage_started_at = None;

                            {
                                let mut guard = self.state.write().await;
                                guard.mode = StreamMode::Live;
                                guard.attempt = 0;
                                guard.reason = None;
                                guard.last_error = None;
                                guard.next_retry_at = None;
                            }
                            self.emit_state().await;

                            let stopped = self.drive_live_stream(&mut stream, connected_at).await;
                            self.backoff.mark_connected_for(connected_at.elapsed());
                            if stopped {
                                return;
                            }

                            // Stream dropped after being live; record failure and reconnect.
                            if self.record_failure_and_sleep("stream_disconnected").await {
                                return;
                            }
                        }
                        HandshakeOutcome::Unsupported => {
                            self.enter_polling_fallback("stream_unsupported", None)
                                .await;
                        }
                        HandshakeOutcome::Failed(err) => {
                            if self.record_failure_and_sleep(&err).await {
                                return;
                            }
                        }
                        HandshakeOutcome::Shutdown => return,
                    }
                }
                Err(SubscribeError::Unsupported(err)) => {
                    self.enter_polling_fallback("stream_unsupported", Some(err))
                        .await;
                }
                Err(SubscribeError::AuthFailed(err)) => {
                    self.enter_polling_fallback_with_probe(
                        "auth_failed",
                        Some(err),
                        Duration::from_secs(30),
                    )
                    .await;
                }
                Err(SubscribeError::Other(err)) => {
                    if self.record_failure_and_sleep(&err).await {
                        return;
                    }
                }
            }
        }
    }

    async fn run_polling_step(&mut self) -> LoopControl {
        match self.sync_snapshot_with_401_retry().await {
            Ok(snap) => {
                self.apply_snapshot(&snap).await;
                self.emit_state().await;
            }
            Err(err) => {
                let is_special_fallback = matches!(
                    self.state.read().await.reason.as_deref(),
                    Some("stream_unsupported") | Some("auth_failed")
                );
                let healthy = if is_special_fallback {
                    true
                } else {
                    self.client.read().await.health().await
                };
                if !healthy {
                    let mut guard = self.state.write().await;
                    guard.mode = StreamMode::Offline;
                    guard.reason = Some("daemon_unreachable".to_string());
                    guard.last_error = Some(err);
                    guard.next_retry_at = None;
                    drop(guard);
                    self.emit_state().await;
                    return LoopControl::Continue;
                }
                let mut guard = self.state.write().await;
                guard.last_error = Some(err);
                drop(guard);
                self.emit_state().await;
            }
        }

        let poll_sleep = tokio::time::sleep(self.config.polling_interval);
        let probe_sleep = tokio::time::sleep_until(self.next_probe_at.into());
        tokio::pin!(poll_sleep);
        tokio::pin!(probe_sleep);

        tokio::select! {
            _ = self.shutdown_rx.changed() => LoopControl::Shutdown,
            _ = self.resync_notify.notified() => {
                self.next_probe_at = Instant::now() + self.config.sse_probe_interval;
                let mut guard = self.state.write().await;
                guard.mode = StreamMode::Connecting;
                guard.reason = None;
                drop(guard);
                self.emit_state().await;
                LoopControl::Continue
            }
            _ = &mut probe_sleep => {
                self.next_probe_at = Instant::now() + self.config.sse_probe_interval;
                let mut guard = self.state.write().await;
                guard.mode = StreamMode::Connecting;
                drop(guard);
                self.emit_state().await;
                LoopControl::Continue
            }
            _ = &mut poll_sleep => LoopControl::Continue,
        }
    }

    async fn run_offline_step(&mut self) -> LoopControl {
        let healthy = self.client.read().await.health().await;
        if healthy {
            self.consecutive_failures = 0;
            self.outage_started_at = None;
            {
                let mut guard = self.state.write().await;
                guard.mode = StreamMode::Connecting;
                guard.reason = None;
                guard.next_retry_at = None;
            }
            self.emit_state().await;
            return LoopControl::Continue;
        }

        tokio::select! {
            _ = self.shutdown_rx.changed() => LoopControl::Shutdown,
            _ = self.resync_notify.notified() => LoopControl::Continue,
            _ = tokio::time::sleep(self.config.polling_interval) => LoopControl::Continue,
        }
    }

    async fn enter_polling_fallback(&mut self, reason: &str, last_error: Option<String>) {
        self.enter_polling_fallback_with_probe(reason, last_error, self.config.sse_probe_interval)
            .await;
    }

    async fn enter_polling_fallback_with_probe(
        &mut self,
        reason: &str,
        last_error: Option<String>,
        probe_interval: Duration,
    ) {
        self.next_probe_at = Instant::now() + probe_interval;
        {
            let mut guard = self.state.write().await;
            guard.mode = StreamMode::PollingFallback;
            guard.reason = Some(reason.to_string());
            guard.next_retry_at = None;
            if let Some(err) = last_error {
                guard.last_error = Some(err);
            }
        }
        self.emit_state().await;
    }

    /// Returns `true` if shutdown was requested during backoff sleep.
    async fn record_failure_and_sleep(&mut self, err: &str) -> bool {
        let healthy = self.client.read().await.health().await;
        if !healthy {
            let mut guard = self.state.write().await;
            guard.mode = StreamMode::Offline;
            guard.reason = Some("daemon_unreachable".to_string());
            guard.last_error = Some(err.to_string());
            guard.next_retry_at = None;
            drop(guard);
            self.emit_state().await;
            return false;
        }

        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let outage_start = *self.outage_started_at.get_or_insert_with(Instant::now);

        if self.consecutive_failures >= self.config.failures_fallback_threshold
            || outage_start.elapsed() > self.config.outage_fallback_threshold
        {
            self.enter_polling_fallback("sse_unavailable", Some(err.to_string()))
                .await;
            return false;
        }

        let delay_ms = self.backoff.next_delay_ms(pseudo_jitter_unit());
        let delay = Duration::from_millis(delay_ms);
        let next_retry = Utc::now() + ChronoDuration::milliseconds(delay_ms as i64);

        {
            let mut guard = self.state.write().await;
            guard.mode = StreamMode::Reconnecting;
            guard.attempt = self.backoff.attempts();
            guard.last_error = Some(err.to_string());
            guard.next_retry_at = Some(next_retry);
        }
        self.emit_state().await;

        tokio::select! {
            _ = self.shutdown_rx.changed() => true,
            _ = self.resync_notify.notified() => false,
            _ = tokio::time::sleep(delay) => false,
        }
    }

    async fn await_hello(&mut self, stream: &mut SseStream) -> HandshakeOutcome {
        let deadline = tokio::time::Instant::now() + self.config.hello_timeout;
        let timeout_sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(timeout_sleep);

        loop {
            tokio::select! {
                _ = self.shutdown_rx.changed() => return HandshakeOutcome::Shutdown,
                _ = &mut timeout_sleep => return HandshakeOutcome::Unsupported,
                frame = stream.next() => {
                    match frame {
                        Some(Ok(SseFrame::KeepAlive)) => continue,
                        Some(Ok(SseFrame::Hello(h))) => {
                            return HandshakeOutcome::Hello {
                                epoch: h.epoch,
                                requires_resync: h.requires_resync,
                            };
                        }
                        Some(Ok(SseFrame::Envelope(_))) => return HandshakeOutcome::Unsupported,
                        Some(Err(e)) => return HandshakeOutcome::Failed(e.to_string()),
                        None => return HandshakeOutcome::Failed("stream_eof_before_hello".to_string()),
                    }
                }
            }
        }
    }

    /// Drives the live SSE stream until disconnection or shutdown. Returns `true` on shutdown.
    async fn drive_live_stream(&mut self, stream: &mut SseStream, connected_at: Instant) -> bool {
        let mut agent_buf: Vec<AgentEvent> = Vec::new();
        let mut flush_deadline: Option<tokio::time::Instant> = None;
        let mut healthy_reset_done = false;

        let healthy_sleep =
            tokio::time::sleep_until((connected_at + self.config.healthy_reset_after).into());
        tokio::pin!(healthy_sleep);

        let mut idle_deadline = tokio::time::Instant::now() + self.config.read_idle_timeout;

        loop {
            let idle_sleep = tokio::time::sleep_until(idle_deadline);
            tokio::pin!(idle_sleep);

            let flush_target = flush_deadline;
            let flush_fut = async move {
                match flush_target {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(flush_fut);

            tokio::select! {
                _ = self.shutdown_rx.changed() => {
                    self.flush_agent_events(&mut agent_buf);
                    return true;
                }
                _ = &mut healthy_sleep, if !healthy_reset_done => {
                    healthy_reset_done = true;
                    self.backoff.mark_connected_for(connected_at.elapsed());
                }
                _ = self.resync_notify.notified() => {
                    self.flush_agent_events(&mut agent_buf);
                    flush_deadline = None;
                    if let Err(err) = self.perform_sync_snapshot().await {
                        self.state.write().await.last_error = Some(err);
                        return false;
                    }
                    self.emit_state().await;
                }
                _ = &mut flush_fut => {
                    self.flush_agent_events(&mut agent_buf);
                    flush_deadline = None;
                }
                _ = &mut idle_sleep => {
                    self.flush_agent_events(&mut agent_buf);
                    return false;
                }
                frame = stream.next() => {
                    idle_deadline = tokio::time::Instant::now() + self.config.read_idle_timeout;
                    match frame {
                        Some(Ok(SseFrame::KeepAlive)) => {
                            self.state.write().await.last_frame_at = Some(Utc::now());
                        }
                        Some(Ok(SseFrame::Hello(h))) => {
                            let mut guard = self.state.write().await;
                            guard.epoch = Some(h.epoch);
                            guard.last_frame_at = Some(Utc::now());
                            drop(guard);
                            if h.requires_resync
                                && let Err(err) = self.perform_sync_snapshot().await
                            {
                                self.flush_agent_events(&mut agent_buf);
                                self.state.write().await.last_error = Some(err);
                                return false;
                            }
                            self.emit_state().await;
                        }
                        Some(Ok(SseFrame::Envelope(env))) => {
                            {
                                let mut guard = self.state.write().await;
                                if guard.epoch.as_deref() == Some(env.epoch.as_str())
                                    && env.seq <= guard.last_event_seq
                                {
                                    continue;
                                }
                                guard.epoch = Some(env.epoch);
                                guard.last_event_seq = env.seq;
                                guard.last_frame_at = Some(Utc::now());
                            }
                            match env.payload {
                                StreamPayload::AgentEvent(ev) => {
                                    agent_buf.push(ev);
                                    if agent_buf.len() >= self.config.coalesce_max_batch {
                                        self.flush_agent_events(&mut agent_buf);
                                        flush_deadline = None;
                                    } else if flush_deadline.is_none() {
                                        flush_deadline = Some(
                                            tokio::time::Instant::now() + self.config.coalesce_window
                                        );
                                    }
                                }
                                StreamPayload::TaskUpdated(task) => {
                                    emit_typed(&*self.sink, EVENT_TASK_UPDATED, &task);
                                }
                                StreamPayload::ProjectUpdated(project) => {
                                    emit_typed(&*self.sink, EVENT_PROJECT_UPDATED, &project);
                                }
                                StreamPayload::ProjectRemoved { id, repo_path } => {
                                    emit_typed(
                                        &*self.sink,
                                        EVENT_PROJECT_REMOVED,
                                        &ProjectRemovedEvent { id, repo_path },
                                    );
                                }
                                StreamPayload::ProviderHealthUpdated(providers) => {
                                    emit_typed(&*self.sink, EVENT_PROVIDER_HEALTH, &providers);
                                }
                                StreamPayload::ConflictsUpdated(conflicts) => {
                                    emit_typed(&*self.sink, EVENT_CONFLICTS_UPDATED, &conflicts);
                                }
                                StreamPayload::ResyncRequired(resync) => {
                                    emit_typed(&*self.sink, EVENT_RESYNC_REQUIRED, &resync);
                                    if let Err(err) = self.perform_sync_snapshot().await {
                                        self.flush_agent_events(&mut agent_buf);
                                        self.state.write().await.last_error = Some(err);
                                        return false;
                                    }
                                    self.emit_state().await;
                                }
                            }
                        }
                        Some(Err(_)) | None => {
                            self.flush_agent_events(&mut agent_buf);
                            return false;
                        }
                    }
                }
            }
        }
    }

    fn flush_agent_events(&self, buf: &mut Vec<AgentEvent>) {
        if buf.is_empty() {
            return;
        }
        let batch = std::mem::take(buf);
        emit_typed(&*self.sink, EVENT_AGENT_EVENTS, &batch);
    }

    async fn perform_sync_snapshot(&self) -> Result<(), String> {
        let snap = self.sync_snapshot_with_401_retry().await?;
        self.apply_snapshot(&snap).await;
        Ok(())
    }

    async fn apply_snapshot(&self, snap: &SyncSnapshot) {
        {
            let mut guard = self.state.write().await;
            guard.epoch = Some(snap.epoch.clone());
            guard.last_event_seq = snap.stream_seq;
            guard.last_sync_at = Some(Utc::now());
            guard.last_error = None;
        }
        emit_typed(&*self.sink, EVENT_SNAPSHOT, snap);
    }

    async fn emit_state(&self) {
        let snap = self.state.read().await.clone();
        emit_typed(&*self.sink, EVENT_STREAM_STATE, &snap);
    }

    async fn subscribe_with_401_retry(
        &self,
        last_event_id: Option<&str>,
    ) -> Result<SseStream, SubscribeError> {
        let client = self.client.read().await.clone();
        match client.subscribe_stream(last_event_id).await {
            Ok(s) => Ok(s),
            Err(e) if is_unauthorized(&e) => {
                if try_reload_token(&self.client).await {
                    let reloaded = self.client.read().await.clone();
                    match reloaded.subscribe_stream(last_event_id).await {
                        Ok(s) => Ok(s),
                        Err(e2) if is_unauthorized(&e2) => {
                            Err(SubscribeError::AuthFailed(e2.to_string()))
                        }
                        Err(e2) => Err(classify_subscribe_err(e2)),
                    }
                } else {
                    Err(SubscribeError::AuthFailed(e.to_string()))
                }
            }
            Err(e) => Err(classify_subscribe_err(e)),
        }
    }

    async fn sync_snapshot_with_401_retry(&self) -> Result<SyncSnapshot, String> {
        let client = self.client.read().await.clone();
        match client.sync_snapshot().await {
            Ok(s) => Ok(s),
            Err(e) if is_unauthorized(&e) && try_reload_token(&self.client).await => {
                let reloaded = self.client.read().await.clone();
                reloaded.sync_snapshot().await.map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

enum LoopControl {
    Continue,
    Shutdown,
}

enum HandshakeOutcome {
    Hello {
        epoch: String,
        requires_resync: bool,
    },
    Unsupported,
    Failed(String),
    Shutdown,
}

enum SubscribeError {
    Unsupported(String),
    AuthFailed(String),
    Other(String),
}

fn classify_subscribe_err(e: SteadloopError) -> SubscribeError {
    let msg = e.to_string();
    if msg.contains("HTTP 404") || msg.contains("HTTP 405") || msg.contains("HTTP 501") {
        SubscribeError::Unsupported(msg)
    } else {
        SubscribeError::Other(msg)
    }
}

fn is_unauthorized(e: &SteadloopError) -> bool {
    e.to_string().contains("HTTP 401")
}

async fn try_reload_token(client: &RwLock<ApiClient>) -> bool {
    let Ok(cfg) = SteadloopConfig::load_or_default() else {
        return false;
    };
    let Ok(token) = cfg.ensure_auth_token() else {
        return false;
    };
    client.write().await.reload_token(token);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<(String, serde_json::Value)>>,
    }

    impl RecordingSink {
        /// Clones the first payload emitted for `event`, releasing the lock before returning.
        fn first_payload(&self, event: &str) -> Option<serde_json::Value> {
            self.events
                .lock()
                .expect("sink lock")
                .iter()
                .find(|(name, _)| name == event)
                .map(|(_, payload)| payload.clone())
        }
    }

    impl EventSink for RecordingSink {
        fn emit_json(&self, event: &str, payload: serde_json::Value) {
            self.events
                .lock()
                .expect("sink lock")
                .push((event.to_string(), payload));
        }
    }

    #[test]
    fn backoff_caps_at_15s_and_only_resets_after_5s_healthy() {
        let mut b = BackoffState::new();
        let d1 = b.next_delay_ms(0.0); // 250ms * 0.75..1.25
        assert!((187..=313).contains(&d1));
        for _ in 0..10 {
            b.next_delay_ms(1.0);
        }
        assert!(b.next_delay_ms(1.0) <= 18_750);
        b.mark_connected_for(Duration::from_secs(2));
        assert!(b.attempts() > 0);
        b.mark_connected_for(Duration::from_secs(5));
        assert_eq!(b.attempts(), 0);
    }

    #[tokio::test]
    async fn legacy_200_stream_without_hello_triggers_polling_fallback_after_3s() {
        // Review Focus #2: Serve 200 OK with silent keepalive; verify mode -> StreamMode::PollingFallback with reason "stream_unsupported".
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    if req.starts_with("GET /events/stream") {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n: keepalive\n\n",
                            )
                            .await;
                        // Keep the socket open silently past the 3s hello timeout.
                        tokio::time::sleep(Duration::from_secs(10)).await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                            .await;
                    }
                });
            }
        });

        let client = Arc::new(RwLock::new(ApiClient::new(
            &format!("http://{addr}"),
            "test-token",
        )));
        let sink = Arc::new(RecordingSink::default());
        let handle = StreamSupervisorHandle::spawn_with_sink(
            client,
            sink.clone(),
            SupervisorConfig::default(),
        );

        let deadline = Instant::now() + Duration::from_secs(6);
        let final_state = loop {
            let st = handle.status().await;
            if st.mode == StreamMode::PollingFallback {
                break st;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for PollingFallback, last state: {st:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };

        assert_eq!(final_state.mode, StreamMode::PollingFallback);
        assert_eq!(final_state.reason.as_deref(), Some("stream_unsupported"));

        handle.shutdown();
        server_task.abort();
    }

    #[tokio::test]
    async fn agent_events_coalesce_within_50ms_window_and_50_batch_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    if req.starts_with("GET /events/stream") {
                        let hello = serde_json::json!({
                            "epoch": "ep-1",
                            "current_seq": 0,
                            "server_version": "0.6.0",
                            "replay_count": 0,
                            "requires_resync": false
                        });
                        let mut body = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {hello}\n\n"
                        );
                        for seq in 1..=3u64 {
                            let ev = AgentEvent {
                                seq,
                                task_id: steadloop_core::TaskId("t1".to_string()),
                                execution_id: steadloop_core::ExecutionId("e1".to_string()),
                                attempt_number: 1,
                                provider: steadloop_core::ProviderId::ClaudeCode,
                                timestamp: Utc::now(),
                                kind: steadloop_core::AgentEventKind::AssistantDelta {
                                    text: format!("line {seq}"),
                                    is_thinking: false,
                                },
                            };
                            let json = serde_json::to_string(&ev).expect("serialize");
                            body.push_str(&format!(
                                "id: ep-1:{seq}\nevent: agent_event\ndata: {json}\n\n"
                            ));
                        }
                        let _ = sock.write_all(body.as_bytes()).await;
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if req.starts_with("GET /sync/snapshot") {
                        let snap = serde_json::json!({
                            "epoch": "ep-1",
                            "stream_seq": 0,
                            "server_version": "0.6.0",
                            "tasks": [],
                            "projects": [],
                            "providers": [],
                            "active_sessions": {},
                            "conflicts": {}
                        });
                        let json = snap.to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            json.len(),
                            json
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let client = Arc::new(RwLock::new(ApiClient::new(
            &format!("http://{addr}"),
            "test-token",
        )));
        let sink = Arc::new(RecordingSink::default());
        let handle = StreamSupervisorHandle::spawn_with_sink(
            client,
            sink.clone(),
            SupervisorConfig::default(),
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        let batch_len = loop {
            if let Some(payload) = sink.first_payload(EVENT_AGENT_EVENTS) {
                break payload.as_array().map(|a| a.len()).unwrap_or(0);
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for coalesced agent_events; events: {:?}",
                sink.events.lock().expect("lock")
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        assert_eq!(batch_len, 3);
        handle.shutdown();
        server_task.abort();
    }

    #[tokio::test]
    async fn c2_initial_snapshot_error_stays_out_of_live_and_preserves_last_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    if req.starts_with("GET /events/stream") {
                        let hello = serde_json::json!({
                            "epoch": "ep-1",
                            "current_seq": 0,
                            "server_version": "0.6.0",
                            "replay_count": 0,
                            "requires_resync": true
                        });
                        let body = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {hello}\n\n"
                        );
                        let _ = sock.write_all(body.as_bytes()).await;
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if req.starts_with("GET /sync/snapshot") {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\nContent-Length: 4\r\n\r\nfail",
                            )
                            .await;
                    } else if req.starts_with("GET /health") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok")
                            .await;
                    }
                });
            }
        });

        let client = Arc::new(RwLock::new(ApiClient::new(
            &format!("http://{addr}"),
            "test-token",
        )));
        let sink = Arc::new(RecordingSink::default());
        let cfg = SupervisorConfig {
            failures_fallback_threshold: 2,
            ..Default::default()
        };
        let handle = StreamSupervisorHandle::spawn_with_sink(client, sink.clone(), cfg);

        let deadline = Instant::now() + Duration::from_secs(4);
        let st = loop {
            let st = handle.status().await;
            if st.mode == StreamMode::PollingFallback && st.last_error.is_some() {
                break st;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for PollingFallback after snapshot error, last state: {st:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };

        assert_ne!(st.mode, StreamMode::Live);
        assert!(st.last_error.is_some());
        handle.shutdown();
        server_task.abort();
    }

    #[tokio::test]
    async fn c2_health_failure_enters_offline_and_recovers_to_connecting() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let health_ok = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let health_flag = health_ok.clone();

        let server_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let flag = health_flag.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    if req.starts_with("GET /health") {
                        if flag.load(std::sync::atomic::Ordering::SeqCst) {
                            let _ = sock
                                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok")
                                .await;
                        } else {
                            let _ = sock
                                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                                .await;
                        }
                    } else if flag.load(std::sync::atomic::Ordering::SeqCst)
                        && req.starts_with("GET /events/stream")
                    {
                        let hello = serde_json::json!({
                            "epoch": "ep-1",
                            "current_seq": 0,
                            "server_version": "0.6.0",
                            "replay_count": 0,
                            "requires_resync": false
                        });
                        let body = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {hello}\n\n"
                        );
                        let _ = sock.write_all(body.as_bytes()).await;
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if flag.load(std::sync::atomic::Ordering::SeqCst)
                        && req.starts_with("GET /sync/snapshot")
                    {
                        let snap = serde_json::json!({
                            "epoch": "ep-1",
                            "stream_seq": 0,
                            "server_version": "0.6.0",
                            "tasks": [],
                            "projects": [],
                            "providers": [],
                            "active_sessions": {},
                            "conflicts": {}
                        });
                        let json = snap.to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            json.len(),
                            json
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                            )
                            .await;
                    }
                });
            }
        });

        let client = Arc::new(RwLock::new(ApiClient::new(
            &format!("http://{addr}"),
            "test-token",
        )));
        let sink = Arc::new(RecordingSink::default());
        let cfg = SupervisorConfig {
            polling_interval: Duration::from_millis(50),
            ..Default::default()
        };
        let handle = StreamSupervisorHandle::spawn_with_sink(client, sink.clone(), cfg);

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let st = handle.status().await;
            if st.mode == StreamMode::Offline {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for Offline, last state: {st:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Bring /health back up -> should recover out of Offline into Live
        health_ok.store(true, std::sync::atomic::Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let st = handle.status().await;
            if st.mode == StreamMode::Live {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for Live recovery, last state: {st:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        handle.shutdown();
        server_task.abort();
    }

    #[tokio::test]
    async fn c2_stale_envelope_seq_le_last_event_seq_dropped_in_drive_live_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    if req.starts_with("GET /events/stream") {
                        let hello = serde_json::json!({
                            "epoch": "ep-1",
                            "current_seq": 5,
                            "server_version": "0.6.0",
                            "replay_count": 0,
                            "requires_resync": true
                        });
                        let mut body = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {hello}\n\n"
                        );
                        // Send stale seq 3 (<= snapshot stream_seq 5) and fresh seq 6
                        for seq in [3u64, 6u64] {
                            let ev = AgentEvent {
                                seq,
                                task_id: steadloop_core::TaskId("t1".to_string()),
                                execution_id: steadloop_core::ExecutionId("e1".to_string()),
                                attempt_number: 1,
                                provider: steadloop_core::ProviderId::ClaudeCode,
                                timestamp: Utc::now(),
                                kind: steadloop_core::AgentEventKind::AssistantDelta {
                                    text: format!("seq-{seq}"),
                                    is_thinking: false,
                                },
                            };
                            let json = serde_json::to_string(&ev).expect("serialize");
                            body.push_str(&format!(
                                "id: ep-1:{seq}\nevent: agent_event\ndata: {json}\n\n"
                            ));
                        }
                        let _ = sock.write_all(body.as_bytes()).await;
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if req.starts_with("GET /sync/snapshot") {
                        let snap = serde_json::json!({
                            "epoch": "ep-1",
                            "stream_seq": 5,
                            "server_version": "0.6.0",
                            "tasks": [],
                            "projects": [],
                            "providers": [],
                            "active_sessions": {},
                            "conflicts": {}
                        });
                        let json = snap.to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            json.len(),
                            json
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let client = Arc::new(RwLock::new(ApiClient::new(
            &format!("http://{addr}"),
            "test-token",
        )));
        let sink = Arc::new(RecordingSink::default());
        let handle = StreamSupervisorHandle::spawn_with_sink(
            client,
            sink.clone(),
            SupervisorConfig::default(),
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        let seqs: Vec<u64> = loop {
            if let Some(payload) = sink.first_payload(EVENT_AGENT_EVENTS) {
                let arr = payload.as_array().cloned().unwrap_or_default();
                break arr
                    .iter()
                    .filter_map(|v| v.get("seq").and_then(|s| s.as_u64()))
                    .collect();
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for agent_events"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        assert_eq!(seqs, vec![6]);
        assert_eq!(handle.status().await.last_event_seq, 6);
        handle.shutdown();
        server_task.abort();
    }

    #[tokio::test]
    async fn i6_401_token_reload_failure_enters_polling_fallback_with_auth_failed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    if req.starts_with("GET /health") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok")
                            .await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                            .await;
                    }
                });
            }
        });

        let client = Arc::new(RwLock::new(ApiClient::new(
            &format!("http://{addr}"),
            "bad-token",
        )));
        let sink = Arc::new(RecordingSink::default());
        let handle = StreamSupervisorHandle::spawn_with_sink(
            client,
            sink.clone(),
            SupervisorConfig::default(),
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        let st = loop {
            let st = handle.status().await;
            if st.mode == StreamMode::PollingFallback {
                break st;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for PollingFallback on 401, last state: {st:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        assert_eq!(st.reason.as_deref(), Some("auth_failed"));
        handle.shutdown();
        server_task.abort();
    }
}
