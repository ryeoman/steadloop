import { useEffect, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  FileCode2,
  FileText,
  GitBranch,
  History,
  MessageSquarePlus,
  Play,
  Terminal,
  XCircle,
} from "lucide-react";
import { api } from "../api/client";
import type {
  AgentEvent,
  Checkpoint,
  ExecutionRecord,
  LiveSessionSnapshot,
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

interface TaskInspectorProps {
  task: TaskRecord | null;
  onTaskUpdated: () => void;
  onError: (msg: string) => void;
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
  onTaskUpdated,
  onError,
}: TaskInspectorProps) {
  const [tab, setTab] = useState<InspectorTab>("output");
  const [detail, setDetail] = useState<TaskDetailResponse | null>(null);
  const [checkpoints, setCheckpoints] = useState<Checkpoint[]>([]);
  const [diff, setDiff] = useState<WorktreeDiff | null>(null);
  const [logs, setLogs] = useState<string>("");
  const [logOffset, setLogOffset] = useState<number>(0);
  const [events, setEvents] = useState<AgentEvent[]>([]);
  const [liveSession, setLiveSession] = useState<LiveSessionSnapshot | null>(null);
  const [executions, setExecutions] = useState<ExecutionRecord[]>([]);
  const [copiedDiff, setCopiedDiff] = useState(false);

  const [requestingChanges, setRequestingChanges] = useState(false);
  const [feedbackText, setFeedbackText] = useState("");
  const [actionBusy, setActionBusy] = useState(false);

  const activeTaskId = task?.id ?? null;

  // Reset per-task state when switching tasks
  useEffect(() => {
    setLogs("");
    setLogOffset(0);
    setEvents([]);
    setLiveSession(null);
    setExecutions([]);
    setDiff(null);
    setCheckpoints([]);
    setDetail(null);
    setRequestingChanges(false);
    setFeedbackText("");
  }, [activeTaskId]);

  // Fetch detail, checkpoints, diff, executions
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

    load();
    const interval = setInterval(load, task && isTaskActive(task.state) ? 2000 : 6000);
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, [activeTaskId, task?.state, task?.updated_at]);

  // Incremental structured session event stream (long-poll while active)
  useEffect(() => {
    if (!activeTaskId) return;
    let cancelled = false;
    let cursor = 0;

    const pump = async () => {
      while (!cancelled) {
        try {
          const isActiveNow = Boolean(task && isTaskActive(task.state));
          const resp = await api.getTaskEvents(
            activeTaskId,
            cursor,
            200,
            isActiveNow ? 1500 : 0,
          );
          if (cancelled) return;
          if (resp.events.length > 0) {
            cursor = Math.max(cursor, resp.last_seq);
            setEvents((prev) => {
              const seen = new Set(prev.map((e) => e.seq));
              const fresh = resp.events.filter((e) => !seen.has(e.seq));
              return fresh.length > 0 ? [...prev, ...fresh] : prev;
            });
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

    pump();
    return () => {
      cancelled = true;
    };
  }, [activeTaskId, task?.state]);

  // Incremental raw log polling
  useEffect(() => {
    if (!activeTaskId) return;
    let cancelled = false;
    let currentOffset = logOffset;

    const pollLogs = async () => {
      try {
        const res = await api.getTaskLogs(activeTaskId, currentOffset);
        if (cancelled) return;
        if (res.content) {
          setLogs((prev) => prev + res.content);
        }
        if (res.offset !== currentOffset) {
          currentOffset = res.offset;
          setLogOffset(res.offset);
        }
      } catch {
        // Ignore transient log polling errors
      }
    };

    pollLogs();
    const interval = setInterval(
      pollLogs,
      task && isTaskActive(task.state) ? 1000 : 4000,
    );
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, [activeTaskId, task?.state]);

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
          <div style={{ display: "flex", gap: 8, flexShrink: 0 }}>
            {active && (
              <button
                className="btn btn-danger"
                disabled={actionBusy}
                onClick={() => runAction(() => api.cancelTask(currentTask.id))}
              >
                <XCircle size={13} />
                Cancel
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
                  Cancel
                </button>
              </>
            )}

            {currentTask.state === "REVIEW_REQUIRED" && (
              <>
                <button
                  className="btn"
                  disabled={actionBusy}
                  onClick={() => setRequestingChanges((v) => !v)}
                >
                  <MessageSquarePlus size={13} />
                  Request Changes
                </button>
                <button
                  className="btn btn-success"
                  disabled={actionBusy}
                  onClick={() => runAction(() => api.approveTask(currentTask.id))}
                >
                  <CheckCircle2 size={13} />
                  Approve & Complete
                </button>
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

        {/* Inline Request Changes Feedback Box */}
        {requestingChanges && currentTask.state === "REVIEW_REQUIRED" && (
          <div
            style={{
              marginTop: 12,
              padding: 12,
              borderRadius: 8,
              background: "var(--bg-surface)",
              border: "1px solid var(--border-default)",
            }}
          >
            <div style={{ fontSize: 12, fontWeight: 600, marginBottom: 6 }}>
              What should the agent fix or change?
            </div>
            <textarea
              value={feedbackText}
              onChange={(e) => setFeedbackText(e.target.value)}
              rows={3}
              placeholder="Describe the changes needed..."
              style={{
                width: "100%",
                background: "var(--bg-input)",
                border: "1px solid var(--border-default)",
                borderRadius: 6,
                padding: "8px 10px",
                fontSize: 12.5,
                resize: "vertical",
                outline: "none",
              }}
            />
            <div
              style={{
                display: "flex",
                justifyContent: "flex-end",
                gap: 8,
                marginTop: 8,
              }}
            >
              <button className="btn" onClick={() => setRequestingChanges(false)}>
                Dismiss
              </button>
              <button
                className="btn btn-primary"
                disabled={actionBusy || !feedbackText.trim()}
                onClick={() =>
                  runAction(async () => {
                    await api.requestChanges(currentTask.id, feedbackText.trim());
                    setRequestingChanges(false);
                    setFeedbackText("");
                  })
                }
              >
                Send Feedback & Re-run
              </button>
            </div>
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
            events={events}
            liveSession={liveSession ?? detail?.live_session ?? null}
            executions={executions}
            rawLogs={logs}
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
