import { memo } from "react";
import { Handle, Position, type NodeProps } from "@xyflow/react";
import {
  ChevronDown,
  ChevronRight,
  Code2,
  FolderGit2,
  FolderOpen,
  GitBranch,
  Pin,
  Plus,
  RefreshCw,
  Terminal,
} from "lucide-react";
import type { RepoNodeData } from "./layout";

export const RepoNode = memo(function RepoNode({ data }: NodeProps) {
  const d = data as RepoNodeData;
  const branch =
    d.summary?.current_branch ?? d.project?.default_branch ?? "unknown";
  const headText = d.summary?.head_short_sha
    ? `${d.summary.head_short_sha}${d.summary.head_subject ? ` · ${d.summary.head_subject}` : ""}`
    : d.repoPath;

  return (
    <div className={`repo-node ${d.isVirtual ? "is-virtual" : ""}`}>
      <Handle
        type="source"
        position={Position.Right}
        style={{
          width: 8,
          height: 8,
          background: "var(--accent-text)",
          border: "2px solid var(--bg-panel)",
        }}
      />

      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 7,
            minWidth: 0,
          }}
        >
          <FolderGit2
            size={15}
            style={{ color: "var(--accent-text)", flexShrink: 0 }}
          />
          <span
            style={{
              fontWeight: 700,
              fontSize: 13.5,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
            title={d.repoPath}
          >
            {d.repoName}
          </span>
        </div>

        <button
          className="btn btn-primary nodrag"
          style={{ padding: "4px 9px", fontSize: 11.5 }}
          onClick={(e) => {
            e.stopPropagation();
            d.onNewTask(d.repoPath);
          }}
        >
          <Plus size={12} />
          New
        </button>
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          padding: "5px 0",
          borderTop: "1px solid var(--border-subtle)",
          borderBottom: "1px solid var(--border-subtle)",
          fontSize: 11.5,
        }}
      >
        <span
          className="mono"
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 5,
            color: "var(--text-primary)",
          }}
        >
          <GitBranch size={12} style={{ color: "var(--text-muted)" }} />
          {branch}
        </span>
        {d.summary?.is_dirty && (
          <span
            className="badge"
            style={{
              background: "var(--amber-soft)",
              color: "var(--amber)",
              fontSize: 10,
              padding: "1px 6px",
            }}
          >
            dirty
          </span>
        )}
      </div>

      <div
        style={{
          fontSize: 11.5,
          color: "var(--text-secondary)",
          overflow: "hidden",
          textOverflow: "ellipsis",
          whiteSpace: "nowrap",
        }}
        title={headText}
      >
        {headText}
        {d.summary?.head_author ? ` · ${d.summary.head_author}` : ""}
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 6,
          paddingTop: 2,
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
          <button
            className="node-icon-btn nodrag"
            title="Open in Editor"
            onClick={(e) => {
              e.stopPropagation();
              d.onOpenEditor(d.repoPath);
            }}
          >
            <Code2 size={12} />
          </button>
          <button
            className="node-icon-btn nodrag"
            title="Open in Terminal"
            onClick={(e) => {
              e.stopPropagation();
              d.onOpenTerminal(d.repoPath);
            }}
          >
            <Terminal size={12} />
          </button>
          <button
            className="node-icon-btn nodrag"
            title="Open in Finder"
            onClick={(e) => {
              e.stopPropagation();
              d.onOpenFinder(d.repoPath);
            }}
          >
            <FolderOpen size={12} />
          </button>
          <button
            className="node-icon-btn nodrag"
            title="Refresh Git summary"
            onClick={(e) => {
              e.stopPropagation();
              d.onRefreshSummary(d.repoPath);
            }}
          >
            <RefreshCw size={11} />
          </button>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
          {d.isVirtual && (
            <button
              className="btn nodrag"
              style={{ padding: "3px 7px", fontSize: 11 }}
              title="Pin repository to Projects"
              onClick={(e) => {
                e.stopPropagation();
                d.onPinProject(d.repoPath, d.repoName);
              }}
            >
              <Pin size={11} />
              Pin
            </button>
          )}
          <button
            className="btn nodrag"
            style={{ padding: "3px 7px", fontSize: 11 }}
            onClick={(e) => {
              e.stopPropagation();
              d.onToggleCollapse(d.repoPath);
            }}
          >
            {d.collapsed ? (
              <>
                <ChevronRight size={12} />
                {d.taskCount} tasks
              </>
            ) : (
              <>
                <ChevronDown size={12} />
                {d.taskCount === 0 && d.hiddenByFilterCount > 0
                  ? `${d.hiddenByFilterCount} hidden`
                  : `${d.taskCount}`}
              </>
            )}
          </button>
        </div>
      </div>
    </div>
  );
});
