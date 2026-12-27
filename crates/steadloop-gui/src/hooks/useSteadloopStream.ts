import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api } from "../api/client";
import { canvasApi, type TaskConflictInfo } from "../api/canvas";
import { isTaskActive } from "../components/TaskList";
import type {
  AgentEvent,
  EnsureDaemonResult,
  LiveSessionSnapshot,
  ProjectRecord,
  ProviderHealthRecord,
  StreamStateSnapshot,
  SyncSnapshot,
  TaskRecord,
} from "../types/steadloop";
import { maybeNotifyTaskTransition } from "../utils/notifications";

const MAX_EVENTS_PER_TASK = 1000;

const INITIAL_STREAM_STATE: StreamStateSnapshot = {
  mode: "connecting",
  attempt: 0,
  reason: null,
  epoch: null,
  last_event_seq: 0,
  last_frame_at: null,
  last_sync_at: null,
  next_retry_at: null,
  last_error: null,
};

interface ProjectRemovedEvent {
  id: string;
  repo_path: string;
}

function mergeAgentEvents(
  existing: AgentEvent[],
  incoming: AgentEvent[],
): AgentEvent[] {
  if (incoming.length === 0) return existing;
  const seen = new Set(existing.map((e) => e.seq));
  const fresh = incoming.filter((e) => !seen.has(e.seq));
  if (fresh.length === 0) return existing;
  const merged = [...existing, ...fresh].sort((a, b) => a.seq - b.seq);
  if (merged.length > MAX_EVENTS_PER_TASK) {
    return merged.slice(merged.length - MAX_EVENTS_PER_TASK);
  }
  return merged;
}

export interface UseSteadloopStreamOptions {
  onTaskSettled?: (task: TaskRecord) => void;
}

