import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRightLeft,
  Check,
  CheckCircle2,
  Copy,
  FileCode2,
  FileText,
  GitBranch,
  History,
  Pause,
  Play,
  RotateCcw,
  Terminal,
  XCircle,
} from "lucide-react";
import { api } from "../api/client";
import type {
  AgentEvent,
  BlockedReason,
  Checkpoint,
  ExecutionRecord,
  LiveSessionSnapshot,
  ProviderHealthRecord,
  StreamMode,
  TaskDetailResponse,
  TaskRecord,
  WorktreeDiff,
} from "../types/steadloop";
import { SessionTimeline } from "./SessionTimeline";
import {
  formatStateLabel,
  isTaskActive,
  relativeTime,
  stateBadgeClass,
} from "./TaskList";

type InspectorTab = "output" | "diff" | "checkpoints" | "prompt";

function formatBlockedReason(reason: BlockedReason): string {
  switch (reason) {
    case "auth_required":
      return "Auth required";
    case "manual_pause":
      return "Paused";
    case "cooldown_waiting":
      return "Waiting for cooldown";
    case "no_available_provider":
      return "No available provider";
    case "no_installed_provider":
      return "No installed provider";
    case "dependency_failed":
      return "Dependency failed";
    case "max_handoffs_reached":
      return "Max handoffs reached";
    case "missing_worktree":
      return "Missing worktree";
  }
}

interface TaskInspectorProps {
  task: TaskRecord | null;
  initialTab?: InspectorTab;
  streamMode?: StreamMode;
  streamEvents?: AgentEvent[];
  liveSessionFromStream?: LiveSessionSnapshot | null;
  providers?: ProviderHealthRecord[];
  resyncNonce?: number;
  onTaskUpdated: () => void;
  onError: (msg: string) => void;
  onArchiveToggle?: (task: TaskRecord) => void;
  onCloneRetry?: (task: TaskRecord) => void;
}

function renderDiffLines(diffText: string) {
  if (!diffText.trim()) {
    return (
      <div style={{ padding: 24, color: "var(--text-muted)", textAlign: "center" }}>
        No uncommitted changes in this worktree yet.
      </div>
    );
  }

  return diffText.split("\n").map((line, i) => {
    let background = "transparent";
    let color = "var(--text-secondary)";
    let fontWeight: number | undefined;

    if (line.startsWith("diff --git") || line.startsWith("+++ ") || line.startsWith("--- ")) {
      color = "var(--text-primary)";
      fontWeight = 700;
    } else if (line.startsWith("@@")) {
      background = "var(--diff-hunk-bg)";
      color = "var(--diff-hunk-text)";
    } else if (line.startsWith("+")) {
      background = "var(--diff-add-bg)";
      color = "var(--diff-add-text)";
    } else if (line.startsWith("-")) {
      background = "var(--diff-del-bg)";
      color = "var(--diff-del-text)";
    }

    return (
      <div
        key={i}
        className="mono"
        style={{
          background,
          color,
          fontWeight,
          fontSize: 12,
          lineHeight: 1.55,
          padding: "0 12px",
          whiteSpace: "pre-wrap",
          wordBreak: "break-word",
        }}
      >
        {line || " "}
      </div>
    );
  });
}

