import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "./api/client";
import { canvasApi, type RepoSummary, type TaskConflictInfo } from "./api/canvas";
import {
  InspectorDrawer,
  type InspectorTab,
} from "./components/canvas/InspectorDrawer";
import {
  normalizeRepoPath,
  taskNodeId,
  type CanvasDensity,
} from "./components/canvas/layout";
import { TaskCanvas } from "./components/canvas/TaskCanvas";
import {
  TopFleetBar,
  type ViewMode,
} from "./components/canvas/TopFleetBar";
import { NewTaskModal } from "./components/NewTaskModal";
import { ProvidersModal } from "./components/ProvidersModal";
import { Sidebar } from "./components/Sidebar";
import { TaskInspector } from "./components/TaskInspector";
import { isTaskActive, TaskFilter, TaskList } from "./components/TaskList";
import { UpdateModal } from "./components/UpdateModal";
import type {
  EnsureDaemonResult,
  LiveSessionSnapshot,
  ProjectRecord,
  ProviderHealthRecord,
  TaskRecord,
  ThemeMode,
  UpdateInfo,
} from "./types/steadloop";

const THEME_STORAGE_KEY = "steadloop.theme";
const DISMISSED_UPDATE_KEY = "steadloop.dismissedUpdateVersion";
const VIEW_MODE_KEY = "steadloop.viewMode";
const DENSITY_KEY = "steadloop.canvas.density";
const SHOW_ARCHIVED_KEY = "steadloop.canvas.showArchived";
const SIDEBAR_COLLAPSED_KEY = "steadloop.sidebarCollapsed";

function applyTheme(mode: ThemeMode) {
  const root = document.documentElement;
  if (mode === "system") {
    const prefersLight = window.matchMedia(
      "(prefers-color-scheme: light)",
    ).matches;
    root.setAttribute("data-theme", prefersLight ? "light" : "dark");
  } else {
    root.setAttribute("data-theme", mode);
  }
}