export function useSteadloopStream(options: UseSteadloopStreamOptions = {}) {
  const [daemonOnline, setDaemonOnline] = useState(false);
  const [daemonChecking, setDaemonChecking] = useState(true);
  const [daemonInfo, setDaemonInfo] = useState<EnsureDaemonResult | null>(null);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);

  const [projects, setProjects] = useState<ProjectRecord[]>([]);
  const [tasks, setTasks] = useState<TaskRecord[]>([]);
  const [providers, setProviders] = useState<ProviderHealthRecord[]>([]);
  const [activeSessions, setActiveSessions] = useState<
    Record<string, LiveSessionSnapshot>
  >({});
  const [taskConflicts, setTaskConflicts] = useState<
    Record<string, TaskConflictInfo>
  >({});
  const [streamState, setStreamState] =
    useState<StreamStateSnapshot>(INITIAL_STREAM_STATE);
  const [agentEvents, setAgentEvents] = useState<Record<string, AgentEvent[]>>(
    {},
  );
  const [resyncNonce, setResyncNonce] = useState(0);
  const [reconnectingPast2s, setReconnectingPast2s] = useState(false);

  const tasksRef = useRef<TaskRecord[]>([]);
  tasksRef.current = tasks;

  const onTaskSettledRef = useRef(options.onTaskSettled);
  onTaskSettledRef.current = options.onTaskSettled;

  const refreshAll = useCallback(async () => {
    try {
      const status = await api.getDaemonStatus();
      setDaemonOnline(status.healthy);
      setProviders(status.providers);
      const [projs, taskList, sessions, conflicts] = await Promise.all([
        api.listProjects(),
        api.listTasks(),
        api.listActiveSessions().catch(() => ({})),
        canvasApi.getTaskConflicts().catch(() => ({})),
      ]);
      const prevMap = new Map(tasksRef.current.map((t) => [t.id, t]));
      if (prevMap.size > 0) {
        for (const nextTask of taskList) {
          void maybeNotifyTaskTransition(prevMap.get(nextTask.id), nextTask);
        }
      }
      setProjects(projs);
      setTasks(taskList);
      setActiveSessions(sessions);
      setTaskConflicts(conflicts);
      setErrorBanner(null);
    } catch {
      setDaemonOnline(false);
    }
  }, []);

  const connectDaemon = useCallback(async () => {
    setDaemonChecking(true);
    try {
      const res = await api.ensureDaemonRunning();
      setDaemonInfo(res);
      setDaemonOnline(res.online);
      if (res.online) {
        await api.triggerStreamResync().catch(() => {});
        await refreshAll();
      }
    } catch (e) {
      setDaemonOnline(false);
      setErrorBanner(String(e));
    } finally {
      setDaemonChecking(false);
    }
  }, [refreshAll]);

  const triggerResync = useCallback(async () => {
    try {
      await api.triggerStreamResync();
    } catch (e) {
      setErrorBanner(String(e));
    }
  }, []);

  // Subscribe to all 9 steadloop://* Tauri events
  useEffect(() => {
    let cancelled = false;
    const unlisteners: UnlistenFn[] = [];

    const setup = async () => {
      const regs = await Promise.all([
        listen<StreamStateSnapshot>("steadloop://stream-state", (event) => {
          if (cancelled) return;
          const next = event.payload;
          setStreamState(next);
          if (next.mode === "live") {
            setDaemonOnline(true);
            setErrorBanner(null);
          } else if (next.mode === "offline") {
            setDaemonOnline(false);
          }
        }),
        listen<SyncSnapshot>("steadloop://snapshot", (event) => {
          if (cancelled) return;
          const snap = event.payload;
          setDaemonOnline(true);
          setTasks(snap.tasks);
          setProjects(snap.projects);
          setProviders(snap.providers);
          setActiveSessions(snap.active_sessions ?? {});
          setTaskConflicts(snap.conflicts ?? {});
          setErrorBanner(null);
          setResyncNonce((n) => n + 1);
        }),
        listen<TaskRecord>("steadloop://task-updated", (event) => {
          if (cancelled) return;
          const next = event.payload;
          const prev = tasksRef.current.find((t) => t.id === next.id);
          void maybeNotifyTaskTransition(prev, next);

          setTasks((curr) => {
            const idx = curr.findIndex((t) => t.id === next.id);
            if (idx === -1) return [next, ...curr];
            const copy = [...curr];
            copy[idx] = next;
            return copy;
          });

          if (!isTaskActive(next.state)) {
            setActiveSessions((curr) => {
              if (!(next.id in curr)) return curr;
              const copy = { ...curr };
              delete copy[next.id];
              return copy;
            });
          }

          if (
            prev?.state !== next.state &&
            (next.state === "COMPLETED" ||
              next.state === "REVIEW_REQUIRED" ||
              next.state === "FAILED")
          ) {
            onTaskSettledRef.current?.(next);
          }
        }),
        listen<ProjectRecord>("steadloop://project-updated", (event) => {
          if (cancelled) return;
          const next = event.payload;
          setProjects((curr) => {
            const idx = curr.findIndex((p) => p.id === next.id);
            if (idx === -1) return [...curr, next];
            const copy = [...curr];
            copy[idx] = next;
            return copy;
          });
        }),
        listen<ProjectRemovedEvent>("steadloop://project-removed", (event) => {
          if (cancelled) return;
          const removedId = event.payload.id;
          setProjects((curr) => curr.filter((p) => p.id !== removedId));
        }),
        listen<ProviderHealthRecord[]>(
          "steadloop://provider-health",
          (event) => {
            if (cancelled) return;
            setProviders(event.payload);
          },
        ),
        listen<Record<string, TaskConflictInfo>>(
          "steadloop://conflicts-updated",
          (event) => {
            if (cancelled) return;
            setTaskConflicts(event.payload ?? {});
          },
        ),
        listen<AgentEvent[]>("steadloop://agent-events", (event) => {
          if (cancelled) return;
          const batch = event.payload;
          if (!Array.isArray(batch) || batch.length === 0) return;

          const byTask = new Map<string, AgentEvent[]>();
          for (const item of batch) {
            const list = byTask.get(item.task_id);
            if (list) list.push(item);
            else byTask.set(item.task_id, [item]);
          }

          setAgentEvents((curr) => {
            const next = { ...curr };
            for (const [taskId, items] of byTask.entries()) {
              next[taskId] = mergeAgentEvents(curr[taskId] ?? [], items);
            }
            return next;
          });

          setActiveSessions((curr) => {
            let changed = false;
            const next = { ...curr };
            for (const item of batch) {
              const existing = next[item.task_id];
              if (item.kind.type === "session_finished") {
                if (existing) {
                  delete next[item.task_id];
                  changed = true;
                }
                continue;
              }
              if (existing) {
                const updated = {
                  ...existing,
                  last_event_at: item.timestamp,
                  last_seq: Math.max(existing.last_seq, item.seq),
                };
                if (item.kind.type === "phase_changed") {
                  updated.phase = item.kind.phase;
                  updated.current_activity = item.kind.summary;
                } else if (item.kind.type === "tool_call_started") {
                  updated.phase = "calling_tool";
                  updated.current_activity = item.kind.tool_name;
                  updated.tool_calls_count += 1;
                } else if (item.kind.type === "check_started") {
                  updated.phase = "waiting";
                  updated.current_activity = `Steadloop runs ${item.kind.command}`;
                } else if (item.kind.type === "check_finished") {
                  updated.current_activity = `${item.kind.run.command}: ${item.kind.run.summary}`;
                }
                next[item.task_id] = updated;
                changed = true;
              }
            }
            return changed ? next : curr;
          });
        }),
        listen<unknown>("steadloop://resync-required", () => {
          if (cancelled) return;
          setResyncNonce((n) => n + 1);
        }),
      ]);

      if (cancelled) {
        for (const unlisten of regs) unlisten();
        return;
      }
      unlisteners.push(...regs);

      try {
        const status = await api.getStreamStatus();
        if (!cancelled) {
          setStreamState(status);
          if (status.mode === "live") {
            setDaemonOnline(true);
            await api.triggerStreamResync().catch(() => {});
          }
        }
      } catch {
        // Non-fatal if stream supervisor is not ready yet
      }
    };

    void setup();

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, []);

  useEffect(() => {
    void connectDaemon();
  }, [connectDaemon]);

  // Track reconnecting past 2s so fallback polling only engages when needed
  useEffect(() => {
    if (streamState.mode !== "reconnecting") {
      setReconnectingPast2s(false);
      return;
    }
    const timer = setTimeout(() => {
      setReconnectingPast2s(true);
    }, 2000);
    return () => clearTimeout(timer);
  }, [streamState.mode]);

  const hasActiveTasks = useMemo(
    () => tasks.some((t) => isTaskActive(t.state)),
    [tasks],
  );

  // Stop 1.5s/5s refreshAll loop while streamState.mode === "live"
  useEffect(() => {
    const shouldPoll =
      streamState.mode === "polling_fallback" ||
      (streamState.mode === "reconnecting" && reconnectingPast2s);
    if (!shouldPoll) return;

    const ms = hasActiveTasks ? 1500 : 5000;
    const timer = setInterval(() => {
      void refreshAll();
    }, ms);
    return () => clearInterval(timer);
  }, [streamState.mode, reconnectingPast2s, hasActiveTasks, refreshAll]);

  return {
    daemonOnline,
    daemonChecking,
    daemonInfo,
    errorBanner,
    setErrorBanner,
    projects,
    tasks,
    providers,
    activeSessions,
    taskConflicts,
    streamState,
    agentEvents,
    resyncNonce,
    refreshAll,
    connectDaemon,
    triggerResync,
  };
}
