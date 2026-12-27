import { useState } from "react";
import { Pencil } from "lucide-react";
import type { ProjectRecord } from "../../types/steadloop";

interface ProjectChecksProps {
  project: ProjectRecord;
  onSave: (projectId: string, setup: string, check: string) => void;
}

const inputStyle = {
  width: "100%",
  boxSizing: "border-box",
  padding: "3px 7px",
  fontSize: 11,
  borderRadius: 5,
  border: "1px solid var(--border-default)",
  background: "var(--bg-input)",
  color: "var(--text-primary)",
} as const;

/** The commands that Steadloop runs in the worktree of each of the project's tasks. */
export function ProjectChecks({ project, onSave }: ProjectChecksProps) {
  const [editing, setEditing] = useState(false);
  const [setup, setSetup] = useState("");
  const [check, setCheck] = useState("");

  const startEditing = (e: React.MouseEvent) => {
    e.stopPropagation();
    setSetup(project.setup_command ?? "");
    setCheck(project.check_command ?? "");
    setEditing(true);
  };

  if (editing) {
    return (
      <form
        className="nodrag"
        style={{ display: "flex", flexDirection: "column", gap: 6, fontSize: 11 }}
        onSubmit={(e) => {
          e.preventDefault();
          e.stopPropagation();
          onSave(project.id, setup.trim(), check.trim());
          setEditing(false);
        }}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            setEditing(false);
          }
        }}
      >
        <label>
          Setup, before an agent starts
          <input
            type="text"
            autoFocus
            value={setup}
            onChange={(e) => setSetup(e.target.value)}
            placeholder="e.g. npm ci"
            style={inputStyle}
          />
        </label>
        <label>
          Check, must pass before review
          <input
            type="text"
            value={check}
            onChange={(e) => setCheck(e.target.value)}
            placeholder="e.g. npm test"
            style={inputStyle}
          />
        </label>
        <button
          type="submit"
          className="btn btn-primary"
          style={{ padding: "3px 8px", fontSize: 11, alignSelf: "flex-end" }}
        >
          Save
        </button>
      </form>
    );
  }

  if (!project.setup_command && !project.check_command) {
    return (
      <button
        className="nodrag"
        onClick={startEditing}
        style={{
          border: "none",
          background: "transparent",
          padding: 0,
          fontSize: 11,
          color: "var(--text-muted)",
          textAlign: "left",
        }}
      >
        + Set check command
      </button>
    );
  }

  return (
    <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11.5 }}>
      <span
        className="mono"
        style={{
          color: "var(--text-secondary)",
          overflow: "hidden",
          textOverflow: "ellipsis",
          whiteSpace: "nowrap",
          flex: 1,
        }}
        title={`Setup: ${project.setup_command ?? "not set"}\nCheck: ${project.check_command ?? "not set"}`}
      >
        {project.check_command
          ? `Check: ${project.check_command}`
          : `Setup: ${project.setup_command}`}
      </span>
      <button
        className="node-icon-btn nodrag"
        title="Edit setup and check commands"
        onClick={startEditing}
      >
        <Pencil size={10} />
      </button>
    </div>
  );
}
