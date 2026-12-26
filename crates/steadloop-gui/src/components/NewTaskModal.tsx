import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, FolderOpen, GitBranch, Plus, Trash2, X } from "lucide-react";
import { api } from "../api/client";
import type {
  AgentRole,
  EffortLevel,
  GitDirInfo,
  ProjectRecord,
  RoutingPolicy,
  TaskComplexity,
  TaskRecord,
} from "../types/steadloop";

interface NewTaskModalProps {
  open: boolean;
  projects: ProjectRecord[];
  defaultRepoPath: string | null;
  cloneFrom?: TaskRecord | null;
  existingTasks?: TaskRecord[];
  defaultDependsOn?: string[];
  onClose: () => void;
  onCreated: (task: TaskRecord) => void;
  onProjectsChanged: () => void;
  onError: (msg: string) => void;
}

export function NewTaskModal({
  open,
  projects,
  defaultRepoPath,
  cloneFrom,
  existingTasks = [],
  defaultDependsOn = [],
  onClose,
  onCreated,
  onProjectsChanged,
  onError,
}: NewTaskModalProps) {
  const [repoPath, setRepoPath] = useState("");
  const [gitInfo, setGitInfo] = useState<GitDirInfo | null>(null);
  const [baseBranch, setBaseBranch] = useState("");
  const [saveProject, setSaveProject] = useState(true);
  const [title, setTitle] = useState("");
  const [prompt, setPrompt] = useState("");
  const [role, setRole] = useState<AgentRole>("coder");
  const [effort, setEffort] = useState<EffortLevel>("medium");
  const [complexity, setComplexity] = useState<TaskComplexity>("medium");
  const [routingPolicy, setRoutingPolicy] = useState<RoutingPolicy>("balanced");
  const [showCriteria, setShowCriteria] = useState(false);
  const [criteria, setCriteria] = useState<string[]>([]);
  const [criteriaDraft, setCriteriaDraft] = useState("");
  const [dependsOn, setDependsOn] = useState<string[]>([]);
  const [showDependsOn, setShowDependsOn] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    if (cloneFrom) {
      setRepoPath(cloneFrom.repo_path);
      setBaseBranch(cloneFrom.base_branch ?? "");
      setTitle(`${cloneFrom.title} (retry)`);
      setPrompt(cloneFrom.prompt);
      setRole(cloneFrom.role);
      setEffort(cloneFrom.effort);
      setComplexity(cloneFrom.complexity);
      setRoutingPolicy(cloneFrom.routing_policy);
      setCriteria(cloneFrom.acceptance_criteria ?? []);
      setCriteriaDraft("");
      setShowCriteria((cloneFrom.acceptance_criteria?.length ?? 0) > 0);
      setDependsOn(cloneFrom.depends_on ?? []);
      setShowDependsOn((cloneFrom.depends_on?.length ?? 0) > 0);
      return;
    }
    const initial =
      defaultRepoPath ?? projects[0]?.repo_path ?? "";
    setRepoPath(initial);
    setTitle("");
    setPrompt("");
    setCriteria([]);
    setCriteriaDraft("");
    setShowCriteria(false);
    setDependsOn(defaultDependsOn);
    setShowDependsOn(defaultDependsOn.length > 0);
  }, [open, defaultRepoPath, cloneFrom]);

  useEffect(() => {
    if (!open || !repoPath.trim()) {
      setGitInfo(null);
      return;
    }
    let cancelled = false;
    api.inspectGitDir(repoPath.trim()).then((info) => {
      if (cancelled) return;
      setGitInfo(info);
      setBaseBranch(info.current_branch ?? "");
    });
    return () => {
      cancelled = true;
    };
  }, [open, repoPath]);

  if (!open) return null;

  const isKnownProject = projects.some((p) => p.repo_path === repoPath.trim());

  const handleBrowseFolder = async () => {
    try {
      const picked = await api.pickDirectory();
      if (picked) {
        setRepoPath(picked);
      }
    } catch (e) {
      onError(String(e));
    }
  };

  const handleAddCriterion = () => {
    const trimmed = criteriaDraft.trim();
    if (!trimmed) return;
    setCriteria((prev) => [...prev, trimmed]);
    setCriteriaDraft("");
  };

  const handleSubmit = async () => {
    if (!title.trim() || !repoPath.trim()) {
      onError("Please provide a task title and select a project directory.");
      return;
    }
    setSubmitting(true);
    try {
      const trimmedPath = repoPath.trim();
      if (saveProject && !isKnownProject && gitInfo) {
        try {
          await api.addProject(
            gitInfo.folder_name || "project",
            trimmedPath,
            baseBranch.trim() || null,
          );
          onProjectsChanged();
        } catch {
          // Non-fatal if project name conflicts or already exists
        }
      }

      const task = await api.submitTask({
        title: title.trim(),
        prompt: prompt.trim() || title.trim(),
        role,
        complexity,
        effort,
        repo_path: trimmedPath,
        base_branch: baseBranch.trim() || null,
        routing_policy: routingPolicy,
        idempotency_key: null,
        acceptance_criteria: criteria,
        depends_on: dependsOn,
      });
      onCreated(task);
      onClose();
    } catch (e) {
      onError(String(e));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal-card"
        style={{ width: "min(780px, 94vw)", padding: 0 }}
        onKeyDown={(e) => {
          if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
            e.preventDefault();
            handleSubmit();
          } else if (e.key === "Escape") {
            e.preventDefault();
            onClose();
          }
        }}
      >
        {/* Header */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "16px 22px",
            borderBottom: "1px solid var(--border-subtle)",
          }}
        >
          <div style={{ fontSize: 15, fontWeight: 700 }}>New Task</div>
          <button
            onClick={onClose}
            style={{
              background: "transparent",
              border: "none",
              color: "var(--text-muted)",
              display: "flex",
              padding: 4,
            }}
          >
            <X size={16} />
          </button>
        </div>

        {/* Body */}
        <div
          style={{
            padding: "18px 22px",
            overflowY: "auto",
            display: "flex",
            flexDirection: "column",
            gap: 16,
          }}
        >
          {/* Project Directory Picker */}
          <div>
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                marginBottom: 6,
              }}
            >
              <label
                style={{
                  fontSize: 11,
                  fontWeight: 700,
                  textTransform: "uppercase",
                  letterSpacing: "0.06em",
                  color: "var(--text-muted)",
                }}
              >
                Project Directory
              </label>
              {gitInfo?.is_git_repo && (
                <span
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 4,
                    fontSize: 11,
                    color: "var(--accent-text)",
                  }}
                >
                  <GitBranch size={11} />
                  Git repo detected
                </span>
              )}
            </div>

            <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
              {projects.length > 0 && (
                <select
                  value={isKnownProject ? repoPath : ""}
                  onChange={(e) => {
                    if (e.target.value) setRepoPath(e.target.value);
                  }}
                  style={{
                    background: "var(--bg-surface)",
                    border: "1px solid var(--border-default)",
                    borderRadius: 7,
                    padding: "8px 10px",
                    fontSize: 12.5,
                    maxWidth: 180,
                  }}
                >
                  <option value="">Saved projects…</option>
                  {projects.map((p) => (
                    <option key={p.id} value={p.repo_path}>
                      {p.name}
                    </option>
                  ))}
                </select>
              )}

              <input
                value={repoPath}
                onChange={(e) => setRepoPath(e.target.value)}
                placeholder="/path/to/your/repository"
                className="mono"
                style={{
                  flex: 1,
                  background: "var(--bg-input)",
                  border: "1px solid var(--border-default)",
                  borderRadius: 7,
                  padding: "8px 11px",
                  fontSize: 12,
                  outline: "none",
                }}
              />

              <button
                type="button"
                className="btn"
                onClick={handleBrowseFolder}
                style={{ padding: "8px 12px", flexShrink: 0 }}
              >
                <FolderOpen size={14} />
                Browse Folder…
              </button>
            </div>

            {/* Branch + Auto-save row */}
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 12,
                marginTop: 8,
                flexWrap: "wrap",
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                  Base branch:
                </span>
                {gitInfo && gitInfo.branches.length > 0 ? (
                  <select
                    value={baseBranch}
                    onChange={(e) => setBaseBranch(e.target.value)}
                    className="mono"
                    style={{
                      background: "var(--bg-surface)",
                      border: "1px solid var(--border-default)",
                      borderRadius: 6,
                      padding: "3px 8px",
                      fontSize: 11.5,
                    }}
                  >
                    {gitInfo.branches.map((b) => (
                      <option key={b} value={b}>
                        {b}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    value={baseBranch}
                    onChange={(e) => setBaseBranch(e.target.value)}
                    placeholder="auto"
                    className="mono"
                    style={{
                      width: 110,
                      background: "var(--bg-input)",
                      border: "1px solid var(--border-default)",
                      borderRadius: 6,
                      padding: "3px 8px",
                      fontSize: 11.5,
                    }}
                  />
                )}
              </div>

              {repoPath.trim() && !isKnownProject && (
                <label
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 6,
                    fontSize: 11.5,
                    color: "var(--text-secondary)",
                    cursor: "pointer",
                  }}
                >
                  <input
                    type="checkbox"
                    checked={saveProject}
                    onChange={(e) => setSaveProject(e.target.checked)}
                  />
                  Save folder to sidebar Projects
                </label>
              )}
            </div>
          </div>

          {/* Title */}
          <div>
            <input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="Task title (e.g., Refactor auth middleware to support token rotation)"
              autoFocus
              style={{
                width: "100%",
                background: "var(--bg-input)",
                border: "1px solid var(--border-default)",
                borderRadius: 8,
                padding: "10px 13px",
                fontSize: 14,
                fontWeight: 600,
                outline: "none",
              }}
            />
          </div>

          {/* Spacious Full-Width Multi-line Prompt Editor */}
          <div>
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                marginBottom: 6,
              }}
            >
              <label
                style={{
                  fontSize: 11,
                  fontWeight: 700,
                  textTransform: "uppercase",
                  letterSpacing: "0.06em",
                  color: "var(--text-muted)",
                }}
              >
                Prompt
              </label>
              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                Markdown supported · ⌘Enter to run
              </span>
            </div>
            <textarea
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              placeholder="Describe what the agent should build, fix, or verify..."
              style={{
                width: "100%",
                minHeight: 220,
                background: "var(--bg-input)",
                border: "1px solid var(--border-default)",
                borderRadius: 8,
                padding: "12px 14px",
                fontSize: 13.5,
                lineHeight: 1.6,
                resize: "vertical",
                outline: "none",
              }}
            />
          </div>

          {/* Collapsible Acceptance Criteria */}
          <div>
            <button
              type="button"
              onClick={() => setShowCriteria((v) => !v)}
              style={{
                background: "transparent",
                border: "none",
                padding: 0,
                display: "inline-flex",
                alignItems: "center",
                gap: 5,
                fontSize: 12,
                fontWeight: 600,
                color: "var(--text-secondary)",
              }}
            >
              {showCriteria ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              Acceptance Criteria ({criteria.length})
            </button>

            {showCriteria && (
              <div
                style={{
                  marginTop: 8,
                  padding: 12,
                  borderRadius: 8,
                  background: "var(--bg-surface)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                {criteria.map((c, idx) => (
                  <div
                    key={idx}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      fontSize: 12.5,
                    }}
                  >
                    <span>• {c}</span>
                    <button
                      type="button"
                      onClick={() =>
                        setCriteria((prev) => prev.filter((_, i) => i !== idx))
                      }
                      style={{
                        background: "transparent",
                        border: "none",
                        color: "var(--text-muted)",
                      }}
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))}
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    value={criteriaDraft}
                    onChange={(e) => setCriteriaDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        handleAddCriterion();
                      }
                    }}
                    placeholder="e.g., cargo test passes without warnings"
                    style={{
                      flex: 1,
                      background: "var(--bg-input)",
                      border: "1px solid var(--border-default)",
                      borderRadius: 6,
                      padding: "6px 9px",
                      fontSize: 12,
                    }}
                  />
                  <button type="button" className="btn" onClick={handleAddCriterion}>
                    <Plus size={12} />
                    Add
                  </button>
                </div>
              </div>
            )}
          </div>

          {/* Depends On Selector */}
          <div>
            <button
              type="button"
              onClick={() => setShowDependsOn((v) => !v)}
              style={{
                background: "transparent",
                border: "none",
                padding: 0,
                display: "flex",
                alignItems: "center",
                gap: 5,
                fontSize: 12,
                color: "var(--text-secondary)",
                fontWeight: 600,
              }}
            >
              {showDependsOn ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
              Depends On
              {dependsOn.length > 0 && (
                <span className="badge badge-running">{dependsOn.length}</span>
              )}
            </button>

            {showDependsOn && (
              <div
                style={{
                  marginTop: 8,
                  padding: 10,
                  borderRadius: 8,
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-surface)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  maxHeight: 140,
                  overflowY: "auto",
                }}
              >
                {existingTasks.filter(
                  (t) =>
                    !t.archived_at &&
                    (!repoPath.trim() || t.repo_path === repoPath.trim()),
                ).length === 0 ? (
                  <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                    No tasks in this repository to depend on yet.
                  </span>
                ) : (
                  existingTasks
                    .filter(
                      (t) =>
                        !t.archived_at &&
                        (!repoPath.trim() || t.repo_path === repoPath.trim()),
                    )
                    .map((t) => {
                      const checked = dependsOn.includes(t.id);
                      return (
                        <label
                          key={t.id}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            fontSize: 12,
                            cursor: "pointer",
                          }}
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={(e) => {
                              setDependsOn((prev) =>
                                e.target.checked
                                  ? [...prev, t.id]
                                  : prev.filter((id) => id !== t.id),
                              );
                            }}
                          />
                          <span style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {t.title}
                          </span>
                          <span className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                            {t.state}
                          </span>
                        </label>
                      );
                    })
                )}
              </div>
            )}
          </div>
        </div>

        {/* Footer Controls */}
        <div
          style={{
            padding: "12px 22px",
            borderTop: "1px solid var(--border-subtle)",
            background: "var(--bg-sidebar)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            flexWrap: "wrap",
          }}
        >
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <select
              value={role}
              onChange={(e) => setRole(e.target.value as AgentRole)}
              title="Agent Role"
              style={{
                background: "var(--bg-surface)",
                border: "1px solid var(--border-default)",
                borderRadius: 6,
                padding: "5px 9px",
                fontSize: 12,
              }}
            >
              <option value="coder">Role: Coder</option>
              <option value="planner">Role: Planner</option>
              <option value="architect">Role: Architect</option>
              <option value="debugger">Role: Debugger</option>
              <option value="reviewer">Role: Reviewer</option>
              <option value="tester">Role: Tester</option>
              <option value="researcher">Role: Researcher</option>
              <option value="integrator">Role: Integrator</option>
            </select>

            <select
              value={effort}
              onChange={(e) => setEffort(e.target.value as EffortLevel)}
              title="Effort Level"
              style={{
                background: "var(--bg-surface)",
                border: "1px solid var(--border-default)",
                borderRadius: 6,
                padding: "5px 9px",
                fontSize: 12,
              }}
            >
              <option value="low">Effort: Low</option>
              <option value="medium">Effort: Medium</option>
              <option value="high">Effort: High</option>
            </select>

            <select
              value={complexity}
              onChange={(e) => setComplexity(e.target.value as TaskComplexity)}
              title="Task Complexity"
              style={{
                background: "var(--bg-surface)",
                border: "1px solid var(--border-default)",
                borderRadius: 6,
                padding: "5px 9px",
                fontSize: 12,
              }}
            >
              <option value="low">Complexity: Low</option>
              <option value="medium">Complexity: Medium</option>
              <option value="high">Complexity: High</option>
            </select>

            <select
              value={routingPolicy}
              onChange={(e) => setRoutingPolicy(e.target.value as RoutingPolicy)}
              title="Routing Policy"
              style={{
                background: "var(--bg-surface)",
                border: "1px solid var(--border-default)",
                borderRadius: 6,
                padding: "5px 9px",
                fontSize: 12,
              }}
            >
              <option value="balanced">Policy: Balanced</option>
              <option value="prefer_claude">Policy: Prefer Claude</option>
              <option value="prefer_antigravity">Policy: Prefer Antigravity</option>
              <option value="best_available">Policy: Best Available</option>
              <option value="lowest_estimated_cost">Policy: Lowest Cost</option>
              <option value="failover_only">Policy: Failover Only</option>
            </select>
          </div>

          <div style={{ display: "flex", gap: 8 }}>
            <button className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              className="btn btn-primary"
              disabled={submitting || !title.trim() || !repoPath.trim()}
              onClick={handleSubmit}
              style={{ padding: "7px 16px" }}
            >
              {submitting ? "Starting…" : "Create & Run (⌘Enter)"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
