import {
  Activity,
  Bell,
  BellOff,
  ChevronDown,
  ChevronRight,
  FolderGit2,
  FolderPlus,
  Layers,
  Monitor,
  Moon,
  Plus,
  RefreshCw,
  Search,
  Sun,
  Trash2,
  X,
} from "lucide-react";
import { useState } from "react";
import type {
  EnsureDaemonResult,
  ProjectRecord,
  ProviderHealthRecord,
  TaskRecord,
  ThemeMode,
  UpdateInfo,
} from "../types/steadloop";
import {
  isNotificationsEnabled,
  requestNotificationPermissionIfNeeded,
  setNotificationsEnabled,
} from "../utils/notifications";
import { isTaskActive } from "./TaskList";
import { SteadloopMark } from "./SteadloopMark";

interface SidebarProps {
  daemonOnline: boolean;
  daemonChecking: boolean;
  daemonInfo: EnsureDaemonResult | null;
  projects: ProjectRecord[];
  tasks: TaskRecord[];
  providers: ProviderHealthRecord[];
  selectedProjectPath: string | null;
  selectedTaskId?: string | null;
  showArchived?: boolean;
  searchQuery?: string;
  onChangeSearch?: (q: string) => void;
  onSelectTask?: (taskId: string) => void;
  theme: ThemeMode;
  updateInfo: UpdateInfo | null;
  dismissedUpdateVersion: string | null;
  updateChecking: boolean;
  onSelectProject: (repoPath: string | null) => void;
  onAddFolder: () => void;
  onRemoveProject: (id: string) => void;
  onNewTask: () => void;
  onReconnectDaemon: () => void;
  onOpenProviders: () => void;
  onCycleTheme: () => void;
  onOpenUpdates: () => void;
}

function providerDotColor(p: ProviderHealthRecord): string {
  if (p.manually_disabled) return "var(--text-muted)";
  if (p.state === "AVAILABLE") return "var(--green)";
  if (p.state === "RATE_LIMITED" || p.state === "DEGRADED") return "var(--amber)";
  return "var(--red)";
}

