import { Search } from "lucide-react";
import type {
  LiveSessionSnapshot,
  TaskRecord,
  TaskState,
} from "../types/steadloop";

export type TaskFilter =
  | "all"
  | "active"
  | "review"
  | "blocked"
  | "completed";

interface TaskListProps {
  tasks: TaskRecord[];
  selectedTaskId: string | null;
  filter: TaskFilter;
  searchQuery: string;
  activeSessions?: Record<string, LiveSessionSnapshot>;
  onSelectTask: (id: string) => void;
  onChangeFilter: (f: TaskFilter) => void;
  onChangeSearch: (q: string) => void;
  onNewTask: () => void;
}

export function isTaskActive(state: TaskState): boolean {
  return (
    state === "PENDING" ||
    state === "PLANNING" ||
    state === "ASSIGNED" ||
    state === "RUNNING" ||
    state === "CHECKPOINTING" ||
    state === "HANDOFF"
  );
}

export function stateBadgeClass(state: TaskState): string {
  if (isTaskActive(state)) return "badge badge-running";
  if (state === "REVIEW_REQUIRED") return "badge badge-review";
  if (state === "BLOCKED") return "badge badge-blocked";
  if (state === "COMPLETED") return "badge badge-completed";
  if (state === "FAILED") return "badge badge-failed";
  return "badge badge-neutral";
}

export function formatStateLabel(state: TaskState): string {
  switch (state) {
    case "REVIEW_REQUIRED":
      return "Review Required";
    case "RUNNING":
      return "Running";
    case "HANDOFF":
      return "Handoff";
    case "ASSIGNED":
      return "Assigned";
    case "PENDING":
      return "Pending";
    case "PLANNING":
      return "Planning";
    case "CHECKPOINTING":
      return "Checkpointing";
    case "BLOCKED":
      return "Blocked";
    case "COMPLETED":
      return "Completed";
    case "CANCELLED":
      return "Cancelled";
    case "FAILED":
      return "Failed";
  }
}

export function relativeTime(iso: string): string {
  const diffMs = Date.now() - new Date(iso).getTime();
  const sec = Math.max(0, Math.floor(diffMs / 1000));
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ago`;
  return `${Math.floor(hr / 24)}d ago`;
}

function basename(path: string): string {
  const parts = path.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function TaskList({
  tasks,
  selectedTaskId,
  filter,
  searchQuery,
  activeSessions,
  onSelectTask,
  onChangeFilter,
  onChangeSearch,
  onNewTask,
}: TaskListProps) {
  const filters: { id: TaskFilter; label: string }[] = [
    { id: "all", label: "All" },
    { id: "active", label: "Active" },
    { id: "review", label: "Review" },
    { id: "blocked", label: "Blocked" },
    { id: "completed", label: "Done" },
  ];

  return (
    <section
      style={{
        background: "var(--bg-app)",
        borderRight: "1px solid var(--border-subtle)",
        display: "flex",
        flexDirection: "column",
        height: "100%",
        overflow: "hidden",
      }}
    >
      <div
        style={{
          padding: "12px 12px 10px",
          borderBottom: "1px solid var(--border-subtle)",
          display: "flex",
          flexDirection: "column",
          gap: 8,
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
          }}
        >
          <span style={{ fontWeight: 700, fontSize: 13 }}>
            Tasks{" "}
            <span style={{ color: "var(--text-muted)", fontWeight: 500 }}>
              ({tasks.length})
            </span>
          </span>
        </div>

        {/* Search */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            background: "var(--bg-input)",
            border: "1px solid var(--border-default)",
            borderRadius: 7,
            padding: "5px 9px",
          }}
        >
          <Search size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
          <input
            value={searchQuery}
            onChange={(e) => onChangeSearch(e.target.value)}
            placeholder="Filter tasks..."
            style={{
              border: "none",
              background: "transparent",
              outline: "none",
              width: "100%",
              fontSize: 12,
            }}
          />
        </div>

        {/* Filter pills */}
        <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
          {filters.map((f) => {
            const active = filter === f.id;
            return (
              <button
                key={f.id}
                onClick={() => onChangeFilter(f.id)}
                style={{
                  border: "none",
                  borderRadius: 6,
                  padding: "3px 8px",
                  fontSize: 11,
                  fontWeight: active ? 600 : 500,
                  background: active ? "var(--bg-surface-active)" : "transparent",
                  color: active ? "var(--accent-text)" : "var(--text-secondary)",
                }}
              >
                {f.label}
              </button>
            );
          })}
        </div>
      </div>

      {/* Cards */}
      <div style={{ flex: 1, overflowY: "auto", padding: 8 }}>
        {tasks.length === 0 ? (
          <div
            style={{
              padding: "36px 16px",
              textAlign: "center",
              color: "var(--text-muted)",
            }}
          >
            <p style={{ margin: "0 0 12px", fontSize: 12.5 }}>
              No tasks match this view.
            </p>
            <button className="btn btn-primary" onClick={onNewTask}>
              Create Task (⌘N)
            </button>
          </div>
        ) : (
          tasks.map((t) => {
            const selected = t.id === selectedTaskId;
            return (
              <button
                key={t.id}
                onClick={() => onSelectTask(t.id)}
                style={{
                  width: "100%",
                  textAlign: "left",
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  padding: "10px 11px",
                  marginBottom: 6,
                  borderRadius: 8,
                  border: selected
                    ? "1px solid var(--border-focus)"
                    : "1px solid var(--border-subtle)",
                  background: selected ? "var(--bg-surface-active)" : "var(--bg-panel)",
                  transition: "border-color 0.12s ease, background 0.12s ease",
                }}
              >
                <div
                  style={{
                    fontWeight: 600,
                    fontSize: 12.5,
                    color: "var(--text-primary)",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    display: "-webkit-box",
                    WebkitLineClamp: 2,
                    WebkitBoxOrient: "vertical",
                  }}
                >
                  {t.title}
                </div>

                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 6,
                  }}
                >
                  <span className={stateBadgeClass(t.state)}>
                    {isTaskActive(t.state) && (
                      <span
                        className="pulse-dot"
                        style={{
                          width: 6,
                          height: 6,
                          borderRadius: "50%",
                          background: "currentColor",
                        }}
                      />
                    )}
                    {formatStateLabel(t.state)}
                  </span>
                  <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                    {relativeTime(t.updated_at)}
                  </span>
                </div>

                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    fontSize: 11,
                    color: "var(--text-muted)",
                  }}
                >
                  <span className="mono">{basename(t.repo_path)}</span>
                  {t.assigned_provider && (
                    <span>
                      {t.assigned_provider}
                      {t.handoff_count > 0 ? ` · ${t.handoff_count} handoff` : ""}
                    </span>
                  )}
                </div>

                {isTaskActive(t.state) && activeSessions?.[t.id] && (
                  <div
                    className="mono"
                    style={{
                      fontSize: 10.5,
                      color: "var(--accent-text)",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                    title={activeSessions[t.id].current_activity}
                  >
                    {activeSessions[t.id].phase}:{" "}
                    {activeSessions[t.id].current_activity}
                  </div>
                )}
              </button>
            );
          })
        )}
      </div>
    </section>
  );
}