export default function App() {
  const [daemonOnline, setDaemonOnline] = useState(false);
  const [daemonChecking, setDaemonChecking] = useState(true);
  const [daemonInfo, setDaemonInfo] = useState<EnsureDaemonResult | null>(null);

  const [projects, setProjects] = useState<ProjectRecord[]>([]);
  const [tasks, setTasks] = useState<TaskRecord[]>([]);
  const [providers, setProviders] = useState<ProviderHealthRecord[]>([]);
  const [activeSessions, setActiveSessions] = useState<
    Record<string, LiveSessionSnapshot>
  >({});
  const [repoSummaries, setRepoSummaries] = useState<
    Record<string, RepoSummary>
  >({});
  const [taskConflicts, setTaskConflicts] = useState<
    Record<string, TaskConflictInfo>
  >({});

  const [selectedProjectPath, setSelectedProjectPath] = useState<string | null>(
    null,
  );
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null);
  const [drawerTab, setDrawerTab] = useState<InspectorTab>("output");
  const [focusNodeRequest, setFocusNodeRequest] = useState<{
    nodeId: string;
    nonce: number;
  } | null>(null);
  const triageCursorRef = useRef(0);

  const [filter, setFilter] = useState<TaskFilter>("all");
  const [searchQuery, setSearchQuery] = useState("");

  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    const saved = localStorage.getItem(VIEW_MODE_KEY);
    return saved === "list" ? "list" : "canvas";
  });
  const [density, setDensity] = useState<CanvasDensity>(() => {
    const saved = localStorage.getItem(DENSITY_KEY);
    return saved === "compact" ? "compact" : "default";
  });
  const [showArchived, setShowArchived] = useState<boolean>(
    () => localStorage.getItem(SHOW_ARCHIVED_KEY) === "true",
  );
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(
    () => localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === "true",
  );

  const [newTaskOpen, setNewTaskOpen] = useState(false);
  const [newTaskRepoOverride, setNewTaskRepoOverride] = useState<string | null>(
    null,
  );
  const [newTaskDependsOn, setNewTaskDependsOn] = useState<string[]>([]);
  const [cloneFromTask, setCloneFromTask] = useState<TaskRecord | null>(null);
  const [providersOpen, setProvidersOpen] = useState(false);
  const [updateModalOpen, setUpdateModalOpen] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [updateChecking, setUpdateChecking] = useState(false);
  const [dismissedUpdateVersion, setDismissedUpdateVersion] = useState<
    string | null
  >(() => localStorage.getItem(DISMISSED_UPDATE_KEY));
  const [errorBanner, setErrorBanner] = useState<string | null>(null);

  const [theme, setTheme] = useState<ThemeMode>(() => {
    const saved = localStorage.getItem(THEME_STORAGE_KEY) as ThemeMode | null;
    return saved ?? "dark";
  });

  useEffect(() => {
    applyTheme(theme);
    localStorage.setItem(THEME_STORAGE_KEY, theme);
  }, [theme]);

  useEffect(() => {
    localStorage.setItem(VIEW_MODE_KEY, viewMode);
  }, [viewMode]);

  useEffect(() => {
    localStorage.setItem(DENSITY_KEY, density);
  }, [density]);

  useEffect(() => {
    localStorage.setItem(SHOW_ARCHIVED_KEY, String(showArchived));
  }, [showArchived]);

  useEffect(() => {
    localStorage.setItem(SIDEBAR_COLLAPSED_KEY, String(sidebarCollapsed));
  }, [sidebarCollapsed]);

  const refreshRepoSummaries = useCallback(
    async (paths: string[]) => {
      const unique = Array.from(
        new Set(paths.map((p) => normalizeRepoPath(p)).filter(Boolean)),
      );
      if (unique.length === 0) return;
      const entries = await Promise.all(
        unique.map(async (norm) => {
          try {
            const summary = await canvasApi.getRepoSummary(norm);
            return [norm, summary] as const;
          } catch {
            return null;
          }
        }),
      );
      setRepoSummaries((prev) => {
        const next = { ...prev };
        for (const entry of entries) {
          if (entry) next[entry[0]] = entry[1];
        }
        return next;
      });
    },
    [],
  );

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
        await refreshAll();
      }
    } catch (e) {
      setDaemonOnline(false);
      setErrorBanner(String(e));
    } finally {
      setDaemonChecking(false);
    }
  }, [refreshAll]);

  useEffect(() => {
    connectDaemon();
  }, [connectDaemon]);

  const runUpdateCheck = useCallback(async (force: boolean) => {
    setUpdateChecking(true);
    try {
      const info = await api.checkForUpdates(force);
      setUpdateInfo(info);
    } catch {
      // Non-blocking background update check
    } finally {
      setUpdateChecking(false);
    }
  }, []);

  useEffect(() => {
    const timer = setTimeout(() => {
      runUpdateCheck(false);
    }, 3000);
    return () => clearTimeout(timer);
  }, [runUpdateCheck]);

  const hasActiveTasks = useMemo(
    () => tasks.some((t) => isTaskActive(t.state)),
    [tasks],
  );

  useEffect(() => {
    const ms = hasActiveTasks ? 1500 : 5000;
    const timer = setInterval(refreshAll, ms);
    return () => clearInterval(timer);
  }, [hasActiveTasks, refreshAll]);

  // Refresh Git repo summaries on repo set changes and every 20s
  const allRepoPaths = useMemo(
    () => [
      ...projects.map((p) => p.repo_path),
      ...tasks.map((t) => t.repo_path),
    ],
    [projects, tasks],
  );

  useEffect(() => {
    refreshRepoSummaries(allRepoPaths);
    const timer = setInterval(() => {
      refreshRepoSummaries(allRepoPaths);
    }, 20000);
    return () => clearInterval(timer);
  }, [allRepoPaths, refreshRepoSummaries]);

  const handleTriageNext = useCallback(() => {
    const triageQueue = tasks.filter(
      (t) =>
        !t.archived_at &&
        (t.state === "REVIEW_REQUIRED" || t.state === "BLOCKED"),
    );
    if (triageQueue.length === 0) return;
    const target = triageQueue[triageCursorRef.current % triageQueue.length];
    triageCursorRef.current += 1;
    setSelectedTaskId(target.id);
    setDrawerTab(target.state === "REVIEW_REQUIRED" ? "diff" : "output");
    setFocusNodeRequest({ nodeId: taskNodeId(target.id), nonce: Date.now() });
  }, [tasks]);

  // Global keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName?.toLowerCase();
      const inInput =
        tag === "input" || tag === "textarea" || tag === "select";

      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "n") {
        e.preventDefault();
        setCloneFromTask(null);
        setNewTaskRepoOverride(null);
        setNewTaskOpen(true);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "r") {
        e.preventDefault();
        refreshAll();
      } else if (
        !inInput &&
        !e.metaKey &&
        !e.ctrlKey &&
        e.key.toLowerCase() === "t"
      ) {
        e.preventDefault();
        handleTriageNext();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [refreshAll, handleTriageNext]);

  const filteredTasks = useMemo(() => {
    return tasks.filter((t) => {
      if (!showArchived && t.archived_at) return false;
      if (selectedProjectPath && t.repo_path !== selectedProjectPath) {
        return false;
      }
      if (filter === "active" && !isTaskActive(t.state)) return false;
      if (filter === "review" && t.state !== "REVIEW_REQUIRED") return false;
      if (filter === "blocked" && t.state !== "BLOCKED") return false;
      if (filter === "completed" && t.state !== "COMPLETED") return false;

      if (searchQuery.trim()) {
        const q = searchQuery.toLowerCase();
        return (
          t.title.toLowerCase().includes(q) ||
          t.prompt.toLowerCase().includes(q) ||
          t.repo_path.toLowerCase().includes(q)
        );
      }
      return true;
    });
  }, [tasks, showArchived, selectedProjectPath, filter, searchQuery]);

  const selectedTask = useMemo(
    () => tasks.find((t) => t.id === selectedTaskId) ?? null,
    [tasks, selectedTaskId],
  );

  const handleAddFolder = async () => {
    try {
      const picked = await api.pickDirectory();
      if (!picked) return;
      const gitInfo = await api.inspectGitDir(picked);
      await api.addProject(
        gitInfo.folder_name || "project",
        picked,
        gitInfo.current_branch,
      );
      setSelectedProjectPath(picked);
      await refreshAll();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handlePinProject = async (repoPath: string, name: string) => {
    try {
      const gitInfo = await api.inspectGitDir(repoPath);
      await api.addProject(name, repoPath, gitInfo.current_branch);
      await refreshAll();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleRemoveProject = async (id: string) => {
    try {
      const proj = projects.find((p) => p.id === id);
      await api.removeProject(id);
      if (proj && selectedProjectPath === proj.repo_path) {
        setSelectedProjectPath(null);
      }
      await refreshAll();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleArchiveToggle = async (task: TaskRecord) => {
    try {
      if (task.archived_at) {
        await canvasApi.unarchiveTask(task.id);
      } else {
        await canvasApi.archiveTask(task.id);
        if (selectedTaskId === task.id && !showArchived) {
          setSelectedTaskId(null);
        }
      }
      await refreshAll();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleResumeTask = async (taskId: string) => {
    try {
      await api.resumeTask(taskId);
      await refreshAll();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleCloneRetry = (task: TaskRecord) => {
    setCloneFromTask(task);
    setNewTaskRepoOverride(task.repo_path);
    setNewTaskOpen(true);
  };

  const cycleTheme = () => {
    setTheme((prev) =>
      prev === "dark" ? "light" : prev === "light" ? "system" : "dark",
    );
  };

  return (
    <div className="canvas-shell">
      <TopFleetBar
        daemonOnline={daemonOnline}
        daemonChecking={daemonChecking}
        tasks={tasks}
        providers={providers}
        activeSessions={activeSessions}
        viewMode={viewMode}
        sidebarCollapsed={sidebarCollapsed}
        onToggleSidebar={() => setSidebarCollapsed((v) => !v)}
        onChangeViewMode={setViewMode}
        onTriageNext={handleTriageNext}
        onReconnectDaemon={connectDaemon}
        onOpenProviders={() => setProvidersOpen(true)}
      />

      <div className="canvas-workspace">
        {!sidebarCollapsed && (
          <div style={{ width: 230, flexShrink: 0, height: "100%" }}>
            <Sidebar
              daemonOnline={daemonOnline}
              daemonChecking={daemonChecking}
              daemonInfo={daemonInfo}
              projects={projects}
              tasks={tasks}
              providers={providers}
              selectedProjectPath={selectedProjectPath}
              selectedTaskId={selectedTaskId}
              showArchived={showArchived}
              searchQuery={searchQuery}
              onChangeSearch={setSearchQuery}
              onSelectTask={(tid) => {
                setSelectedTaskId(tid);
                const t = tasks.find((x) => x.id === tid);
                setDrawerTab(
                  t?.state === "REVIEW_REQUIRED" ? "diff" : "output",
                );
                setFocusNodeRequest({
                  nodeId: taskNodeId(tid),
                  nonce: Date.now(),
                });
              }}
              theme={theme}
              updateInfo={updateInfo}
              dismissedUpdateVersion={dismissedUpdateVersion}
              updateChecking={updateChecking}
              onSelectProject={setSelectedProjectPath}
              onAddFolder={handleAddFolder}
              onRemoveProject={handleRemoveProject}
              onNewTask={() => {
                setCloneFromTask(null);
                setNewTaskRepoOverride(null);
                setNewTaskOpen(true);
              }}
              onReconnectDaemon={connectDaemon}
              onOpenProviders={() => setProvidersOpen(true)}
              onCycleTheme={cycleTheme}
              onOpenUpdates={() => {
                setUpdateModalOpen(true);
                runUpdateCheck(true);
              }}
            />
          </div>
        )}

        {viewMode === "canvas" ? (
          <div
            style={{
              flex: 1,
              minWidth: 0,
              height: "100%",
              position: "relative",
              display: "flex",
            }}
          >
            <TaskCanvas
              projects={projects}
              tasks={tasks}
              repoSummaries={repoSummaries}
              activeSessions={activeSessions}
              taskConflicts={taskConflicts}
              selectedProjectPath={selectedProjectPath}
              selectedTaskId={selectedTaskId}
              focusNodeRequest={focusNodeRequest}
              searchQuery={searchQuery}
              density={density}
              showArchived={showArchived}
              onChangeDensity={setDensity}
              onToggleShowArchived={() => setShowArchived((v) => !v)}
              onNewTask={(repoPath) => {
                setCloneFromTask(null);
                setNewTaskDependsOn([]);
                setNewTaskRepoOverride(repoPath ?? null);
                setNewTaskOpen(true);
              }}
              onAddFolder={handleAddFolder}
              onPinProject={handlePinProject}
              onRefreshSummary={(rp) => refreshRepoSummaries([rp])}
              onSelectTask={(tid, tab) => {
                setSelectedTaskId(tid);
                if (tab) setDrawerTab(tab);
              }}
              onResumeTask={handleResumeTask}
              onArchiveToggle={handleArchiveToggle}
              onCloneRetry={handleCloneRetry}
              onChainTask={(task) => {
                setCloneFromTask(null);
                setNewTaskRepoOverride(task.repo_path);
                setNewTaskDependsOn([task.id]);
                setNewTaskOpen(true);
              }}
              onOpenTerminal={(p) =>
                canvasApi.openInTerminal(p).catch((e) => setErrorBanner(String(e)))
              }
              onOpenFinder={(p) =>
                canvasApi.openInFinder(p).catch((e) => setErrorBanner(String(e)))
              }
              onOpenEditor={(p) =>
                canvasApi.openInEditor(p).catch((e) => setErrorBanner(String(e)))
              }
              onRunProjectCommand={(pid) =>
                canvasApi
                  .runProjectCommand(pid)
                  .catch((e) => setErrorBanner(String(e)))
              }
              onSetProjectRunCommand={(pid, cmd) =>
                canvasApi
                  .setProjectRunCommand(pid, cmd)
                  .then(() => refreshAll())
                  .catch((e) => setErrorBanner(String(e)))
              }
            />

            <InspectorDrawer
              task={selectedTask}
              initialTab={drawerTab}
              onClose={() => setSelectedTaskId(null)}
              onTaskUpdated={refreshAll}
              onError={setErrorBanner}
              onArchiveToggle={handleArchiveToggle}
              onCloneRetry={handleCloneRetry}
            />
          </div>
        ) : (
          <div
            style={{
              flex: 1,
              minWidth: 0,
              height: "100%",
              display: "grid",
              gridTemplateColumns: "310px 1fr",
              overflow: "hidden",
            }}
          >
            <TaskList
              tasks={filteredTasks}
              selectedTaskId={selectedTaskId}
              filter={filter}
              searchQuery={searchQuery}
              activeSessions={activeSessions}
              onSelectTask={setSelectedTaskId}
              onChangeFilter={setFilter}
              onChangeSearch={setSearchQuery}
              onNewTask={() => {
                setCloneFromTask(null);
                setNewTaskRepoOverride(null);
                setNewTaskOpen(true);
              }}
            />

            <TaskInspector
              task={selectedTask}
              initialTab={drawerTab}
              onTaskUpdated={refreshAll}
              onError={setErrorBanner}
              onArchiveToggle={handleArchiveToggle}
              onCloneRetry={handleCloneRetry}
            />
          </div>
        )}
      </div>

      {errorBanner && (
        <div
          style={{
            position: "fixed",
            bottom: 16,
            right: 16,
            maxWidth: 460,
            background: "var(--bg-panel)",
            border: "1px solid var(--red)",
            color: "var(--red)",
            borderRadius: 8,
            padding: "10px 14px",
            boxShadow: "var(--shadow-modal)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            zIndex: 60,
            fontSize: 12,
          }}
        >
          <span>{errorBanner}</span>
          <button
            className="btn"
            style={{ padding: "3px 8px" }}
            onClick={() => setErrorBanner(null)}
          >
            Dismiss
          </button>
        </div>
      )}

      <NewTaskModal
        open={newTaskOpen}
        projects={projects}
        defaultRepoPath={newTaskRepoOverride ?? selectedProjectPath}
        cloneFrom={cloneFromTask}
        existingTasks={tasks}
        defaultDependsOn={newTaskDependsOn}
        onClose={() => {
          setNewTaskOpen(false);
          setCloneFromTask(null);
          setNewTaskDependsOn([]);
        }}
        onCreated={(t) => {
          setSelectedTaskId(t.id);
          setFocusNodeRequest({ nodeId: taskNodeId(t.id), nonce: Date.now() });
          refreshAll();
        }}
        onProjectsChanged={refreshAll}
        onError={setErrorBanner}
      />

      <ProvidersModal
        open={providersOpen}
        providers={providers}
        onClose={() => setProvidersOpen(false)}
        onRefresh={async () => {
          try {
            const list = await api.listProviders();
            setProviders(list);
          } catch (e) {
            setErrorBanner(String(e));
          }
        }}
        onError={setErrorBanner}
      />

      <UpdateModal
        open={updateModalOpen}
        updateInfo={updateInfo}
        checking={updateChecking}
        onClose={() => setUpdateModalOpen(false)}
        onCheckAgain={() => runUpdateCheck(true)}
        onDismissVersion={(v) => {
          localStorage.setItem(DISMISSED_UPDATE_KEY, v);
          setDismissedUpdateVersion(v);
        }}
        onError={setErrorBanner}
      />
    </div>
  );
}
