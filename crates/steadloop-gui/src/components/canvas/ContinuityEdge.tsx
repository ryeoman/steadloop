import { memo } from "react";
import {
  BaseEdge,
  EdgeLabelRenderer,
  getBezierPath,
  type EdgeProps,
} from "@xyflow/react";
import type { ContinuityEdgeData } from "./layout";

function edgeStroke(state: ContinuityEdgeData["state"]): {
  color: string;
  className: string;
  dasharray?: string;
} {
  switch (state) {
    case "RUNNING":
      return { color: "var(--accent-text)", className: "continuity-edge-running" };
    case "CHECKPOINTING":
    case "HANDOFF":
      return { color: "var(--purple)", className: "continuity-edge-handoff" };
    case "REVIEW_REQUIRED":
      return { color: "var(--amber)", className: "" };
    case "COMPLETED":
      return { color: "var(--green)", className: "" };
    case "BLOCKED":
      return { color: "var(--amber)", className: "", dasharray: "5 5" };
    case "FAILED":
      return { color: "var(--red)", className: "", dasharray: "5 5" };
    default:
      return { color: "var(--border-strong)", className: "" };
  }
}

export const ContinuityEdge = memo(function ContinuityEdge({
  id,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  targetPosition,
  data,
}: EdgeProps) {
  const d = data as ContinuityEdgeData;
  const [edgePath, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
  });

  const { color, className, dasharray } = edgeStroke(d.state);
  const showHandoffLabel =
    d.state === "HANDOFF" || d.state === "CHECKPOINTING";

  return (
    <>
      <BaseEdge
        id={id}
        path={edgePath}
        className={className}
        style={{
          stroke: color,
          strokeWidth: 1.8,
          strokeDasharray: dasharray,
          opacity: d.dimmed ? 0.2 : 0.88,
        }}
      />
      {showHandoffLabel && (
        <EdgeLabelRenderer>
          <div
            style={{
              position: "absolute",
              transform: `translate(-50%, -50%) translate(${labelX}px,${labelY}px)`,
              pointerEvents: "none",
              padding: "2px 8px",
              borderRadius: 999,
              border: "1px solid var(--purple)",
              background: "var(--bg-panel)",
              color: "var(--purple)",
              fontSize: 10.5,
              fontFamily: "var(--font-mono)",
              fontWeight: 600,
              opacity: d.dimmed ? 0.25 : 1,
            }}
          >
            handoff #{Math.max(1, d.handoffCount)}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
});