export function Sidebar({
  daemonOnline,
  daemonChecking,
  daemonInfo,
  projects,
  tasks,
  providers,
  selectedProjectPath,
  selectedTaskId,
  showArchived = false,
  searchQuery = "",
  onChangeSearch,
  onSelectTask,
  theme,
  updateInfo,
  dismissedUpdateVersion,
  updateChecking,
  onSelectProject,
  onAddFolder,
  onRemoveProject,
  onNewTask,
  onReconnectDaemon,
  onOpenProviders,
  onCycleTheme,
  onOpenUpdates,
}: SidebarProps) {
  const [expandedRepos, setExpandedRepos] = useState<Record<string, boolean>>({});
  const [notificationsOn, setNotificationsOn] = useState<boolean>(() =>
    isNotificationsEnabled(),
  );

  const handleToggleNotifications = async () => {
    if (notificationsOn) {
      setNotificationsEnabled(false);
      setNotificationsOn(false);
      return;
    }
    const granted = await requestNotificationPermissionIfNeeded();
    if (granted) {
      setNotificationsEnabled(true);
      setNotificationsOn(true);
    } else {
      setNotificationsEnabled(false);
      setNotificationsOn(false);
    }
  };
  const visibleTasks = tasks.filter((t) => showArchived || !t.archived_at);
  const countForProject = (repoPath: string) =>
    visibleTasks.filter((t) => t.repo_path === repoPath).length;
  const toggleRepo = (repoPath: string) =>
    setExpandedRepos((prev) => ({ ...prev, [repoPath]: !(prev[repoPath] ?? true) }));

  const ThemeIcon =
    theme === "dark" ? Moon : theme === "light" ? Sun : Monitor;

  return (
    <aside
      style={{
        background: "var(--bg-sidebar)",
        borderRight: "1px solid var(--border-subtle)",
        display: "flex",
        flexDirection: "column",
        height: "100%",
        overflow: "hidden",
      }}
    >
      {/* Brand & Daemon Pill */}
      <div
        style={{
          padding: "16px 14px 12px",
          borderBottom: "1px solid var(--border-subtle)",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            marginBottom: "12px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <div
              style={{
                width: 26,
                height: 26,
                borderRadius: 7,
                background: "var(--brand-iris-soft)",
                border: "1px solid rgba(129, 140, 248, 0.28)",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <SteadloopMark size={18} />
            </div>
            <span style={{ fontWeight: 700, fontSize: 14, letterSpacing: "-0.01em" }}>
              Steadloop
            </span>
          </div>

          <button
            onClick={onReconnectDaemon}
            title={
              daemonInfo?.message ??
              (daemonOnline ? "Daemon online (click to refresh)" : "Daemon offline (click to start)")
            }
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 5,
              padding: "3px 8px",
              borderRadius: 999,
              border: "1px solid var(--border-default)",
              background: "var(--bg-panel)",
              fontSize: 11,
              fontWeight: 600,
              color: daemonOnline ? "var(--green)" : "var(--amber)",
            }}
          >
            {daemonChecking ? (
              <RefreshCw size={10} className="pulse-dot" />
            ) : (
              <span
                style={{
                  width: 7,
                  height: 7,
                  borderRadius: "50%",
                  background: daemonOnline ? "var(--green)" : "var(--amber)",
                }}
              />
            )}
            {daemonChecking ? "Starting" : daemonOnline ? "Online" : "Offline"}
          </button>
        </div>

        {!daemonOnline && daemonInfo?.message && (
          <div
            style={{
              background: "var(--amber-soft)",
              border: "1px solid rgba(245, 158, 11, 0.3)",
              borderRadius: 7,
              padding: "7px 9px",
              fontSize: 11,
              color: "var(--text-primary)",
              marginBottom: 10,
            }}
          >
            {daemonInfo.message}
          </div>
        )}

        <button
          className="btn btn-primary"
          onClick={onNewTask}
          style={{ width: "100%", padding: "8px 12px", fontSize: 12.5 }}
        >
          <Plus size={14} />
          <span>New Task</span>
          <span style={{ opacity: 0.75, fontSize: 11, marginLeft: "auto" }}>⌘N</span>
        </button>

        {onChangeSearch && (
          <div style={{ position: "relative", marginTop: 8 }}>
            <Search
              size={12}
              style={{
                position: "absolute",
                left: 8,
                top: "50%",
                transform: "translateY(-50%)",
                color: "var(--text-muted)",
              }}
            />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => onChangeSearch(e.target.value)}
              placeholder="Search canvas..."
              style={{
                width: "100%",
                padding: "5px 24px 5px 26px",
                fontSize: 11.5,
                borderRadius: 6,
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-input)",
                color: "var(--text-primary)",
              }}
            />
            {searchQuery && (
              <button
                onClick={() => onChangeSearch("")}
                title="Clear search"
                style={{
                  position: "absolute",
                  right: 5,
                  top: "50%",
                  transform: "translateY(-50%)",
                  background: "transparent",
                  border: "none",
                  color: "var(--text-muted)",
                  display: "flex",
                  padding: 2,
                }}
              >
                <X size={11} />
              </button>
            )}
          </div>
        )}
      </div>

      {/* Projects */}
      <div style={{ flex: 1, overflowY: "auto", padding: "12px 10px" }}>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "0 6px 6px",
            fontSize: 10.5,
            fontWeight: 700,
            textTransform: "uppercase",
            letterSpacing: "0.06em",
            color: "var(--text-muted)",
          }}
        >
          <span>Projects</span>
          <button
            onClick={onAddFolder}
            title="Add project folder"
            style={{
              background: "transparent",
              border: "none",
              color: "var(--text-secondary)",
              padding: 2,
              display: "flex",
            }}
          >
            <FolderPlus size={13} />
          </button>
        </div>

        <button
          onClick={() => onSelectProject(null)}
          style={{
            width: "100%",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "7px 8px",
            borderRadius: 7,
            border: "none",
            background:
              selectedProjectPath === null ? "var(--bg-surface-active)" : "transparent",
            color:
              selectedProjectPath === null ? "var(--text-primary)" : "var(--text-secondary)",
            fontWeight: selectedProjectPath === null ? 600 : 500,
            marginBottom: 2,
            textAlign: "left",
          }}
        >
          <span style={{ display: "flex", alignItems: "center", gap: 7 }}>
            <Layers size={13} />
            All Projects
          </span>
          <span style={{ fontSize: 11, color: "var(--text-muted)" }}>{tasks.length}</span>
        </button>

        {projects.map((p) => {
          const active = selectedProjectPath === p.repo_path;
          const isExpanded = expandedRepos[p.repo_path] ?? true;
          const projectTasks = visibleTasks.filter((t) => t.repo_path === p.repo_path);
          return (
            <div key={p.id} style={{ marginBottom: 4 }}>
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 4,
                  borderRadius: 7,
                  background: active ? "var(--bg-surface-active)" : "transparent",
                }}
              >
                {onSelectTask && (
                  <button
                    onClick={() => toggleRepo(p.repo_path)}
                    style={{
                      border: "none",
                      background: "transparent",
                      color: "var(--text-muted)",
                      padding: "6px 0 6px 5px",
                      display: "flex",
                    }}
                    title={isExpanded ? "Collapse tasks" : "Expand tasks"}
                  >
                    {isExpanded ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                  </button>
                )}
                <button
                  onClick={() => onSelectProject(p.repo_path)}
                  title={p.repo_path}
                  style={{
                    flex: 1,
                    minWidth: 0,
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    padding: "7px 8px",
                    border: "none",
                    background: "transparent",
                    color: active ? "var(--text-primary)" : "var(--text-secondary)",
                    fontWeight: active ? 600 : 500,
                    textAlign: "left",
                  }}
                >
                  <span
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 7,
                      minWidth: 0,
                      overflow: "hidden",
                    }}
                  >
                    <FolderGit2 size={13} style={{ flexShrink: 0 }} />
                    <span
                      style={{
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {p.name}
                    </span>
                  </span>
                  <span style={{ fontSize: 11, color: "var(--text-muted)", marginLeft: 6 }}>
                    {countForProject(p.repo_path)}
                  </span>
                </button>
                <button
                  onClick={(e) => {
                    e.stopPropagation();
                    onRemoveProject(p.id);
                  }}
                  title="Remove project"
                  style={{
                    border: "none",
                    background: "transparent",
                    color: "var(--text-muted)",
                    padding: "6px 6px 6px 0",
                    display: "flex",
                    opacity: 0.7,
                  }}
                >
                  <Trash2 size={11} />
                </button>
              </div>

              {onSelectTask && isExpanded && projectTasks.length > 0 && (
                <div style={{ paddingLeft: 18, marginTop: 2, display: "flex", flexDirection: "column", gap: 1 }}>
                  {projectTasks.map((t) => {
                    const tSelected = selectedTaskId === t.id;
                    const tActive = isTaskActive(t.state);
                    const dotColor =
                      t.state === "REVIEW_REQUIRED" || t.state === "BLOCKED"
                        ? "var(--amber)"
                        : t.state === "RUNNING"
                          ? "var(--accent-text)"
                          : t.state === "COMPLETED"
                            ? "var(--green)"
                            : t.state === "FAILED"
                              ? "var(--red)"
                              : "var(--text-muted)";
                    return (
                      <button
                        key={t.id}
                        onClick={() => onSelectTask(t.id)}
                        title={t.title}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          gap: 6,
                          padding: "4px 7px",
                          borderRadius: 5,
                          border: "none",
                          background: tSelected ? "var(--bg-surface-active)" : "transparent",
                          color: tSelected ? "var(--text-primary)" : "var(--text-secondary)",
                          fontSize: 11.5,
                          textAlign: "left",
                        }}
                      >
                        <span
                          className={tActive ? "pulse-dot" : ""}
                          style={{
                            width: 6,
                            height: 6,
                            borderRadius: "50%",
                            background: dotColor,
                            flexShrink: 0,
                          }}
                        />
                        <span
                          style={{
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                        >
                          {t.title}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}

        <button
          onClick={onAddFolder}
          style={{
            width: "100%",
            display: "flex",
            alignItems: "center",
            gap: 7,
            padding: "7px 8px",
            marginTop: 4,
            borderRadius: 7,
            border: "1px dashed var(--border-default)",
            background: "transparent",
            color: "var(--text-muted)",
            fontSize: 12,
          }}
        >
          <FolderPlus size={13} />
          Add Folder…
        </button>
      </div>

      {/* Bottom Providers & Theme */}
      <div
        style={{
          borderTop: "1px solid var(--border-subtle)",
          padding: "10px 12px 12px",
          background: "var(--bg-sidebar)",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            marginBottom: 8,
          }}
        >
          <button
            onClick={onOpenProviders}
            style={{
              background: "transparent",
              border: "none",
              padding: 0,
              display: "flex",
              alignItems: "center",
              gap: 5,
              fontSize: 10.5,
              fontWeight: 700,
              textTransform: "uppercase",
              letterSpacing: "0.06em",
              color: "var(--text-muted)",
            }}
          >
            <Activity size={11} />
            Providers & History
          </button>
          <button
            onClick={onCycleTheme}
            title={`Theme: ${theme}`}
            style={{
              background: "var(--bg-surface)",
              border: "1px solid var(--border-subtle)",
              borderRadius: 6,
              padding: "3px 6px",
              display: "flex",
              alignItems: "center",
              gap: 4,
              fontSize: 10.5,
              color: "var(--text-secondary)",
            }}
          >
            <ThemeIcon size={11} />
            <span style={{ textTransform: "capitalize" }}>{theme}</span>
          </button>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
          {providers.map((p) => (
            <button
              key={p.provider}
              onClick={onOpenProviders}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 5,
                padding: "4px 8px",
                borderRadius: 6,
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-panel)",
                fontSize: 11.5,
                color: p.manually_disabled
                  ? "var(--text-muted)"
                  : "var(--text-primary)",
                textDecoration: p.manually_disabled ? "line-through" : "none",
              }}
            >
              <span
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: "50%",
                  background: providerDotColor(p),
                }}
              />
              {p.provider}
            </button>
          ))}
        </div>

        {/* Desktop Notifications Opt-In */}
        <div
          style={{
            marginTop: 10,
            paddingTop: 8,
            borderTop: "1px solid var(--border-subtle)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            fontSize: 11,
            color: "var(--text-secondary)",
          }}
        >
          <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
            {notificationsOn ? <Bell size={11} /> : <BellOff size={11} />}
            Desktop Notifications
          </span>
          <button
            role="switch"
            aria-checked={notificationsOn}
            onClick={() => void handleToggleNotifications()}
            style={{
              borderRadius: 999,
              padding: "2px 8px",
              fontSize: 10.5,
              fontWeight: 600,
              border: "1px solid var(--border-subtle)",
              background: notificationsOn ? "var(--accent)" : "var(--bg-panel)",
              color: notificationsOn ? "var(--accent-fg)" : "var(--text-muted)",
            }}
            title="Opt in to OS notifications when tasks need review, block, or fail while unfocused"
          >
            {notificationsOn ? "On" : "Off"}
          </button>
        </div>

        {/* Version & Update Status */}
        <div
          style={{
            marginTop: 10,
            paddingTop: 8,
            borderTop: "1px solid var(--border-subtle)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            fontSize: 11,
            color: "var(--text-muted)",
          }}
        >
          <span className="mono">
            {updateInfo?.current_version ? `v${updateInfo.current_version}` : "Steadloop"}
          </span>
          {updateInfo?.update_available &&
          updateInfo.latest_version &&
          updateInfo.latest_version !== dismissedUpdateVersion ? (
            <button
              onClick={onOpenUpdates}
              className="badge badge-review"
              style={{ border: "none", fontSize: 10.5 }}
            >
              Update v{updateInfo.latest_version}
            </button>
          ) : (
            <button
              onClick={onOpenUpdates}
              disabled={updateChecking}
              style={{
                background: "transparent",
                border: "none",
                padding: 0,
                fontSize: 11,
                color: "var(--text-secondary)",
              }}
            >
              {updateChecking ? "Checking…" : "Check updates"}
            </button>
          )}
        </div>
      </div>
    </aside>
  );
}
