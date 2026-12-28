import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Background,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  type EdgeTypes,
  type Node,
  type NodeTypes,
} from "@xyflow/react";
import { FolderPlus, Plus } from "lucide-react";
import type { RepoSummary, TaskConflictInfo } from "../../api/canvas";
import type {
  LiveSessionSnapshot,
  ProjectRecord,
  TaskRecord,
} from "../../types/steadloop";
import { CanvasToolbar } from "./CanvasToolbar";
import { ContinuityEdge } from "./ContinuityEdge";
import {
  clearSavedPositions,
  computeCanvasLayout,
  loadSavedPositions,
  saveNodePosition,
  type CanvasDensity,
} from "./layout";
import { RepoNode } from "./RepoNode";
import { TaskNode } from "./TaskNode";

const nodeTypes: NodeTypes = {
  repoNode: RepoNode,
  taskNode: TaskNode,
};

const edgeTypes: EdgeTypes = {
  continuityEdge: ContinuityEdge,
};

interface TaskCanvasProps {
  projects: ProjectRecord[];
  tasks: TaskRecord[];
  repoSummaries: Record<string, RepoSummary>;
  activeSessions: Record<string, LiveSessionSnapshot>;
  taskConflicts: Record<string, TaskConflictInfo>;
  selectedProjectPath: string | null;
  selectedTaskId: string | null;
  focusNodeRequest: { nodeId: string; nonce: number } | null;
  searchQuery: string;
  density: CanvasDensity;
  showArchived: boolean;
  onChangeDensity: (d: CanvasDensity) => void;
  onToggleShowArchived: () => void;
  onNewTask: (repoPath?: string) => void;
  onAddFolder: () => void;
  onPinProject: (repoPath: string, name: string) => void;
  onRefreshSummary: (repoPath: string) => void;
  onSelectTask: (
    taskId: string,
    tab?: "output" | "diff" | "checkpoints" | "prompt",
  ) => void;
  onResumeTask: (taskId: string) => void;
  onArchiveToggle: (task: TaskRecord) => void;
  onCloneRetry: (task: TaskRecord) => void;
  onChainTask: (task: TaskRecord) => void;
  onOpenTerminal: (path: string) => void;
  onOpenFinder: (path: string) => void;
  onOpenEditor: (path: string) => void;
  onRunProjectCommand: (projectId: string) => void;
  onSetProjectRunCommand: (projectId: string, command: string | null) => void;
  onSetProjectChecks: (
    projectId: string,
    setup: string,
    check: string,
    copyFiles: string[],
  ) => void;
}

