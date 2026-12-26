import { Archive, Maximize2, RotateCcw, ZoomIn, ZoomOut } from "lucide-react";
import type { CanvasDensity } from "./layout";

interface CanvasToolbarProps {
  density: CanvasDensity;
  showArchived: boolean;
  onChangeDensity: (d: CanvasDensity) => void;
  onToggleShowArchived: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onFitView: () => void;
  onResetLayout: () => void;
}

export function CanvasToolbar({
  density,
  showArchived,
  onChangeDensity,
  onToggleShowArchived,
  onZoomIn,
  onZoomOut,
  onFitView,
  onResetLayout,
}: CanvasToolbarProps) {
  return (
    <div className="canvas-toolbar" role="toolbar" aria-label="Canvas controls">
      <div
        style={{
          display: "inline-flex",
          padding: 2,
          borderRadius: 7,
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-surface)",
        }}
      >
        <button
          onClick={() => onChangeDensity("default")}
          style={{
            border: "none",
            borderRadius: 5,
            padding: "3px 8px",
            fontSize: 11.5,
            fontWeight: density === "default" ? 600 : 500,
            background:
              density === "default" ? "var(--accent)" : "transparent",
            color:
              density === "default" ? "#ffffff" : "var(--text-secondary)",
          }}
        >
          Default
        </button>
        <button
          onClick={() => onChangeDensity("compact")}
          style={{
            border: "none",
            borderRadius: 5,
            padding: "3px 8px",
            fontSize: 11.5,
            fontWeight: density === "compact" ? 600 : 500,
            background:
              density === "compact" ? "var(--accent)" : "transparent",
            color:
              density === "compact" ? "#ffffff" : "var(--text-secondary)",
          }}
        >
          Compact
        </button>
      </div>

      <button
        onClick={onToggleShowArchived}
        className="btn"
        style={{
          padding: "4px 9px",
          fontSize: 11.5,
          borderColor: showArchived
            ? "var(--accent-text)"
            : "var(--border-default)",
          color: showArchived ? "var(--accent-text)" : "var(--text-secondary)",
        }}
        title="Show archived tasks"
      >
        <Archive size={12} />
        Show Archived
      </button>

      <div
        style={{
          width: 1,
          height: 16,
          background: "var(--border-subtle)",
          margin: "0 2px",
        }}
      />

      <button
        onClick={onZoomOut}
        className="node-icon-btn"
        title="Zoom out"
        aria-label="Zoom out"
      >
        <ZoomOut size={13} />
      </button>
      <button
        onClick={onZoomIn}
        className="node-icon-btn"
        title="Zoom in"
        aria-label="Zoom in"
      >
        <ZoomIn size={13} />
      </button>
      <button
        onClick={onFitView}
        className="node-icon-btn"
        title="Fit view (F)"
        aria-label="Fit view"
      >
        <Maximize2 size={12} />
      </button>
      <button
        onClick={onResetLayout}
        className="node-icon-btn"
        title="Reset layout"
        aria-label="Reset layout"
      >
        <RotateCcw size={12} />
      </button>
    </div>
  );
}