export function TaskInspector({
  task,
  initialTab,
  streamMode,
  streamEvents,
  liveSessionFromStream,
  providers = [],
  resyncNonce = 0,
  onTaskUpdated,
  onError,
  onArchiveToggle,
  onCloneRetry,
}: TaskInspectorProps) {
  const [tab, setTab] = useState<InspectorTab>(initialTab ?? "output");
  const [detail, setDetail] = useState<TaskDetailResponse | null>(null);
  const [checkpoints, setCheckpoints] = useState<Checkpoint[]>([]);
  const [diff, setDiff] = useState<WorktreeDiff | null>(null);
  const [logs, setLogs] = useState<string>("");
  const [rawView, setRawView] = useState<boolean>(false);
  const [events, setEvents] = useState<AgentEvent[]>([]);
  const [liveSession, setLiveSession] = useState<LiveSessionSnapshot | null>(null);
  const [executions, setExecutions] = useState<ExecutionRecord[]>([]);
  const [copiedDiff, setCopiedDiff] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);
  const [switchOpen, setSwitchOpen] = useState(false);
  const [switchReason, setSwitchReason] = useState("");

  const maxKnownSeqRef = useRef<Map<string, number>>(new Map());
  const diffTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastToolSeqRef = useRef<number>(0);
  const logOffsetRef = useRef<number>(0);

  const activeTaskId = task?.id ?? null;
  const isLiveStream = streamMode === "live";

  useEffect(() => {
    if (initialTab) {
      setTab(initialTab);
    }
  }, [activeTaskId, initialTab]);

  // Reset per-task display state when switching tasks; seed cursor at 0 since events are cleared
  useEffect(() => {
    if (activeTaskId) {
      maxKnownSeqRef.current.set(activeTaskId, 0);
    }
    setLogs("");
    logOffsetRef.current = 0;
    setEvents([]);
    setLiveSession(null);
    setExecutions([]);
    setDiff(null);
    setCheckpoints([]);
    setDetail(null);
    setSwitchOpen(false);
    setSwitchReason("");
    lastToolSeqRef.current = 0;
  }, [activeTaskId]);

  const scheduleDiffRefresh = useCallback((taskId: string) => {
    if (diffTimerRef.current) clearTimeout(diffTimerRef.current);
    diffTimerRef.current = setTimeout(() => {
      api
        .getTaskDiff(taskId)
        .then((df) => setDiff(df))
        .catch(() => {});
    }, 500);
  }, []);

  useEffect(() => {
    return () => {
      if (diffTimerRef.current) clearTimeout(diffTimerRef.current);
    };
  }, []);

  // Fetch detail, checkpoints, diff, executions on open/update; poll ONLY when not live
  useEffect(() => {
    if (!activeTaskId) return;
    let cancelled = false;

    const load = async () => {
      try {
        const [d, cps, df, execs] = await Promise.all([
          api.getTaskDetail(activeTaskId),
          api.getTaskCheckpoints(activeTaskId),
          api.getTaskDiff(activeTaskId),
          api.listExecutions(activeTaskId),
        ]);
        if (!cancelled) {
          setDetail(d);
          setCheckpoints(cps);
          setDiff(df);
          setExecutions(execs);
          if (d.live_session) {
            setLiveSession(d.live_session);
          }
        }
      } catch (e) {
        if (!cancelled) onError(String(e));
      }
    };

    void load();
    if (isLiveStream) {
      return () => {
        cancelled = true;
      };
    }

    const interval = setInterval(load, task && isTaskActive(task.state) ? 2000 : 6000);
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, [activeTaskId, task?.state, task?.updated_at, isLiveStream, resyncNonce]);

  // Debounced diff refresh on state transition
  useEffect(() => {
    if (!activeTaskId || !task?.state) return;
    scheduleDiffRefresh(activeTaskId);
  }, [activeTaskId, task?.state, scheduleDiffRefresh]);

  // Catch-up pagination on open or resync_required (persistent cursor per task)
  useEffect(() => {
    if (!activeTaskId) return;
    let cancelled = false;

    const catchUp = async () => {
      let cursor = maxKnownSeqRef.current.get(activeTaskId) ?? 0;
      while (!cancelled) {
        try {
          const resp = await api.getTaskEvents(activeTaskId, cursor, 500, 0);
          if (cancelled) return;
          if (resp.events.length > 0) {
            cursor = Math.max(cursor, resp.last_seq);
            maxKnownSeqRef.current.set(activeTaskId, cursor);
            setEvents((prev) => {
              const seen = new Set(prev.map((e) => e.seq));
              const fresh = resp.events.filter((e) => !seen.has(e.seq));
              return fresh.length > 0 ? [...prev, ...fresh] : prev;
            });
          }
          if (resp.live_session) {
            setLiveSession(resp.live_session);
          }
          if (resp.events.length < 500) break;
        } catch {
          break;
        }
      }
    };

    void catchUp();
    return () => {
      cancelled = true;
    };
  }, [activeTaskId, resyncNonce]);

  // Ingest live steadloop://agent-events while stream is live
  useEffect(() => {
    if (!activeTaskId || !streamEvents || streamEvents.length === 0) return;
    let maxSeq = maxKnownSeqRef.current.get(activeTaskId) ?? 0;
    let hasToolFinished = false;
    const incoming: AgentEvent[] = [];

    for (const ev of streamEvents) {
      if (ev.seq > maxSeq) {
        maxSeq = ev.seq;
      }
      incoming.push(ev);
      if (
        ev.kind.type === "tool_call_finished" &&
        ev.seq > lastToolSeqRef.current
      ) {
        lastToolSeqRef.current = ev.seq;
        hasToolFinished = true;
      }
    }

    maxKnownSeqRef.current.set(activeTaskId, maxSeq);
    setEvents((prev) => {
      const seen = new Set(prev.map((e) => e.seq));
      const fresh = incoming.filter((e) => !seen.has(e.seq));
      return fresh.length > 0 ? [...prev, ...fresh] : prev;
    });

    if (hasToolFinished) {
      scheduleDiffRefresh(activeTaskId);
    }
  }, [activeTaskId, streamEvents, scheduleDiffRefresh]);

  // Sync live session from SSE stream
  useEffect(() => {
    if (liveSessionFromStream !== undefined) {
      setLiveSession(liveSessionFromStream);
    }
  }, [liveSessionFromStream]);

  // Fallback event long-poll ONLY when stream is NOT live
  useEffect(() => {
    if (!activeTaskId || isLiveStream) return;
    let cancelled = false;

    const pump = async () => {
      while (!cancelled) {
        try {
          const cursor = maxKnownSeqRef.current.get(activeTaskId) ?? 0;
          const isActiveNow = Boolean(task && isTaskActive(task.state));
          const resp = await api.getTaskEvents(
            activeTaskId,
            cursor,
            200,
            isActiveNow ? 1500 : 0,
          );
          if (cancelled) return;
          if (resp.events.length > 0) {
            const nextCursor = Math.max(cursor, resp.last_seq);
            maxKnownSeqRef.current.set(activeTaskId, nextCursor);
            setEvents((prev) => {
              const seen = new Set(prev.map((e) => e.seq));
              const fresh = resp.events.filter((e) => !seen.has(e.seq));
              return fresh.length > 0 ? [...prev, ...fresh] : prev;
            });
            if (resp.events.some((e) => e.kind.type === "tool_call_finished")) {
              scheduleDiffRefresh(activeTaskId);
            }
          }
          setLiveSession(resp.live_session);
          if (!resp.running) {
            await new Promise((r) => setTimeout(r, 4000));
          }
        } catch {
          if (cancelled) return;
          await new Promise((r) => setTimeout(r, 2000));
        }
      }
    };

    void pump();
    return () => {
      cancelled = true;
    };
  }, [activeTaskId, isLiveStream, task?.state, scheduleDiffRefresh]);

  // Raw log fetch (poll ONLY when tab === "output" AND rawView is active)
  useEffect(() => {
    if (!activeTaskId || tab !== "output" || !rawView) return;
    let cancelled = false;
    let currentOffset = logOffsetRef.current;

    const pollLogs = async () => {
      try {
        const res = await api.getTaskLogs(activeTaskId, currentOffset);
        if (cancelled) return;
        if (res.content) {
          setLogs((prev) => prev + res.content);
        }
        if (res.offset !== currentOffset) {
          currentOffset = res.offset;
          logOffsetRef.current = res.offset;
        }
      } catch {
        // Ignore transient log polling errors
      }
    };

    void pollLogs();
    if (isLiveStream) {
      return () => {
        cancelled = true;
      };
    }

    const interval = setInterval(
      pollLogs,
      task && isTaskActive(task.state) ? 1000 : 4000,
    );
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, [activeTaskId, tab, rawView, isLiveStream, task?.state]);

  if (!task) {
    return (
      <main
        style={{
          background: "var(--bg-panel)",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          color: "var(--text-muted)",
          padding: 32,
          textAlign: "center",
        }}
      >
        <Terminal size={32} style={{ opacity: 0.4, marginBottom: 12 }} />
        <div style={{ fontSize: 15, fontWeight: 600, color: "var(--text-primary)" }}>
          Select a task to inspect
        </div>
        <p style={{ maxWidth: 360, marginTop: 6, fontSize: 12.5 }}>
          View real-time agent output, review untruncated Git diffs, inspect handoff
          checkpoints, or create a new task with <span className="mono">⌘N</span>.
        </p>
      </main>
    );
  }

  const currentTask = detail?.task ?? task;
  const active = isTaskActive(currentTask.state);

  const runAction = async (fn: () => Promise<unknown>) => {
    setActionBusy(true);
    try {
      await fn();
      onTaskUpdated();
    } catch (e) {
      onError(String(e));
    } finally {
      setActionBusy(false);
    }
  };

  const handleCopyDiff = async () => {
    if (!diff?.full_diff) return;
    await navigator.clipboard.writeText(diff.full_diff);
    setCopiedDiff(true);
    setTimeout(() => setCopiedDiff(false), 1500);
  };

  const tabs: { id: InspectorTab; label: string; icon: typeof Terminal; count?: number }[] = [
    { id: "output", label: "Session", icon: Terminal },
    {
      id: "diff",
      label: "Git Diff",
      icon: FileCode2,
      count: diff?.changed_files.length,
    },
    {
      id: "checkpoints",
      label: "Checkpoints",
      icon: History,
      count: checkpoints.length,
    },
    { id: "prompt", label: "Prompt", icon: FileText },
  ];

  return (
    <main
      style={{
        background: "var(--bg-panel)",
        display: "flex",
        flexDirection: "column",
        height: "100%",
        overflow: "hidden",
      }}
    >
      {/* Task Header */}
      <header
        style={{
          padding: "16px 20px 12px",
          borderBottom: "1px solid var(--border-subtle)",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "flex-start",
            justifyContent: "space-between",
            gap: 16,
          }}
        >
          <div style={{ minWidth: 0 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <h1 style={{ margin: 0, fontSize: 16, fontWeight: 700 }}>
                {currentTask.title}
              </h1>
              <span className={stateBadgeClass(currentTask.state)}>
                {formatStateLabel(currentTask.state)}
              </span>
              {currentTask.state === "BLOCKED" && currentTask.blocked_reason && (
                <span
                  className="badge"
                  style={{
                    background: "var(--bg-elevated)",
                    color: "var(--text-secondary)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  {formatBlockedReason(currentTask.blocked_reason)}
                </span>
              )}
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 12,
                flexWrap: "wrap",
                marginTop: 6,
                fontSize: 11.5,
                color: "var(--text-secondary)",
              }}
            >
              <span className="mono">{currentTask.repo_path}</span>
              {currentTask.branch_name && (
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  <GitBranch size={12} />
                  <span className="mono">{currentTask.branch_name}</span>
                </span>
              )}
              <span>
                Role: <strong>{currentTask.role}</strong>
              </span>
              <span>
                Effort: <strong>{currentTask.effort}</strong>
              </span>
              <span>Attempts: {currentTask.attempt_count}</span>
              <span>Updated {relativeTime(currentTask.updated_at)}</span>
            </div>
          </div>

          {/* Contextual Actions */}
          <div style={{ display: "flex", gap: 8, flexShrink: 0, position: "relative" }}>
            {(active ||
              (currentTask.state === "BLOCKED" &&
                currentTask.blocked_reason === "manual_pause")) && (
              <>
                {active && (
                  <button
                    className="btn"
                    disabled={actionBusy}
                    onClick={() => runAction(() => api.pauseTask(currentTask.id))}
                    title="Pause task and preserve checkpoint"
                  >
                    <Pause size={13} />
                    Pause
                  </button>
                )}
                <div style={{ position: "relative" }}>
                  <button
                    className="btn"
                    disabled={actionBusy}
                    onClick={() => setSwitchOpen((v) => !v)}
                    title="Hand off task to another provider"
                  >
                    <ArrowRightLeft size={13} />
                    Switch Provider…
                  </button>
                  {switchOpen && (
                    <div
                      style={{
                        position: "absolute",
                        right: 0,
                        top: "calc(100% + 6px)",
                        width: 240,
                        background: "var(--bg-panel)",
                        border: "1px solid var(--border-strong)",
                        borderRadius: 8,
                        padding: 10,
                        boxShadow: "var(--shadow-modal)",
                        zIndex: 50,
                        display: "flex",
                        flexDirection: "column",
                        gap: 6,
                      }}
                    >
                      <div style={{ fontSize: 11, fontWeight: 600, color: "var(--text-secondary)" }}>
                        Hand off to provider
                      </div>
                      <input
                        type="text"
                        value={switchReason}
                        onChange={(e) => setSwitchReason(e.target.value)}
                        placeholder="Optional reason..."
                        style={{
                          width: "100%",
                          padding: "4px 8px",
                          fontSize: 11.5,
                          borderRadius: 5,
                          border: "1px solid var(--border-subtle)",
                          background: "var(--bg-input)",
                          color: "var(--text-primary)",
                        }}
                      />
                      <button
                        className="btn"
                        style={{ justifyContent: "space-between", fontSize: 11.5 }}
                        disabled={actionBusy}
                        onClick={() => {
                          setSwitchOpen(false);
                          void runAction(() =>
                            api.handoffTask(
                              currentTask.id,
                              null,
                              switchReason.trim() || null,
                            ),
                          );
                        }}
                      >
                        <span>Auto-select best</span>
                        <span style={{ color: "var(--text-muted)" }}>auto</span>
                      </button>
                      {providers
                        .filter((p) => !p.manually_disabled)
                        .map((p) => (
                          <button
                            key={p.provider}
                            className="btn"
                            style={{ justifyContent: "space-between", fontSize: 11.5 }}
                            disabled={
                              actionBusy || p.provider === currentTask.assigned_provider
                            }
                            onClick={() => {
                              setSwitchOpen(false);
                              void runAction(() =>
                                api.handoffTask(
                                  currentTask.id,
                                  p.provider,
                                  switchReason.trim() || null,
                                ),
                              );
                            }}
                          >
                            <span className="mono">{p.provider}</span>
                            <span style={{ fontSize: 10, color: "var(--text-muted)" }}>
                              {p.provider === currentTask.assigned_provider
                                ? "current"
                                : p.state}
                            </span>
                          </button>
                        ))}
                    </div>
                  )}
                </div>
              </>
            )}

            {active && (
              <button
                className="btn btn-danger"
                disabled={actionBusy}
                onClick={() => runAction(() => api.cancelTask(currentTask.id))}
              >
                <XCircle size={13} />
                Stop
              </button>
            )}

            {currentTask.state === "BLOCKED" && (
              <>
                <button
                  className="btn btn-primary"
                  disabled={actionBusy}
                  onClick={() => runAction(() => api.resumeTask(currentTask.id))}
                >
                  <Play size={13} />
                  Resume
                </button>
                <button
                  className="btn btn-danger"
                  disabled={actionBusy}
                  onClick={() => runAction(() => api.cancelTask(currentTask.id))}
                >
                  <XCircle size={13} />
                  Stop
                </button>
              </>
            )}

            {(currentTask.state === "FAILED" ||
              currentTask.state === "CANCELLED") && (
              <button
                className="btn btn-primary"
                disabled={actionBusy}
                onClick={() => runAction(() => api.resumeTask(currentTask.id))}
              >
                <RotateCcw size={13} />
                Retry
              </button>
            )}

            {currentTask.state === "REVIEW_REQUIRED" && (
              <button
                className="btn btn-success"
                disabled={actionBusy}
                onClick={() => runAction(() => api.approveTask(currentTask.id))}
              >
                <CheckCircle2 size={13} />
                Approve & Complete
              </button>
            )}

            {(currentTask.state === "COMPLETED" ||
              currentTask.state === "FAILED" ||
              currentTask.state === "CANCELLED") && (
              <>
                {onArchiveToggle && (
                  <button
                    className="btn"
                    disabled={actionBusy}
                    onClick={() => onArchiveToggle(currentTask)}
                  >
                    {currentTask.archived_at ? "Unarchive" : "Archive"}
                  </button>
                )}
                {onCloneRetry &&
                  (currentTask.state === "FAILED" ||
                    currentTask.state === "CANCELLED") && (
                    <button
                      className="btn btn-primary"
                      disabled={actionBusy}
                      onClick={() => onCloneRetry(currentTask)}
                    >
                      Clone &amp; Retry
                    </button>
                  )}
              </>
            )}
          </div>
        </div>

        {currentTask.last_error && (
          <div
            style={{
              marginTop: 10,
              padding: "8px 10px",
              borderRadius: 7,
              background: "var(--red-soft)",
              border: "1px solid rgba(239, 68, 68, 0.3)",
              color: "var(--red)",
              fontSize: 12,
              display: "flex",
              alignItems: "center",
              gap: 8,
            }}
          >
            <AlertTriangle size={14} style={{ flexShrink: 0 }} />
            <span>{currentTask.last_error}</span>
          </div>
        )}
      </header>

      {/* Tabs */}
      <nav
        style={{
          display: "flex",
          alignItems: "center",
          gap: 4,
          padding: "0 20px",
          borderBottom: "1px solid var(--border-subtle)",
          background: "var(--bg-panel)",
        }}
      >
        {tabs.map((item) => {
          const Icon = item.icon;
          const isSelected = tab === item.id;
          return (
            <button
              key={item.id}
              onClick={() => setTab(item.id)}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 6,
                padding: "10px 12px",
                border: "none",
                borderBottom: isSelected
                  ? "2px solid var(--accent-text)"
                  : "2px solid transparent",
                background: "transparent",
                color: isSelected ? "var(--text-primary)" : "var(--text-secondary)",
                fontWeight: isSelected ? 600 : 500,
                fontSize: 12.5,
              }}
            >
              <Icon size={13} />
              <span>{item.label}</span>
              {item.count !== undefined && item.count > 0 && (
                <span
                  style={{
                    background: "var(--bg-surface)",
                    borderRadius: 999,
                    padding: "1px 6px",
                    fontSize: 10.5,
                    color: "var(--text-secondary)",
                  }}
                >
                  {item.count}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      {/* Tab Body */}
      <div style={{ flex: 1, overflowY: "auto", padding: 18 }}>
        {tab === "output" && (
          <SessionTimeline
            active={active}
            taskState={currentTask.state}
            events={events}
            liveSession={liveSession ?? detail?.live_session ?? null}
            executions={executions}
            rawLogs={logs}
            followUpBusy={actionBusy}
            viewMode={rawView ? "raw" : "timeline"}
            onViewModeChange={(m) => setRawView(m === "raw")}
            onFollowUp={async (msg) => {
              await runAction(() => api.followUpTask(currentTask.id, msg));
            }}
          />
        )}

        {tab === "diff" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {diff && diff.changed_files.length > 0 && (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 8,
                  padding: "10px 12px",
                  background: "var(--bg-surface)",
                  borderRadius: 8,
                  border: "1px solid var(--border-subtle)",
                }}
              >
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {diff.changed_files.map((f) => (
                    <span
                      key={f}
                      className="mono"
                      style={{
                        background: "var(--bg-panel)",
                        border: "1px solid var(--border-default)",
                        borderRadius: 5,
                        padding: "2px 7px",
                        fontSize: 11,
                      }}
                    >
                      {f}
                    </span>
                  ))}
                </div>
                <button className="btn" onClick={handleCopyDiff}>
                  {copiedDiff ? <Check size={12} /> : <Copy size={12} />}
                  {copiedDiff ? "Copied" : "Copy Diff"}
                </button>
              </div>
            )}

            <div
              style={{
                background: "var(--bg-code)",
                border: "1px solid var(--border-subtle)",
                borderRadius: 8,
                padding: "10px 0",
                overflowX: "auto",
              }}
            >
              {renderDiffLines(diff?.full_diff ?? "")}
            </div>
          </div>
        )}

        {tab === "checkpoints" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {checkpoints.length === 0 ? (
              <div
                style={{
                  padding: 24,
                  textAlign: "center",
                  color: "var(--text-muted)",
                  border: "1px dashed var(--border-default)",
                  borderRadius: 8,
                }}
              >
                No handoff checkpoints recorded for this task.
              </div>
            ) : (
              checkpoints.map((cp) => (
                <div
                  key={cp.id}
                  style={{
                    background: "var(--bg-surface)",
                    border: "1px solid var(--border-subtle)",
                    borderRadius: 8,
                    padding: 14,
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      marginBottom: 8,
                    }}
                  >
                    <div style={{ fontWeight: 700, fontSize: 13 }}>
                      Attempt #{cp.attempt_number}{" "}
                      {cp.previous_provider && (
                        <span style={{ color: "var(--text-secondary)", fontWeight: 500 }}>
                          ({cp.previous_provider}
                          {cp.previous_model ? ` · ${cp.previous_model}` : ""})
                        </span>
                      )}
                    </div>
                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {relativeTime(cp.created_at)}
                    </span>
                  </div>

                  {cp.error_summary && (
                    <div
                      style={{
                        fontSize: 12,
                        color: "var(--amber)",
                        marginBottom: 6,
                      }}
                    >
                      {cp.failure_kind ? `[${cp.failure_kind}] ` : ""}
                      {cp.error_summary}
                    </div>
                  )}

                  <div style={{ fontSize: 12.5, marginBottom: 6 }}>
                    <strong>Completed:</strong> {cp.completed_summary}
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--text-secondary)" }}>
                    <strong>Remaining:</strong> {cp.remaining_work}
                  </div>

                  {cp.diff_stat && (
                    <pre
                      className="mono"
                      style={{
                        marginTop: 8,
                        marginBottom: 0,
                        padding: 8,
                        background: "var(--bg-code)",
                        borderRadius: 6,
                        fontSize: 11,
                        color: "#94a3b8",
                        overflowX: "auto",
                      }}
                    >
                      {cp.diff_stat}
                    </pre>
                  )}
                </div>
              ))
            )}
          </div>
        )}

        {tab === "prompt" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
            <div>
              <div
                style={{
                  fontSize: 11,
                  fontWeight: 700,
                  textTransform: "uppercase",
                  letterSpacing: "0.06em",
                  color: "var(--text-muted)",
                  marginBottom: 8,
                }}
              >
                Instructions
              </div>
              <div
                style={{
                  background: "var(--bg-surface)",
                  border: "1px solid var(--border-subtle)",
                  borderRadius: 8,
                  padding: 14,
                  whiteSpace: "pre-wrap",
                  fontSize: 13,
                  lineHeight: 1.6,
                }}
              >
                {currentTask.prompt}
              </div>
            </div>

            {currentTask.acceptance_criteria.length > 0 && (
              <div>
                <div
                  style={{
                    fontSize: 11,
                    fontWeight: 700,
                    textTransform: "uppercase",
                    letterSpacing: "0.06em",
                    color: "var(--text-muted)",
                    marginBottom: 8,
                  }}
                >
                  Acceptance Criteria
                </div>
                <ul style={{ margin: 0, paddingLeft: 20, lineHeight: 1.7 }}>
                  {currentTask.acceptance_criteria.map((c, idx) => (
                    <li key={idx}>{c}</li>
                  ))}
                </ul>
              </div>
            )}

            <div
              style={{
                display: "flex",
                gap: 16,
                flexWrap: "wrap",
                fontSize: 12,
                color: "var(--text-secondary)",
              }}
            >
              <span>
                Routing: <strong>{currentTask.routing_policy}</strong>
              </span>
              <span>
                Complexity: <strong>{currentTask.complexity}</strong>
              </span>
              {currentTask.base_branch && (
                <span>
                  Base branch: <strong className="mono">{currentTask.base_branch}</strong>
                </span>
              )}
            </div>
          </div>
        )}
      </div>
    </main>
  );
}
