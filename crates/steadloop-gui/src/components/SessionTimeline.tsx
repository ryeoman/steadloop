import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import {
  AlertTriangle,
  ArrowDown,
  Brain,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Copy,
  FileCode2,
  FileText,
  GitCompare,
  Send,
  Terminal,
  User,
  Wrench,
  XCircle,
} from "lucide-react";
import type {
  AgentEvent,
  ExecutionRecord,
  LiveSessionSnapshot,
  TaskState,
} from "../types/steadloop";
import { MarkdownContent } from "./MarkdownContent";

export type SessionViewMode = "timeline" | "raw";

interface SessionTimelineProps {
  active: boolean;
  taskState: TaskState;
  events: AgentEvent[];
  liveSession: LiveSessionSnapshot | null;
  executions: ExecutionRecord[];
  rawLogs: string;
  followUpBusy: boolean;
  onFollowUp: (message: string) => Promise<void>;
  viewMode?: SessionViewMode;
  onViewModeChange?: (mode: SessionViewMode) => void;
}

type TimelineItem =
  | {
      key: string;
      kind: "attempt_header";
      attempt: number;
      provider: string;
      model?: string;
      timestamp: string;
    }
  | {
      key: string;
      kind: "user";
      text: string;
      timestamp: string;
    }
  | {
      key: string;
      kind: "thinking";
      text: string;
      timestamp: string;
    }
  | {
      key: string;
      kind: "assistant";
      text: string;
      timestamp: string;
    }
  | {
      key: string;
      kind: "tool";
      toolName: string;
      inputSummary: string;
      command?: string | null;
      filePath?: string | null;
      oldText?: string | null;
      newText?: string | null;
      inputJson?: string | null;
      ok?: boolean;
      outputSummary?: string;
      durationMs?: number | null;
      timestamp: string;
    }
  | {
      key: string;
      kind: "handoff";
      fromProvider: string;
      reason: string;
      failureKind: string | null;
      timestamp: string;
    }
  | {
      key: string;
      kind: "status";
      label: string;
      isError?: boolean;
      timestamp: string;
    };

function buildResumeCommand(provider: string, sessionId: string): string | null {
  switch (provider) {
    case "claude_code":
      return `claude --resume ${sessionId}`;
    case "antigravity":
      return `agy --resume ${sessionId}`;
    case "codex":
      return `codex exec resume ${sessionId}`;
    default:
      return null;
  }
}

