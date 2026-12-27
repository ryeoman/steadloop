import { memo, useState } from "react";
import { Handle, Position, type NodeProps } from "@xyflow/react";
import {
  AlertTriangle,
  Archive,
  ArchiveRestore,
  ArrowRightLeft,
  Bug,
  CheckCircle2,
  Code2,
  Copy,
  Eye,
  FileSearch,
  FlaskConical,
  FolderOpen,
  GitMerge,
  History,
  Layers,
  Link2,
  Pause,
  Play,
  Terminal,
} from "lucide-react";
import { api } from "../../api/client";
import type { AgentRole, BlockedReason, TaskState } from "../../types/steadloop";
import { formatStateLabel, relativeTime } from "../TaskList";
import type { TaskNodeData } from "./layout";

function roleIcon(role: AgentRole) {
  switch (role) {
    case "coder":
      return <Code2 size={13} />;
    case "planner":
    case "architect":
      return <Layers size={13} />;
    case "reviewer":
      return <Eye size={13} />;
    case "tester":
      return <FlaskConical size={13} />;
    case "debugger":
      return <Bug size={13} />;
    case "researcher":
      return <FileSearch size={13} />;
    case "integrator":
      return <GitMerge size={13} />;
  }
}

function accentClass(state: TaskState): string {
  switch (state) {
    case "REVIEW_REQUIRED":
      return "accent-review";
    case "BLOCKED":
      return "accent-blocked";
    case "RUNNING":
    case "ASSIGNED":
    case "PLANNING":
      return "accent-running";
    case "CHECKPOINTING":
    case "HANDOFF":
      return "accent-handoff";
    case "COMPLETED":
      return "accent-completed";
    case "FAILED":
      return "accent-failed";
    default:
      return "accent-muted";
  }
}

function stateDotColor(state: TaskState): string {
  switch (state) {
    case "REVIEW_REQUIRED":
    case "BLOCKED":
      return "var(--amber)";
    case "RUNNING":
    case "ASSIGNED":
    case "PLANNING":
      return "var(--accent-text)";
    case "CHECKPOINTING":
    case "HANDOFF":
      return "var(--purple)";
    case "COMPLETED":
      return "var(--green)";
    case "FAILED":
      return "var(--red)";
    default:
      return "var(--text-muted)";
  }
}

function isTerminal(state: TaskState): boolean {
  return state === "COMPLETED" || state === "FAILED" || state === "CANCELLED";
}

