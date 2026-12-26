import { useEffect } from "react";
import { X } from "lucide-react";
import type {
  AgentEvent,
  LiveSessionSnapshot,
  ProviderHealthRecord,
  StreamMode,
  TaskRecord,
} from "../../types/steadloop";
import { TaskInspector } from "../TaskInspector";

export type InspectorTab = "output" | "diff" | "checkpoints" | "prompt";

interface InspectorDrawerProps {
  task: TaskRecord | null;
  initialTab: InspectorTab;
  streamMode?: StreamMode;
  streamEvents?: AgentEvent[];
  liveSessionFromStream?: LiveSessionSnapshot | null;
  providers?: ProviderHealthRecord[];
  resyncNonce?: number;
  onClose: () => void;
  onTaskUpdated: () => void;
  onError: (msg: string) => void;
  onArchiveToggle: (task: TaskRecord) => void;
  onCloneRetry: (task: TaskRecord) => void;
}

export function InspectorDrawer({
  task,
  initialTab,
  streamMode,
  streamEvents,
  liveSessionFromStream,
  providers,
  resyncNonce,
  onClose,
  onTaskUpdated,
  onError,
  onArchiveToggle,
  onCloneRetry,
}: InspectorDrawerProps) {
  useEffect(() => {
    if (!task) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [task, onClose]);

  if (!task) return null;

  return (
    <aside
      className="inspector-drawer"
      aria-label="Task Inspector Drawer"
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          padding: "8px 14px",
          borderBottom: "1px solid var(--border-subtle)",
          background: "var(--bg-sidebar)",
          fontSize: 11.5,
          color: "var(--text-secondary)",
        }}
      >
        <span className="mono">Inspector · {task.id.slice(0, 8)}</span>
        <button
          className="btn"
          style={{ padding: "3px 8px", fontSize: 11.5 }}
          onClick={onClose}
          title="Close inspector (Esc)"
        >
          <X size={12} />
          Esc
        </button>
      </div>
      <div style={{ flex: 1, minHeight: 0, display: "flex" }}>
        <TaskInspector
          task={task}
          initialTab={initialTab}
          streamMode={streamMode}
          streamEvents={streamEvents}
          liveSessionFromStream={liveSessionFromStream}
          providers={providers}
          resyncNonce={resyncNonce}
          onTaskUpdated={onTaskUpdated}
          onError={onError}
          onArchiveToggle={onArchiveToggle}
          onCloneRetry={onCloneRetry}
        />
      </div>
    </aside>
  );
}