function formatDurationMs(ms: number): string {
  const sec = Math.max(0, Math.floor(ms / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  const rem = sec % 60;
  return `${min}m ${rem}s`;
}

function buildTimelineItems(events: AgentEvent[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  let lastAttempt: number | null = null;
  const openTools = new Map<string, number>();
  let openCheck: Extract<TimelineItem, { kind: "tool" }> | null = null;

  for (const ev of events) {
    if (
      ev.kind.type !== "user_message" &&
      ev.attempt_number !== lastAttempt
    ) {
      lastAttempt = ev.attempt_number;
      const model =
        ev.kind.type === "session_started" ? ev.kind.model : undefined;
      items.push({
        key: `attempt-${ev.attempt_number}-${ev.seq}`,
        kind: "attempt_header",
        attempt: ev.attempt_number,
        provider: ev.provider,
        model,
        timestamp: ev.timestamp,
      });
    }

    const k = ev.kind;
    switch (k.type) {
      case "session_started":
      case "phase_changed":
        break;
      case "user_message": {
        items.push({
          key: `user-${ev.seq}`,
          kind: "user",
          text: k.text,
          timestamp: ev.timestamp,
        });
        break;
      }
      case "assistant_delta": {
        const targetKind = k.is_thinking ? "thinking" : "assistant";
        const last = items[items.length - 1];
        if (last && last.kind === targetKind) {
          last.text += k.text;
          last.timestamp = ev.timestamp;
        } else {
          items.push({
            key: `delta-${ev.seq}`,
            kind: targetKind,
            text: k.text,
            timestamp: ev.timestamp,
          });
        }
        break;
      }
      case "assistant_message": {
        const last = items[items.length - 1];
        if (last && last.kind === "assistant") {
          last.text += (last.text ? "\n" : "") + k.text;
          last.timestamp = ev.timestamp;
        } else {
          items.push({
            key: `msg-${ev.seq}`,
            kind: "assistant",
            text: k.text,
            timestamp: ev.timestamp,
          });
        }
        break;
      }
      case "tool_call_started": {
        const idx = items.length;
        items.push({
          key: `tool-${ev.seq}`,
          kind: "tool",
          toolName: k.tool_name,
          inputSummary: k.input_summary,
          command: k.command,
          filePath: k.file_path,
          oldText: k.old_text,
          newText: k.new_text,
          inputJson: k.input_json,
          timestamp: ev.timestamp,
        });
        if (k.call_id) {
          openTools.set(k.call_id, idx);
        }
        break;
      }
      case "tool_call_finished": {
        const existingIdx = k.call_id ? openTools.get(k.call_id) : undefined;
        if (existingIdx !== undefined && items[existingIdx]?.kind === "tool") {
          const item = items[existingIdx] as Extract<
            TimelineItem,
            { kind: "tool" }
          >;
          item.ok = k.ok;
          item.outputSummary = k.output_summary;
          item.durationMs = k.duration_ms;
          openTools.delete(k.call_id!);
        } else {
          items.push({
            key: `tool-fin-${ev.seq}`,
            kind: "tool",
            toolName: k.tool_name,
            inputSummary: "",
            ok: k.ok,
            outputSummary: k.output_summary,
            durationMs: k.duration_ms,
            timestamp: ev.timestamp,
          });
        }
        break;
      }
      case "handoff_triggered": {
        items.push({
          key: `handoff-${ev.seq}`,
          kind: "handoff",
          fromProvider: k.from_provider,
          reason: k.reason,
          failureKind: k.failure_kind,
          timestamp: ev.timestamp,
        });
        break;
      }
      case "check_started": {
        openCheck = {
          key: `check-${ev.seq}`,
          kind: "tool",
          toolName: k.check === "setup" ? "Steadloop setup" : "Steadloop check",
          inputSummary: k.command,
          command: k.command,
          timestamp: ev.timestamp,
        };
        items.push(openCheck);
        break;
      }
      case "check_finished": {
        if (openCheck) {
          openCheck.ok = k.run.outcome === "passed";
          openCheck.outputSummary = `${k.run.output}\n[${k.run.summary}]`.trim();
          openCheck.durationMs = k.run.duration_ms;
          openCheck = null;
        }
        break;
      }
      case "session_finished": {
        if (openCheck) {
          openCheck.ok = false;
          openCheck.outputSummary = "Stopped before it finished.";
          openCheck = null;
        }
        items.push({
          key: `fin-${ev.seq}`,
          kind: "status",
          label: k.error
            ? `Session ${k.status} (${formatDurationMs(k.duration_ms)}): ${k.error}`
            : `Session ${k.status} (${formatDurationMs(k.duration_ms)})`,
          isError: k.status !== "SUCCEEDED",
          timestamp: ev.timestamp,
        });
        break;
      }
      case "usage_updated":
      case "raw_line":
        break;
    }
  }

  return items;
}

function renderInlineEditDiff(oldText?: string | null, newText?: string | null) {
  if (!oldText && !newText) return null;
  return (
    <div
      className="mono"
      style={{
        marginTop: 8,
        borderRadius: 6,
        border: "1px solid rgba(148, 163, 184, 0.18)",
        overflow: "hidden",
        fontSize: 11.5,
        lineHeight: 1.5,
      }}
    >
      {oldText &&
        oldText.split("\n").map((line, idx) => (
          <div
            key={`old-${idx}`}
            style={{
              background: "var(--diff-del-bg)",
              color: "var(--diff-del-text)",
              padding: "0 10px",
              whiteSpace: "pre-wrap",
              wordBreak: "break-word",
            }}
          >
            - {line}
          </div>
        ))}
      {newText &&
        newText.split("\n").map((line, idx) => (
          <div
            key={`new-${idx}`}
            style={{
              background: "var(--diff-add-bg)",
              color: "var(--diff-add-text)",
              padding: "0 10px",
              whiteSpace: "pre-wrap",
              wordBreak: "break-word",
            }}
          >
            + {line}
          </div>
        ))}
    </div>
  );
}

function ToolCard({
  item,
  open,
  onToggle,
}: {
  item: Extract<TimelineItem, { kind: "tool" }>;
  open: boolean;
  onToggle: () => void;
}) {
  const lower = item.toolName.toLowerCase();
  const isBash =
    Boolean(item.command) ||
    lower === "bash" ||
    lower === "command_execution" ||
    lower === "run_command";
  const isEdit =
    Boolean(item.filePath && (item.oldText || item.newText)) ||
    lower === "edit" ||
    lower === "multiedit" ||
    lower === "write" ||
    lower === "write_file";
  const isRead =
    lower === "read" ||
    lower === "read_file" ||
    lower === "grep" ||
    lower === "glob";

  const Icon = isBash ? Terminal : isEdit ? FileCode2 : isRead ? FileText : Wrench;
  const headerPreview = isBash
    ? `$ ${item.command ?? item.inputSummary}`
    : isEdit && item.filePath
      ? item.filePath
      : item.inputSummary || item.filePath || "";

  const addedLines = item.newText ? item.newText.split("\n").length : 0;
  const removedLines = item.oldText ? item.oldText.split("\n").length : 0;

  return (
    <div
      style={{
        border: "1px solid rgba(148, 163, 184, 0.22)",
        borderRadius: 7,
        padding: "7px 10px",
        background: "rgba(15, 23, 42, 0.55)",
        fontSize: 12,
      }}
    >
      <button
        onClick={onToggle}
        style={{
          width: "100%",
          background: "transparent",
          border: "none",
          color: "#e2e8f0",
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          padding: 0,
          textAlign: "left",
        }}
      >
        <span
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            minWidth: 0,
            flex: 1,
          }}
        >
          {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          <Icon size={12} style={{ color: "var(--accent-text)", flexShrink: 0 }} />
          <strong className="mono" style={{ fontSize: 11.5, flexShrink: 0 }}>
            {item.toolName}
          </strong>
          {headerPreview && (
            <span
              className="mono"
              style={{
                fontSize: 11,
                color: isBash ? "#93c5fd" : "var(--text-muted)",
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
              title={headerPreview}
            >
              {headerPreview}
            </span>
          )}
          {isEdit && (addedLines > 0 || removedLines > 0) && (
            <span className="mono" style={{ fontSize: 10.5, flexShrink: 0 }}>
              {addedLines > 0 && (
                <span style={{ color: "var(--green)", marginRight: 4 }}>
                  +{addedLines}
                </span>
              )}
              {removedLines > 0 && (
                <span style={{ color: "var(--red)" }}>-{removedLines}</span>
              )}
            </span>
          )}
        </span>
        <span style={{ flexShrink: 0 }}>
          {item.ok === undefined ? (
            <span style={{ fontSize: 11, color: "var(--amber)" }}>running</span>
          ) : item.ok ? (
            <CheckCircle2 size={13} style={{ color: "var(--green)" }} />
          ) : (
            <XCircle size={13} style={{ color: "var(--red)" }} />
          )}
        </span>
      </button>

      {open && (
        <div style={{ marginTop: 8 }}>
          {isBash && (item.command || item.inputSummary) && (
            <pre
              className="mono"
              style={{
                margin: "0 0 6px",
                padding: "6px 8px",
                borderRadius: 5,
                background: "#020617",
                fontSize: 11.5,
                color: "#93c5fd",
                whiteSpace: "pre-wrap",
                wordBreak: "break-word",
              }}
            >
              $ {item.command ?? item.inputSummary}
            </pre>
          )}
          {isEdit && renderInlineEditDiff(item.oldText, item.newText)}
          {!isBash && !isEdit && item.inputJson && (
            <pre
              className="mono"
              style={{
                margin: "0 0 6px",
                padding: "6px 8px",
                borderRadius: 5,
                background: "#020617",
                fontSize: 11,
                color: "#94a3b8",
                whiteSpace: "pre-wrap",
                wordBreak: "break-word",
              }}
            >
              {item.inputJson}
            </pre>
          )}
          {item.outputSummary && (
            <pre
              className="mono"
              style={{
                margin: "6px 0 0",
                padding: "6px 8px",
                borderRadius: 5,
                background: "#020617",
                fontSize: 11.5,
                lineHeight: 1.5,
                whiteSpace: "pre-wrap",
                wordBreak: "break-word",
                color: "#cbd5e1",
              }}
            >
              {item.outputSummary}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}

export function SessionTimeline({
  active,
  taskState,
  events,
  liveSession,
  executions,
  rawLogs,
  followUpBusy,
  onFollowUp,
  viewMode: controlledViewMode,
  onViewModeChange,
}: SessionTimelineProps) {
  const [internalViewMode, setInternalViewMode] = useState<SessionViewMode>("timeline");
  const viewMode = controlledViewMode ?? internalViewMode;
  const setViewMode = (mode: SessionViewMode) => {
    setInternalViewMode(mode);
    onViewModeChange?.(mode);
  };
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [copiedResume, setCopiedResume] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [pinnedBottom, setPinnedBottom] = useState(true);
  const [followUpText, setFollowUpText] = useState("");

  const scrollRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(t);
  }, [active]);

  const items = useMemo(() => buildTimelineItems(events), [events]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el || !pinnedBottom) return;
    el.scrollTop = el.scrollHeight;
  }, [items.length, rawLogs, viewMode, pinnedBottom]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    setPinnedBottom(distanceFromBottom < 48);
  };

  const jumpToLive = () => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    setPinnedBottom(true);
  };

  const lastExec = executions.length > 0 ? executions[executions.length - 1] : null;
  const sessionProvider = liveSession?.provider ?? lastExec?.provider ?? null;
  const sessionId =
    liveSession?.provider_session_id ?? lastExec?.provider_session_id ?? null;
  const builtInResumeCmd =
    sessionProvider && sessionId
      ? buildResumeCommand(sessionProvider, sessionId)
      : null;
  const [addedAgentResumeCmd, setAddedAgentResumeCmd] = useState<string | null>(
    null,
  );
  useEffect(() => {
    let current = true;
    setAddedAgentResumeCmd(null);
    if (sessionProvider && sessionId && !builtInResumeCmd) {
      api
        .getAddedAgentResumeCommand(sessionProvider, sessionId)
        .then((cmd) => current && setAddedAgentResumeCmd(cmd))
        .catch(() => {});
    }
    return () => {
      current = false;
    };
  }, [sessionProvider, sessionId, builtInResumeCmd]);
  const resumeCmd = builtInResumeCmd ?? addedAgentResumeCmd;

  const lastHeartbeatAgeMs = liveSession
    ? Math.max(0, nowMs - Date.parse(liveSession.last_event_at))
    : 0;
  const isStalled = Boolean(active && liveSession && lastHeartbeatAgeMs > 60_000);

  const handleCopyResume = async () => {
    if (!resumeCmd) return;
    await navigator.clipboard.writeText(resumeCmd);
    setCopiedResume(true);
    setTimeout(() => setCopiedResume(false), 1500);
  };

  const canFollowUp = !active && !followUpBusy;

  const submitFollowUp = async () => {
    const trimmed = followUpText.trim();
    if (!trimmed || !canFollowUp) return;
    await onFollowUp(trimmed);
    setFollowUpText("");
    setPinnedBottom(true);
  };

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        height: "100%",
        gap: 10,
        position: "relative",
      }}
    >
      {/* Live Activity & Provider Session Header */}
      {(liveSession || resumeCmd) && (
        <div
          style={{
            background: "var(--bg-surface)",
            border: isStalled
              ? "1px solid var(--amber)"
              : "1px solid var(--border-subtle)",
            borderRadius: 8,
            padding: "10px 12px",
            display: "flex",
            flexDirection: "column",
            gap: 8,
          }}
        >
          {liveSession && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 12,
                flexWrap: "wrap",
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                <span className="badge badge-running">
                  <span
                    className="pulse-dot"
                    style={{
                      width: 6,
                      height: 6,
                      borderRadius: "50%",
                      background: "currentColor",
                    }}
                  />
                  {liveSession.phase}
                </span>
                <span style={{ fontSize: 12, fontWeight: 600 }}>
                  {liveSession.provider} · {liveSession.model}
                </span>
                <span
                  className="mono"
                  style={{
                    fontSize: 11.5,
                    color: "var(--text-secondary)",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                    maxWidth: 360,
                  }}
                  title={liveSession.current_activity}
                >
                  {liveSession.current_activity}
                </span>
              </div>

              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 10,
                  fontSize: 11,
                  color: "var(--text-muted)",
                }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  <Clock size={11} />
                  {formatDurationMs(nowMs - Date.parse(liveSession.started_at))}
                </span>
                <span>Tools: {liveSession.tool_calls_count}</span>
                {liveSession.usage && (
                  <span>
                    Tokens: {liveSession.usage.input_tokens ?? 0} in /{" "}
                    {liveSession.usage.output_tokens ?? 0} out
                  </span>
                )}
                {isStalled && (
                  <span
                    style={{
                      color: "var(--amber)",
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 4,
                      fontWeight: 600,
                    }}
                  >
                    <AlertTriangle size={12} />
                    Stalled ({formatDurationMs(lastHeartbeatAgeMs)} since last event)
                  </span>
                )}
              </div>
            </div>
          )}

          {resumeCmd && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                flexWrap: "wrap",
                fontSize: 11,
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span style={{ color: "var(--text-muted)" }}>Provider Session:</span>
                <code
                  className="mono"
                  style={{
                    background: "var(--bg-panel)",
                    padding: "2px 6px",
                    borderRadius: 4,
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  {resumeCmd}
                </code>
                {active && (
                  <span style={{ color: "var(--amber)" }}>
                    Active lease — stop before resuming manually
                  </span>
                )}
              </div>
              <button
                className="btn"
                style={{ padding: "3px 8px", fontSize: 11 }}
                onClick={handleCopyResume}
              >
                {copiedResume ? <Check size={11} /> : <Copy size={11} />}
                {copiedResume ? "Copied" : "Copy Resume Cmd"}
              </button>
            </div>
          )}
        </div>
      )}

      {/* Timeline / Raw Toggle */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
        }}
      >
        <div style={{ display: "flex", gap: 4 }}>
          {(["timeline", "raw"] as SessionViewMode[]).map((mode) => (
            <button
              key={mode}
              onClick={() => setViewMode(mode)}
              className="btn"
              style={{
                padding: "4px 10px",
                fontSize: 11.5,
                background:
                  viewMode === mode ? "var(--bg-surface-active)" : "transparent",
                color:
                  viewMode === mode ? "var(--accent-text)" : "var(--text-secondary)",
              }}
            >
              {mode === "timeline" ? "Timeline" : "Raw"}
            </button>
          ))}
        </div>
        <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
          {events.length} events
        </span>
      </div>

      {/* Scrollable Session Body */}
      <div
        ref={scrollRef}
        onScroll={handleScroll}
        style={{
          flex: 1,
          overflowY: "auto",
          background: "var(--bg-code)",
          border: "1px solid var(--border-subtle)",
          borderRadius: 8,
          padding: 14,
          color: "#cbd5e1",
          position: "relative",
        }}
      >
        {viewMode === "raw" ? (
          <pre
            className="mono"
            style={{
              margin: 0,
              fontSize: 12,
              lineHeight: 1.6,
              whiteSpace: "pre-wrap",
              wordBreak: "break-word",
            }}
          >
            {rawLogs ||
              (active
                ? "Waiting for agent output..."
                : "No raw output recorded for this task.")}
          </pre>
        ) : items.length === 0 ? (
          <div style={{ color: "var(--text-muted)", fontSize: 12.5 }}>
            {active
              ? "Waiting for agent session events..."
              : "No structured session events recorded for this task."}
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {items.map((item) => {
              if (item.kind === "attempt_header") {
                return (
                  <div
                    key={item.key}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "6px 10px",
                      borderRadius: 6,
                      background: "rgba(148, 163, 184, 0.1)",
                      fontSize: 11.5,
                      fontWeight: 600,
                      color: "#e2e8f0",
                    }}
                  >
                    <span>
                      Attempt #{item.attempt} · {item.provider}
                      {item.model ? ` (${item.model})` : ""}
                    </span>
                    <span style={{ color: "var(--text-muted)", fontWeight: 400 }}>
                      {new Date(item.timestamp).toLocaleTimeString()}
                    </span>
                  </div>
                );
              }

              if (item.kind === "user") {
                return (
                  <div
                    key={item.key}
                    style={{
                      border: "1px solid rgba(56, 189, 248, 0.3)",
                      background: "rgba(56, 189, 248, 0.08)",
                      borderRadius: 8,
                      padding: "10px 12px",
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: 6,
                        fontSize: 11,
                        fontWeight: 700,
                        color: "var(--accent-text)",
                        marginBottom: 4,
                      }}
                    >
                      <User size={12} />
                      <span>You</span>
                    </div>
                    <div
                      style={{
                        fontSize: 13,
                        lineHeight: 1.55,
                        whiteSpace: "pre-wrap",
                        wordBreak: "break-word",
                        color: "#f8fafc",
                      }}
                    >
                      {item.text}
                    </div>
                  </div>
                );
              }

              if (item.kind === "thinking") {
                const open = Boolean(expandedThinking[item.key]);
                return (
                  <div
                    key={item.key}
                    style={{
                      border: "1px solid rgba(148, 163, 184, 0.2)",
                      borderRadius: 6,
                      padding: "6px 10px",
                      fontSize: 12,
                    }}
                  >
                    <button
                      onClick={() =>
                        setExpandedThinking((p) => ({
                          ...p,
                          [item.key]: !p[item.key],
                        }))
                      }
                      style={{
                        background: "transparent",
                        border: "none",
                        color: "var(--text-muted)",
                        display: "flex",
                        alignItems: "center",
                        gap: 6,
                        padding: 0,
                        fontSize: 11.5,
                      }}
                    >
                      {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                      <Brain size={12} />
                      <span>Thinking</span>
                    </button>
                    {open && (
                      <pre
                        className="mono"
                        style={{
                          margin: "8px 0 0",
                          fontSize: 11.5,
                          lineHeight: 1.5,
                          whiteSpace: "pre-wrap",
                          color: "#94a3b8",
                        }}
                      >
                        {item.text}
                      </pre>
                    )}
                  </div>
                );
              }

              if (item.kind === "tool") {
                return (
                  <ToolCard
                    key={item.key}
                    item={item}
                    open={Boolean(expandedTools[item.key])}
                    onToggle={() =>
                      setExpandedTools((p) => ({
                        ...p,
                        [item.key]: !p[item.key],
                      }))
                    }
                  />
                );
              }

              if (item.kind === "handoff") {
                return (
                  <div
                    key={item.key}
                    style={{
                      border: "1px solid var(--amber)",
                      background: "rgba(245, 158, 11, 0.1)",
                      borderRadius: 6,
                      padding: "8px 10px",
                      fontSize: 12,
                      color: "#fde68a",
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                    }}
                  >
                    <GitCompare size={14} />
                    <span>
                      Handoff from <strong>{item.fromProvider}</strong>
                      {item.failureKind ? ` (${item.failureKind})` : ""}: {item.reason}
                    </span>
                  </div>
                );
              }

              if (item.kind === "status") {
                return (
                  <div
                    key={item.key}
                    className="mono"
                    style={{
                      fontSize: 11.5,
                      color: item.isError ? "var(--red)" : "var(--green)",
                      padding: "4px 2px",
                    }}
                  >
                    {item.label}
                  </div>
                );
              }

              return <MarkdownContent key={item.key} text={item.text} />;
            })}
          </div>
        )}
      </div>

      {!pinnedBottom && (
        <button
          className="btn btn-primary"
          onClick={jumpToLive}
          style={{
            position: "absolute",
            right: 16,
            bottom: 84,
            boxShadow: "var(--shadow-modal)",
          }}
        >
          <ArrowDown size={12} />
          Jump to live
        </button>
      )}

      {/* Docked Bottom Follow-Up Composer */}
      <div
        style={{
          background: "var(--bg-surface)",
          border: "1px solid var(--border-default)",
          borderRadius: 8,
          padding: "8px 10px",
          display: "flex",
          alignItems: "flex-end",
          gap: 8,
        }}
      >
        <textarea
          value={followUpText}
          onChange={(e) => setFollowUpText(e.target.value)}
          disabled={!canFollowUp}
          rows={2}
          placeholder={
            active
              ? "Agent is running — stop to send a follow-up…"
              : taskState === "COMPLETED"
                ? "Send follow-up instructions to continue in this worktree… (⌘Enter)"
                : "Send follow-up instructions or feedback… (⌘Enter)"
          }
          onKeyDown={(e) => {
            if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
              e.preventDefault();
              submitFollowUp();
            }
          }}
          style={{
            flex: 1,
            background: "transparent",
            border: "none",
            outline: "none",
            resize: "none",
            fontSize: 12.5,
            lineHeight: 1.45,
            color: "var(--text-primary)",
          }}
        />
        <button
          className="btn btn-primary"
          disabled={!canFollowUp || !followUpText.trim()}
          onClick={submitFollowUp}
          style={{ flexShrink: 0 }}
        >
          <Send size={12} />
          {followUpBusy ? "Sending…" : "Follow Up"}
        </button>
      </div>
    </div>
  );
}
