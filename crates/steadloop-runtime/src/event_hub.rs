use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use steadloop_core::{ResyncReason, StreamEnvelope, StreamHello, StreamPayload};
use tokio::sync::broadcast;

const BROADCAST_CAPACITY: usize = 1024;

struct RingState {
    ring: VecDeque<StreamEnvelope>,
    next_seq: u64,
}

pub struct SubscriptionInit {
    pub hello: StreamHello,
    pub replay: Vec<StreamEnvelope>,
    pub resync_reason: Option<ResyncReason>,
    pub rx: broadcast::Receiver<StreamEnvelope>,
}

struct EventHubInner {
    epoch: String,
    ring_capacity: usize,
    state: Mutex<RingState>,
    tx: broadcast::Sender<StreamEnvelope>,
    shutdown_tx: broadcast::Sender<()>,
    shutting_down: AtomicBool,
}

/// Single-daemon monotonic event hub with a bounded replay ring buffer and
/// broadcast channel for live SSE tailing.
#[derive(Clone)]
pub struct EventHub {
    inner: Arc<EventHubInner>,
}

impl EventHub {
    pub fn new(ring_capacity: usize) -> Self {
        let cap = ring_capacity.max(1);
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (shutdown_tx, _) = broadcast::channel(16);
        Self {
            inner: Arc::new(EventHubInner {
                epoch: uuid::Uuid::new_v4().to_string(),
                ring_capacity: cap,
                state: Mutex::new(RingState {
                    ring: VecDeque::with_capacity(cap),
                    next_seq: 1,
                }),
                tx,
                shutdown_tx,
                shutting_down: AtomicBool::new(false),
            }),
        }
    }

    pub fn epoch(&self) -> &str {
        &self.inner.epoch
    }

    pub fn current_seq(&self) -> u64 {
        let state = self.inner.state.lock().expect("event_hub mutex poisoned");
        state.next_seq.saturating_sub(1)
    }

    pub fn publish(&self, payload: StreamPayload) -> StreamEnvelope {
        let mut state = self.inner.state.lock().expect("event_hub mutex poisoned");
        let seq = state.next_seq;
        state.next_seq += 1;
        let envelope = StreamEnvelope {
            epoch: self.inner.epoch.clone(),
            seq,
            payload,
        };
        if state.ring.len() == self.inner.ring_capacity {
            state.ring.pop_front();
        }
        state.ring.push_back(envelope.clone());
        let _ = self.inner.tx.send(envelope.clone());
        envelope
    }

    /// Subscribes to the live stream and computes any replay or resync state
    /// from an optional `Last-Event-ID` (`"<epoch>:<seq>"`).
    pub fn subscribe_from(&self, last_event_id: Option<&str>) -> SubscriptionInit {
        // Subscribe to broadcast before locking the ring buffer so zero events
        // can be missed between the replay snapshot and live tailing.
        let rx = self.inner.tx.subscribe();
        let state = self.inner.state.lock().expect("event_hub mutex poisoned");
        let current_seq = state.next_seq.saturating_sub(1);

        let mut replay = Vec::new();
        let mut resync_reason = None;

        if let Some(raw_id) = last_event_id.map(str::trim).filter(|s| !s.is_empty()) {
            match raw_id.split_once(':') {
                Some((ep, seq_str)) if ep == self.inner.epoch => match seq_str.parse::<u64>() {
                    Ok(last_seq) if last_seq >= current_seq => {}
                    Ok(last_seq) => match state.ring.front() {
                        Some(oldest) => {
                            let cursor_valid = if last_seq == 0 {
                                oldest.seq == 1
                            } else {
                                last_seq >= oldest.seq
                            };
                            if cursor_valid {
                                replay = state
                                    .ring
                                    .iter()
                                    .filter(|e| e.seq > last_seq)
                                    .cloned()
                                    .collect();
                            } else {
                                resync_reason = Some(ResyncReason::BufferEvicted);
                            }
                        }
                        None => {
                            resync_reason = Some(ResyncReason::BufferEvicted);
                        }
                    },
                    Err(_) => {
                        resync_reason = Some(ResyncReason::EpochChanged);
                    }
                },
                _ => {
                    resync_reason = Some(ResyncReason::EpochChanged);
                }
            }
        }

        let hello = StreamHello {
            epoch: self.inner.epoch.clone(),
            current_seq,
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            replay_count: replay.len(),
            requires_resync: resync_reason.is_some(),
        };

        SubscriptionInit {
            hello,
            replay,
            resync_reason,
            rx,
        }
    }

