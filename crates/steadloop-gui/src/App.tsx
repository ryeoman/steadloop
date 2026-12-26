import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "./api/client";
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

function applyTheme(mode: ThemeMode) {
  const root = document.documentElement;
  if (mode === "system") {
    const prefersLight = window.matchMedia("(prefers-color-scheme: light)").matches;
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

  const [selectedProjectPath, setSelectedProjectPath] = useState<string | null>(null);
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null);
  const [filter, setFilter] = useState<TaskFilter>("all");
  const [searchQuery, setSearchQuery] = useState("");

  const [newTaskOpen, setNewTaskOpen] = useState(false);
  const [providersOpen, setProvidersOpen] = useState(false);
  const [updateModalOpen, setUpdateModalOpen] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [updateChecking, setUpdateChecking] = useState(false);
  const [dismissedUpdateVersion, setDismissedUpdateVersion] = useState<string | null>(
    () => localStorage.getItem(DISMISSED_UPDATE_KEY),
  );
  const [errorBanner, setErrorBanner] = useState<string | null>(null);

  const [theme, setTheme] = useState<ThemeMode>(() => {
    const saved = localStorage.getItem(THEME_STORAGE_KEY) as ThemeMode | null;
    return saved ?? "dark";
  });

  useEffect(() => {
    applyTheme(theme);
    localStorage.setItem(THEME_STORAGE_KEY, theme);
  }, [theme]);

  const refreshAll = useCallback(async () => {
    try {
      const status = await api.getDaemonStatus();
      setDaemonOnline(status.healthy);
      setProviders(status.providers);
      const [projs, taskList, sessions] = await Promise.all([
        api.listProjects(),
        api.listTasks(),
        api.listActiveSessions().catch(() => ({})),
      ]);
      setProjects(projs);
      setTasks(taskList);
      setActiveSessions(sessions);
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

  // Global keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "n") {
        e.preventDefault();
        setNewTaskOpen(true);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "r") {
        e.preventDefault();
        refreshAll();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [refreshAll]);

  const filteredTasks = useMemo(() => {
    return tasks.filter((t) => {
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
  }, [tasks, selectedProjectPath, filter, searchQuery]);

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

  const cycleTheme = () => {
    setTheme((prev) =>
      prev === "dark" ? "light" : prev === "light" ? "system" : "dark",
    );
  };

  return (
    <div style={{ position: "relative", height: "100vh", width: "100vw" }}>
      <div className="app-shell">
        <Sidebar
          daemonOnline={daemonOnline}
          daemonChecking={daemonChecking}
          daemonInfo={daemonInfo}
          projects={projects}
          tasks={tasks}
          providers={providers}
          selectedProjectPath={selectedProjectPath}
          theme={theme}
          updateInfo={updateInfo}
          dismissedUpdateVersion={dismissedUpdateVersion}
          updateChecking={updateChecking}
          onSelectProject={setSelectedProjectPath}
          onAddFolder={handleAddFolder}
          onRemoveProject={handleRemoveProject}
          onNewTask={() => setNewTaskOpen(true)}
          onReconnectDaemon={connectDaemon}
          onOpenProviders={() => setProvidersOpen(true)}
          onCycleTheme={cycleTheme}
          onOpenUpdates={() => {
            setUpdateModalOpen(true);
            runUpdateCheck(true);
          }}
        />

        <TaskList
          tasks={filteredTasks}
          selectedTaskId={selectedTaskId}
          filter={filter}
          searchQuery={searchQuery}
          activeSessions={activeSessions}
          onSelectTask={setSelectedTaskId}
          onChangeFilter={setFilter}
          onChangeSearch={setSearchQuery}
          onNewTask={() => setNewTaskOpen(true)}
        />

        <TaskInspector
          task={selectedTask}
          onTaskUpdated={refreshAll}
          onError={setErrorBanner}
        />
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
        defaultRepoPath={selectedProjectPath}
        onClose={() => setNewTaskOpen(false)}
        onCreated={(t) => {
          setSelectedTaskId(t.id);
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