function formatElapsed(iso: string): string {
  const ms = Math.max(0, Date.now() - new Date(iso).getTime());
  const secs = Math.floor(ms / 1000);
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ${secs % 60}s`;
  return `${Math.floor(mins / 60)}h ${mins % 60}m`;
}

function blockedReasonLabel(reason: BlockedReason): string {
  switch (reason) {
    case "cooldown_waiting":
      return "Cooldown waiting";
    case "no_available_provider":
      return "No provider";
    case "auth_required":
      return "Auth required";
    case "no_installed_provider":
      return "No installed CLI";
    case "dependency_failed":
      return "Dep failed";
    case "max_handoffs_reached":
      return "Max handoffs";
    case "missing_worktree":
      return "Missing worktree";
    case "no_changes":
      return "No changes";
    case "setup_failed":
      return "Setup failed";
    case "dependency_conflict":
      return "Deps conflict";
    case "manual_pause":
      return "Paused";
  }
}

export const TaskNode = memo(function TaskNode({ data }: NodeProps) {
  const d = data as TaskNodeData;
  const { task, liveSession, conflict, waitingDepCount, density, selected, dimmed } = d;
  const [quickBusy, setQuickBusy] = useState(false);

  const isRunning = task.state === "RUNNING";
  const isStalled =
    isRunning &&
    liveSession != null &&
    Date.now() - new Date(liveSession.last_event_at).getTime() > 60_000;

  const lineage =
    task.provider_lineage && task.provider_lineage.length > 0
      ? task.provider_lineage
      : task.assigned_provider
        ? [task.assigned_provider]
        : [];

  const lineageText =
    lineage.length > 0
      ? task.handoff_count > 0 && lineage.length > 1
        ? `${lineage.join(" ➔ ")} · ${task.handoff_count} handoff`
        : `${lineage[lineage.length - 1]}${task.assigned_model ? ` · ${task.assigned_model}` : ""}`
      : `${task.routing_policy} · ${task.role}`;

  return (
    <div
      className={`task-node ${accentClass(task.state)} ${selected ? "is-selected" : ""} ${dimmed ? "is-dimmed" : ""}`}
      onClick={() =>
        d.onSelectTask(
          task.id,
          task.state === "REVIEW_REQUIRED" ? "diff" : "output",
        )
      }
    >
      <Handle
        type="target"
        position={Position.Left}
        style={{
          width: 8,
          height: 8,
          background: stateDotColor(task.state),
          border: "2px solid var(--bg-panel)",
        }}
      />
      <Handle
        type="source"
        position={Position.Right}
        style={{
          width: 8,
          height: 8,
          background: "var(--border-strong)",
          border: "2px solid var(--bg-panel)",
        }}
      />

      {/* Header */}
      <div
        style={{
          display: "flex",
          alignItems: "flex-start",
          justifyContent: "space-between",
          gap: 8,
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            minWidth: 0,
            flex: 1,
          }}
        >
          <span
            style={{
              width: 22,
              height: 22,
              borderRadius: 6,
              background: "var(--bg-surface)",
              border: "1px solid var(--border-subtle)",
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              color: "var(--text-secondary)",
              flexShrink: 0,
            }}
            title={`Role: ${task.role}`}
          >
            {roleIcon(task.role)}
          </span>
          <span
            style={{
              fontWeight: 600,
              fontSize: 13,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
            title={task.title}
          >
            {task.title}
          </span>
        </div>

        <span
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 5,
            fontSize: 11,
            color: "var(--text-secondary)",
            flexShrink: 0,
          }}
        >
          <span
            className={isRunning ? "pulse-dot" : ""}
            style={{
              width: 7,
              height: 7,
              borderRadius: "50%",
              background: stateDotColor(task.state),
            }}
          />
          {formatStateLabel(task.state)}
        </span>
      </div>

      {/* Body (Default density) */}
      {density === "default" && (
        <div
          style={{
            fontSize: 12,
            color: isRunning ? "var(--text-primary)" : "var(--text-secondary)",
            lineHeight: 1.45,
            display: "-webkit-box",
            WebkitLineClamp: 2,
            WebkitBoxOrient: "vertical",
            overflow: "hidden",
          }}
        >
          {isRunning && liveSession ? (
            <span className="mono" style={{ fontSize: 11.5 }}>
              {liveSession.phase} · {liveSession.current_activity}
            </span>
          ) : (
            task.prompt
          )}
        </div>
      )}

      {/* Continuity Lineage & Timing */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
        }}
      >
        <span className="lineage-pill" title={lineageText}>
          {lineageText}
        </span>
        <div
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 5,
            flexShrink: 0,
          }}
        >
          {task.state === "BLOCKED" && task.blocked_reason && (
            <span
              className="badge"
              style={{
                background:
                  task.blocked_reason === "manual_pause"
                    ? "var(--bg-surface)"
                    : "var(--amber-soft)",
                border:
                  task.blocked_reason === "manual_pause"
                    ? "1px solid var(--border-default)"
                    : undefined,
                color:
                  task.blocked_reason === "manual_pause"
                    ? "var(--text-secondary)"
                    : "var(--amber)",
                fontSize: 10,
                padding: "1px 5px",
              }}
              title={`Blocked reason: ${task.blocked_reason}`}
            >
              {blockedReasonLabel(task.blocked_reason)}
            </span>
          )}
          {waitingDepCount > 0 && task.state === "PENDING" && (
            <span
              className="badge"
              style={{
                background: "var(--bg-surface)",
                border: "1px solid var(--border-default)",
                color: "var(--text-secondary)",
                fontSize: 10,
                padding: "1px 5px",
              }}
              title={`Waiting on ${waitingDepCount} upstream task(s)`}
            >
              Wait {waitingDepCount}
            </span>
          )}
          {conflict && (
            <span
              className="badge"
              style={{
                background: "var(--amber-soft)",
                color: "var(--amber)",
                fontSize: 10,
                padding: "1px 5px",
              }}
              title={`Worktree file overlap with ${conflict.conflicting_task_ids.map((id) => id.slice(0, 6)).join(", ")}: ${conflict.overlapping_files.join(", ")}`}
            >
              <AlertTriangle size={10} />
              Overlap {conflict.overlapping_files.length}
            </span>
          )}
          {isStalled && (
            <span
              className="badge"
              style={{
                background: "var(--amber-soft)",
                color: "var(--amber)",
                fontSize: 10,
                padding: "1px 5px",
              }}
            >
              <AlertTriangle size={10} />
              Stalled
            </span>
          )}
          <span
            className="mono"
            style={{ fontSize: 11, color: "var(--text-muted)" }}
          >
            {isRunning && liveSession
              ? formatElapsed(liveSession.started_at)
              : relativeTime(task.updated_at)}
          </span>
        </div>
      </div>

      {/* Footer & Contextual CTA */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          paddingTop: 7,
          borderTop: "1px solid var(--border-subtle)",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
          <span
            className="mono"
            style={{ fontSize: 10.5, color: "var(--text-muted)", marginRight: 2 }}
          >
            {task.id.slice(0, 6)}
          </span>
          <button
            className="node-icon-btn nodrag"
            title="Checkpoints"
            onClick={(e) => {
              e.stopPropagation();
              d.onSelectTask(task.id, "checkpoints");
            }}
          >
            <History size={11} />
          </button>
          <button
            className="node-icon-btn nodrag"
            title="Chain follow-up task (depends on this task)"
            onClick={(e) => {
              e.stopPropagation();
              d.onChainTask(task);
            }}
          >
            <Link2 size={11} />
          </button>
          {task.worktree_path && (
            <>
              <button
                className="node-icon-btn nodrag"
                title="Open worktree in Terminal"
                onClick={(e) => {
                  e.stopPropagation();
                  d.onOpenTerminal(task.worktree_path!);
                }}
              >
                <Terminal size={11} />
              </button>
              <button
                className="node-icon-btn nodrag"
                title="Open worktree in Finder"
                onClick={(e) => {
                  e.stopPropagation();
                  d.onOpenFinder(task.worktree_path!);
                }}
              >
                <FolderOpen size={11} />
              </button>
            </>
          )}
          {isTerminal(task.state) && (
            <button
              className="node-icon-btn nodrag"
              title={task.archived_at ? "Unarchive task" : "Archive task"}
              onClick={(e) => {
                e.stopPropagation();
                d.onArchiveToggle(task);
              }}
            >
              {task.archived_at ? (
                <ArchiveRestore size={11} />
              ) : (
                <Archive size={11} />
              )}
            </button>
          )}
        </div>

        {/* Primary Contextual CTA */}
        <div style={{ display: "flex", alignItems: "center", gap: 5 }}>
          {task.state === "REVIEW_REQUIRED" && (
            <button
              className="btn btn-primary nodrag"
              style={{ padding: "4px 9px", fontSize: 11.5 }}
              onClick={(e) => {
                e.stopPropagation();
                d.onSelectTask(task.id, "diff");
              }}
            >
              <Eye size={12} />
              Review Diff
            </button>
          )}
          {task.state === "BLOCKED" && (
            <button
              className="btn nodrag"
              style={{
                padding: "4px 9px",
                fontSize: 11.5,
                background: "var(--amber-soft)",
                borderColor: "rgba(245, 158, 11, 0.4)",
                color: "var(--amber)",
              }}
              onClick={(e) => {
                e.stopPropagation();
                d.onResumeTask(task.id);
              }}
            >
              <Play size={11} />
              Resume
            </button>
          )}
          {task.state === "RUNNING" && (
            <>
              <button
                className="node-icon-btn nodrag"
                title="Pause task"
                disabled={quickBusy}
                onClick={(e) => {
                  e.stopPropagation();
                  setQuickBusy(true);
                  void api.pauseTask(task.id).finally(() => setQuickBusy(false));
                }}
              >
                <Pause size={11} />
              </button>
              <button
                className="node-icon-btn nodrag"
                title="Switch provider (auto-handoff)"
                disabled={quickBusy}
                onClick={(e) => {
                  e.stopPropagation();
                  setQuickBusy(true);
                  void api
                    .handoffTask(task.id, null, "Switched from canvas")
                    .finally(() => setQuickBusy(false));
                }}
              >
                <ArrowRightLeft size={11} />
              </button>
              <button
                className="btn nodrag"
                style={{
                  padding: "4px 9px",
                  fontSize: 11.5,
                  color: "var(--accent-text)",
                }}
                onClick={(e) => {
                  e.stopPropagation();
                  d.onSelectTask(task.id, "output");
                }}
              >
                Streaming…
              </button>
            </>
          )}
          {(task.state === "HANDOFF" || task.state === "CHECKPOINTING") && (
            <button
              className="btn nodrag"
              style={{
                padding: "4px 9px",
                fontSize: 11.5,
                color: "var(--purple)",
              }}
              onClick={(e) => {
                e.stopPropagation();
                d.onSelectTask(task.id, "checkpoints");
              }}
            >
              Handing Off…
            </button>
          )}
          {task.state === "COMPLETED" && (
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 4,
                fontSize: 11.5,
                color: "var(--green)",
                fontWeight: 600,
              }}
            >
              <CheckCircle2 size={13} />
              Completed
            </span>
          )}
          {(task.state === "FAILED" || task.state === "CANCELLED") && (
            <button
              className="btn nodrag"
              style={{ padding: "4px 8px", fontSize: 11 }}
              onClick={(e) => {
                e.stopPropagation();
                d.onCloneRetry(task);
              }}
            >
              <Copy size={11} />
              Clone &amp; Retry
            </button>
          )}
        </div>
      </div>
    </div>
  );
});