    pub fn publish_daemon_shutting_down(&self) {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        let _ = self.inner.shutdown_tx.send(());
    }

    pub fn subscribe_shutdown(&self) -> broadcast::Receiver<()> {
        self.inner.shutdown_tx.subscribe()
    }

    pub fn is_shutting_down(&self) -> bool {
        self.inner.shutting_down.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_from_ring_buffer_and_eviction_detection() {
        let hub = EventHub::new(3);
        let e1 = hub.publish(StreamPayload::ProjectRemoved {
            id: "1".into(),
            repo_path: "/a".into(),
        });
        let _e2 = hub.publish(StreamPayload::ProjectRemoved {
            id: "2".into(),
            repo_path: "/b".into(),
        });
        let _e3 = hub.publish(StreamPayload::ProjectRemoved {
            id: "3".into(),
            repo_path: "/c".into(),
        });
        let _e4 = hub.publish(StreamPayload::ProjectRemoved {
            id: "4".into(),
            repo_path: "/d".into(),
        });

        // Cursor e1 (seq 1) was evicted; oldest in ring is seq 2
        let evicted = hub.subscribe_from(Some(&format!("{}:{}", hub.epoch(), e1.seq)));
        assert_eq!(evicted.resync_reason, Some(ResyncReason::BufferEvicted));
        assert!(evicted.hello.requires_resync);

        // Cursor seq 2 replays 3 and 4
        let ok = hub.subscribe_from(Some(&format!("{}:2", hub.epoch())));
        assert_eq!(ok.resync_reason, None);
        assert!(!ok.hello.requires_resync);
        assert_eq!(ok.hello.replay_count, 2);
        assert_eq!(
            ok.replay.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![3, 4]
        );

        // Wrong epoch triggers EpochChanged
        let stale = hub.subscribe_from(Some("other-epoch:1"));
        assert_eq!(stale.resync_reason, Some(ResyncReason::EpochChanged));
        assert!(stale.hello.requires_resync);
    }

    #[test]
    fn subscribe_from_seq_zero_replays_when_un_evicted_and_resyncs_after_eviction() {
        let hub = EventHub::new(2);
        let _ = hub.publish(StreamPayload::ProjectRemoved {
            id: "1".into(),
            repo_path: "/a".into(),
        });
        let sub = hub.subscribe_from(Some(&format!("{}:0", hub.epoch())));
        assert_eq!(sub.resync_reason, None);
        assert_eq!(sub.replay.len(), 1);
        assert_eq!(sub.replay[0].seq, 1);

        let _ = hub.publish(StreamPayload::ProjectRemoved {
            id: "2".into(),
            repo_path: "/b".into(),
        });
        let _ = hub.publish(StreamPayload::ProjectRemoved {
            id: "3".into(),
            repo_path: "/c".into(),
        });
        let evicted = hub.subscribe_from(Some(&format!("{}:0", hub.epoch())));
        assert_eq!(evicted.resync_reason, Some(ResyncReason::BufferEvicted));
    }

    #[test]
    fn shutdown_signal_notifies_subscribers() {
        let hub = EventHub::new(0); // guarded to >= 1
        assert!(!hub.is_shutting_down());
        let mut rx = hub.subscribe_shutdown();
        hub.publish_daemon_shutting_down();
        assert!(hub.is_shutting_down());
        assert!(rx.try_recv().is_ok());
    }
}
