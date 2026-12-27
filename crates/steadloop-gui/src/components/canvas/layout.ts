import type { Edge, Node } from "@xyflow/react";
import type { RepoSummary, TaskConflictInfo } from "../../api/canvas";
import type {
  LiveSessionSnapshot,
  ProjectRecord,
  TaskRecord,
} from "../../types/steadloop";

export type CanvasDensity = "default" | "compact";

export interface RepoNodeData extends Record<string, unknown> {
  repoPath: string;
  repoName: string;
  project: ProjectRecord | null;
  summary: RepoSummary | null;
  isVirtual: boolean;
  collapsed: boolean;
  taskCount: number;
  hiddenByFilterCount: number;
  onNewTask: (repoPath: string) => void;
  onToggleCollapse: (repoPath: string) => void;
  onPinProject: (repoPath: string, name: string) => void;
  onRefreshSummary: (repoPath: string) => void;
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

export interface TaskNodeData extends Record<string, unknown> {
  task: TaskRecord;
  liveSession: LiveSessionSnapshot | null;
  conflict: TaskConflictInfo | null;
  waitingDepCount: number;
  density: CanvasDensity;
  selected: boolean;
  dimmed: boolean;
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
}

export interface ContinuityEdgeData extends Record<string, unknown> {
  state: TaskRecord["state"];
  handoffCount: number;
  isDependency?: boolean;
  dimmed: boolean;
}

export function normalizeRepoPath(path: string): string {
  const trimmed = path.trim();
  if (trimmed === "/") return "/";
  return trimmed.replace(/[/\\]+$/, "");
}

const POSITIONS_STORAGE_KEY = "steadloop.canvas.nodePositions.v1";

export function loadSavedPositions(): Record<string, { x: number; y: number }> {
  try {
    const raw = localStorage.getItem(POSITIONS_STORAGE_KEY);
    if (!raw) return {};
    return JSON.parse(raw) as Record<string, { x: number; y: number }>;
  } catch {
    return {};
  }
}

export function saveNodePosition(
  nodeId: string,
  pos: { x: number; y: number },
): void {
  const current = loadSavedPositions();
  current[nodeId] = pos;
  localStorage.setItem(POSITIONS_STORAGE_KEY, JSON.stringify(current));
}

export function clearSavedPositions(): void {
  localStorage.removeItem(POSITIONS_STORAGE_KEY);
}

export function repoNodeId(repoPath: string): string {
  return `repo:${normalizeRepoPath(repoPath)}`;
}

export function taskNodeId(taskId: string): string {
  return `task:${taskId}`;
}

export function taskMatchesSearch(task: TaskRecord, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return (
    task.title.toLowerCase().includes(q) ||
    task.prompt.toLowerCase().includes(q) ||
    task.repo_path.toLowerCase().includes(q) ||
    task.role.toLowerCase().includes(q) ||
    (task.assigned_provider?.toLowerCase().includes(q) ?? false) ||
    (task.provider_lineage?.some((p) => p.toLowerCase().includes(q)) ?? false)
  );
}

export interface ComputeLayoutArgs {
  projects: ProjectRecord[];
  tasks: TaskRecord[];
  repoSummaries: Record<string, RepoSummary>;
  activeSessions: Record<string, LiveSessionSnapshot>;
  taskConflicts: Record<string, TaskConflictInfo>;
  selectedProjectPath: string | null;
  selectedTaskId: string | null;
  showArchived: boolean;
  searchQuery: string;
  density: CanvasDensity;
  collapsedRepos: Set<string>;
  savedPositions: Record<string, { x: number; y: number }>;
  handlers: {
    onNewTask: (repoPath: string) => void;
    onToggleCollapse: (repoPath: string) => void;
    onPinProject: (repoPath: string, name: string) => void;
    onRefreshSummary: (repoPath: string) => void;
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
    onSelectTask: (
      taskId: string,
      tab?: "output" | "diff" | "checkpoints" | "prompt",
    ) => void;
    onResumeTask: (taskId: string) => void;
    onArchiveToggle: (task: TaskRecord) => void;
    onCloneRetry: (task: TaskRecord) => void;
    onChainTask: (task: TaskRecord) => void;
  };
}

export function computeCanvasLayout(args: ComputeLayoutArgs): {
  nodes: Node[];
  edges: Edge[];
} {
  const {
    projects,
    tasks,
    repoSummaries,
    activeSessions,
    taskConflicts,
    selectedProjectPath,
    selectedTaskId,
    showArchived,
    searchQuery,
    density,
    collapsedRepos,
    savedPositions,
    handlers,
  } = args;

  const projectByNormPath = new Map<string, ProjectRecord>();
  for (const p of projects) {
    projectByNormPath.set(normalizeRepoPath(p.repo_path), p);
  }

  const tasksByNormPath = new Map<string, TaskRecord[]>();
  for (const t of tasks) {
    const norm = normalizeRepoPath(t.repo_path);
    const list = tasksByNormPath.get(norm) ?? [];
    list.push(t);
    tasksByNormPath.set(norm, list);
  }

  const orderedNormPaths: string[] = [];
  for (const p of projects) {
    const norm = normalizeRepoPath(p.repo_path);
    if (!orderedNormPaths.includes(norm)) {
      orderedNormPaths.push(norm);
    }
  }
  for (const norm of tasksByNormPath.keys()) {
    if (!orderedNormPaths.includes(norm)) {
      orderedNormPaths.push(norm);
    }
  }

  const selectedNorm = selectedProjectPath
    ? normalizeRepoPath(selectedProjectPath)
    : null;
  const visibleRepoPaths = selectedNorm
    ? orderedNormPaths.filter((p) => p === selectedNorm)
    : orderedNormPaths;

  const cardH = density === "compact" ? 124 : 174;
  const taskGapY = density === "compact" ? 18 : 22;
  const repoGapY = 64;
  const repoHeight = 210;
  const taskX = 410;

  const nodes: Node[] = [];
  const edges: Edge[] = [];
  let cursorY = 36;

  for (const normPath of visibleRepoPaths) {
    const project = projectByNormPath.get(normPath) ?? null;
    const allRepoTasks = tasksByNormPath.get(normPath) ?? [];
    const visibleRepoTasks = allRepoTasks.filter(
      (t) => showArchived || !t.archived_at,
    );
    const hiddenByFilterCount = allRepoTasks.length - visibleRepoTasks.length;

    const collapsed = collapsedRepos.has(normPath);
    const displayTasks = collapsed ? [] : visibleRepoTasks;
    const taskById = new Map<string, TaskRecord>(
      allRepoTasks.map((t) => [t.id, t]),
    );
    const visibleIds = new Set(displayTasks.map((t) => t.id));

    const depthMemo = new Map<string, number>();
    const computeDepth = (id: string, visiting: Set<string>): number => {
      const cached = depthMemo.get(id);
      if (cached !== undefined) return cached;
      if (visiting.has(id)) return 0;
      visiting.add(id);
      const t = taskById.get(id);
      const visibleDeps = (t?.depends_on ?? []).filter((d) =>
        visibleIds.has(d),
      );
      const d =
        visibleDeps.length === 0
          ? 0
          : 1 + Math.max(...visibleDeps.map((dep) => computeDepth(dep, visiting)));
      visiting.delete(id);
      depthMemo.set(id, d);
      return d;
    };

    const byCol = new Map<number, TaskRecord[]>();
    for (const t of displayTasks) {
      const col = computeDepth(t.id, new Set());
      const list = byCol.get(col) ?? [];
      list.push(t);
      byCol.set(col, list);
    }

    const maxColCount =
      byCol.size > 0
        ? Math.max(...Array.from(byCol.values()).map((c) => c.length))
        : 0;
    const stackH =
      maxColCount > 0
        ? maxColCount * cardH + (maxColCount - 1) * taskGapY
        : repoHeight;
    const groupH = Math.max(repoHeight, stackH);

    const rId = repoNodeId(normPath);
    const defaultRepoPos = {
      x: 32,
      y: cursorY + Math.max(0, (groupH - repoHeight) / 2),
    };
    const repoPos = savedPositions[rId] ?? defaultRepoPos;

    const summary = repoSummaries[normPath] ?? null;
    const fallbackName =
      normPath.split(/[/\\]/).filter(Boolean).pop() || "repository";
    const repoName = project?.name ?? summary?.folder_name ?? fallbackName;

    nodes.push({
      id: rId,
      type: "repoNode",
      position: repoPos,
      data: {
        repoPath: project?.repo_path ?? normPath,
        repoName,
        project,
        summary,
        isVirtual: project === null,
        collapsed,
        taskCount: visibleRepoTasks.length,
        hiddenByFilterCount,
        onNewTask: handlers.onNewTask,
        onToggleCollapse: handlers.onToggleCollapse,
        onPinProject: handlers.onPinProject,
        onRefreshSummary: handlers.onRefreshSummary,
        onOpenTerminal: handlers.onOpenTerminal,
        onOpenFinder: handlers.onOpenFinder,
        onOpenEditor: handlers.onOpenEditor,
        onRunProjectCommand: handlers.onRunProjectCommand,
        onSetProjectRunCommand: handlers.onSetProjectRunCommand,
        onSetProjectChecks: handlers.onSetProjectChecks,
      } satisfies RepoNodeData,
    });

    for (const [col, colTasks] of byCol.entries()) {
      colTasks.forEach((task, idx) => {
        const tId = taskNodeId(task.id);
        const defaultTaskPos = {
          x: taskX + col * 390,
          y: cursorY + idx * (cardH + taskGapY),
        };
        const taskPos = savedPositions[tId] ?? defaultTaskPos;
        const matched = taskMatchesSearch(task, searchQuery);
        const waitingDepCount = (task.depends_on ?? []).filter((depId) => {
          const dep = taskById.get(depId);
          return dep && dep.state !== "COMPLETED";
        }).length;

        nodes.push({
          id: tId,
          type: "taskNode",
          position: taskPos,
          data: {
            task,
            liveSession: activeSessions[task.id] ?? null,
            conflict: taskConflicts[task.id] ?? null,
            waitingDepCount,
            density,
            selected: selectedTaskId === task.id,
            dimmed: !matched,
            onSelectTask: handlers.onSelectTask,
            onResumeTask: handlers.onResumeTask,
            onArchiveToggle: handlers.onArchiveToggle,
            onCloneRetry: handlers.onCloneRetry,
            onChainTask: handlers.onChainTask,
            onOpenTerminal: handlers.onOpenTerminal,
            onOpenFinder: handlers.onOpenFinder,
          } satisfies TaskNodeData,
        });

        const visibleDeps = (task.depends_on ?? []).filter((d) =>
          visibleIds.has(d),
        );
        if (visibleDeps.length > 0) {
          for (const depId of visibleDeps) {
            const srcId = taskNodeId(depId);
            edges.push({
              id: `edge:${srcId}->${tId}`,
              source: srcId,
              target: tId,
              type: "continuityEdge",
              data: {
                state: task.state,
                handoffCount: task.handoff_count,
                isDependency: true,
                dimmed: !matched,
              } satisfies ContinuityEdgeData,
            });
          }
        } else {
          edges.push({
            id: `edge:${rId}->${tId}`,
            source: rId,
            target: tId,
            type: "continuityEdge",
            data: {
              state: task.state,
              handoffCount: task.handoff_count,
              isDependency: false,
              dimmed: !matched,
            } satisfies ContinuityEdgeData,
          });
        }
      });
    }

    cursorY += groupH + repoGapY;
  }

  return { nodes, edges };
}