function TaskCanvasInner(props: TaskCanvasProps) {
  const { fitView, zoomIn, zoomOut } = useReactFlow();
  const [collapsedRepos, setCollapsedRepos] = useState<Set<string>>(
    () => new Set(),
  );
  const [savedPositions, setSavedPositions] = useState<
    Record<string, { x: number; y: number }>
  >(() => loadSavedPositions());

  const onToggleCollapse = useCallback((repoPath: string) => {
    const norm = repoPath.trim().replace(/[/\\]+$/, "");
    setCollapsedRepos((prev) => {
      const next = new Set(prev);
      if (next.has(norm)) next.delete(norm);
      else next.add(norm);
      return next;
    });
  }, []);

  const { nodes, edges } = useMemo(
    () =>
      computeCanvasLayout({
        projects: props.projects,
        tasks: props.tasks,
        repoSummaries: props.repoSummaries,
        activeSessions: props.activeSessions,
        taskConflicts: props.taskConflicts,
        selectedProjectPath: props.selectedProjectPath,
        selectedTaskId: props.selectedTaskId,
        showArchived: props.showArchived,
        searchQuery: props.searchQuery,
        density: props.density,
        collapsedRepos,
        savedPositions,
        handlers: {
          onNewTask: (rp) => props.onNewTask(rp),
          onToggleCollapse,
          onPinProject: props.onPinProject,
          onRefreshSummary: props.onRefreshSummary,
          onOpenTerminal: props.onOpenTerminal,
          onOpenFinder: props.onOpenFinder,
          onOpenEditor: props.onOpenEditor,
          onRunProjectCommand: props.onRunProjectCommand,
          onSetProjectRunCommand: props.onSetProjectRunCommand,
          onSetProjectChecks: props.onSetProjectChecks,
          onSelectTask: props.onSelectTask,
          onResumeTask: props.onResumeTask,
          onArchiveToggle: props.onArchiveToggle,
          onCloneRetry: props.onCloneRetry,
          onChainTask: props.onChainTask,
        },
      }),
    [
      props.projects,
      props.tasks,
      props.repoSummaries,
      props.activeSessions,
      props.taskConflicts,
      props.selectedProjectPath,
      props.selectedTaskId,
      props.showArchived,
      props.searchQuery,
      props.density,
      collapsedRepos,
      savedPositions,
      onToggleCollapse,
      props.onNewTask,
      props.onPinProject,
      props.onRefreshSummary,
      props.onOpenTerminal,
      props.onOpenFinder,
      props.onOpenEditor,
      props.onRunProjectCommand,
      props.onSetProjectRunCommand,
      props.onSetProjectChecks,
      props.onSelectTask,
      props.onResumeTask,
      props.onArchiveToggle,
      props.onCloneRetry,
      props.onChainTask,
    ],
  );

  useEffect(() => {
    if (!props.focusNodeRequest) return;
    fitView({
      nodes: [{ id: props.focusNodeRequest.nodeId }],
      duration: 320,
      padding: 0.4,
      maxZoom: 1.05,
    });
  }, [props.focusNodeRequest, fitView]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName?.toLowerCase();
      if (tag === "input" || tag === "textarea" || tag === "select") return;
      if (!e.metaKey && !e.ctrlKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        fitView({ duration: 280, padding: 0.2 });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [fitView]);

  const handleNodeDragStop = useCallback((_: unknown, node: Node) => {
    saveNodePosition(node.id, node.position);
    setSavedPositions((prev) => ({ ...prev, [node.id]: node.position }));
  }, []);

  const handleResetLayout = useCallback(() => {
    clearSavedPositions();
    setSavedPositions({});
    setCollapsedRepos(new Set());
    requestAnimationFrame(() => fitView({ duration: 260, padding: 0.2 }));
  }, [fitView]);

  const isEmptyWorkspace = props.projects.length === 0 && props.tasks.length === 0;

  return (
    <div className="canvas-viewport">
      <CanvasToolbar
        density={props.density}
        showArchived={props.showArchived}
        onChangeDensity={props.onChangeDensity}
        onToggleShowArchived={props.onToggleShowArchived}
        onZoomIn={() => zoomIn({ duration: 200 })}
        onZoomOut={() => zoomOut({ duration: 200 })}
        onFitView={() => fitView({ duration: 280, padding: 0.2 })}
        onResetLayout={handleResetLayout}
      />

      {isEmptyWorkspace ? (
        <div
          style={{
            height: "100%",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            padding: 24,
          }}
        >
          <div
            style={{
              maxWidth: 420,
              padding: 24,
              borderRadius: 12,
              border: "1px solid var(--border-default)",
              background: "var(--bg-panel)",
              textAlign: "center",
              display: "flex",
              flexDirection: "column",
              gap: 12,
            }}
          >
            <div style={{ fontWeight: 700, fontSize: 15 }}>
              Welcome to Steadloop Canvas
            </div>
            <p style={{ margin: 0, fontSize: 12.5, color: "var(--text-secondary)" }}>
              Add a Git repository folder to anchor your workspace, then create tasks
              that run in isolated worktrees across your AI coding subscriptions.
            </p>
            <div style={{ display: "flex", justifyContent: "center", gap: 8 }}>
              <button className="btn" onClick={props.onAddFolder}>
                <FolderPlus size={14} />
                Add Repository Folder
              </button>
              <button
                className="btn btn-primary"
                onClick={() => props.onNewTask()}
              >
                <Plus size={14} />
                New Task
              </button>
            </div>
          </div>
        </div>
      ) : (
        <ReactFlow
          nodes={nodes}
          edges={edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          onNodeDragStop={handleNodeDragStop}
          fitView
          fitViewOptions={{ padding: 0.2, maxZoom: 1 }}
          minZoom={0.35}
          maxZoom={1.6}
          proOptions={{ hideAttribution: true }}
        >
          <Background gap={24} size={1.2} color="var(--border-subtle)" />
        </ReactFlow>
      )}
    </div>
  );
}

export function TaskCanvas(props: TaskCanvasProps) {
  return (
    <ReactFlowProvider>
      <TaskCanvasInner {...props} />
    </ReactFlowProvider>
  );
}
