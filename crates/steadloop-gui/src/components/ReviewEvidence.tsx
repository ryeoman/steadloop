import { useState } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  CircleDashed,
  MessageSquareQuote,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import type {
  CheckOutcome,
  CriterionProgress,
  TaskDetailResponse,
  TestRun,
} from "../types/steadloop";

const CHECK_LABELS: Record<CheckOutcome, string> = {
  passed: "Passed",
  failed: "Failed",
  timed_out: "Timed out",
  could_not_run: "Could not run",
};

const TEST_LABELS: Record<TestRun["outcome"], string> = {
  passed: "Tests passed",
  failed: "Tests failed",
  unknown: "Test result unknown",
};

export function criterionLabel(c: CriterionProgress): string {
  if (c.state === "met") return "Reported met";
  return c.state === "not_met" ? "Reported not met" : "Not reported";
}

const columnStyle = {
  flex: "1 1 260px",
  minWidth: 0,
  padding: "10px 12px",
  borderRadius: 8,
  background: "var(--bg-surface)",
  border: "1px solid var(--border-subtle)",
  fontSize: 12,
  display: "flex",
  flexDirection: "column",
  gap: 6,
} as const;

const headingStyle = {
  display: "flex",
  alignItems: "center",
  gap: 6,
  fontWeight: 700,
} as const;

const lineStyle = { overflowWrap: "anywhere" } as const;

// Failures are summed up at the end of the output.
function scrollToEnd(el: HTMLElement | null) {
  if (el) el.scrollTop = el.scrollHeight;
}

/** What Steadloop saw for itself, next to what the agent only said. */
export function ReviewEvidence({ detail }: { detail: TaskDetailResponse }) {
  const [showOutput, setShowOutput] = useState(false);
  const check = detail.check ?? null;
  const tests = detail.progress?.last_test_results ?? [];
  const criteria = detail.progress?.criteria ?? [];

  return (
    <div style={{ display: "flex", flexWrap: "wrap", gap: 10, marginTop: 10 }}>
      <section style={columnStyle}>
        <div style={headingStyle}>
          <ShieldCheck size={14} style={{ color: "var(--accent-text)" }} />
          Checked by Steadloop
        </div>
        {check ? (
          <>
            <div style={{ display: "flex", gap: 6, alignItems: "flex-start" }}>
              {check.outcome === "passed" ? (
                <CheckCircle2
                  size={13}
                  style={{ color: "var(--green)", flexShrink: 0, marginTop: 2 }}
                />
              ) : (
                <XCircle
                  size={13}
                  style={{ color: "var(--red)", flexShrink: 0, marginTop: 2 }}
                />
              )}
              <span style={lineStyle}>
                <strong>{CHECK_LABELS[check.outcome]}:</strong>{" "}
                <span className="mono">{check.command}</span> ({check.summary})
              </span>
            </div>
            {check.output && (
              <button
                onClick={() => setShowOutput((v) => !v)}
                aria-expanded={showOutput}
                style={{
                  alignSelf: "flex-start",
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 4,
                  padding: 0,
                  border: "none",
                  background: "transparent",
                  color: "var(--text-secondary)",
                  fontSize: 11.5,
                }}
              >
                {showOutput ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                {showOutput ? "Hide output" : "Show output"}
              </button>
            )}
            {showOutput && (
              <pre
                ref={scrollToEnd}
                className="mono"
                style={{
                  margin: 0,
                  padding: 8,
                  maxHeight: 220,
                  overflow: "auto",
                  borderRadius: 6,
                  background: "var(--bg-code)",
                  color: "#cbd5e1",
                  fontSize: 11,
                  whiteSpace: "pre-wrap",
                  overflowWrap: "anywhere",
                }}
              >
                {check.output}
              </pre>
            )}
          </>
        ) : (
          <div
            style={{ display: "flex", gap: 6, color: "var(--text-secondary)" }}
          >
            <CircleDashed size={13} style={{ flexShrink: 0, marginTop: 2 }} />
            <span style={lineStyle}>
              {detail.check_command ? (
                <>
                  Not run for this work:{" "}
                  <span className="mono">{detail.check_command}</span>
                </>
              ) : (
                "Nothing. Set a check command on the project to have Steadloop test the work itself."
              )}
            </span>
          </div>
        )}
      </section>

      <section style={columnStyle}>
        <div style={headingStyle}>
          <MessageSquareQuote size={14} style={{ color: "var(--text-secondary)" }} />
          Claimed by the agent
        </div>
        {tests.map((run) => (
          <div key={run.command} style={lineStyle}>
            <strong>{TEST_LABELS[run.outcome]}:</strong>{" "}
            <span className="mono">{run.command}</span> ({run.summary})
            {run.edited_since && " · files edited since"}
          </div>
        ))}
        {criteria.map((c, idx) => (
          <div key={idx} style={lineStyle}>
            <strong>{criterionLabel(c)}:</strong> {c.criterion}
            {c.note && ` (${c.note})`}
          </div>
        ))}
        {tests.length === 0 && criteria.length === 0 && (
          <span style={{ color: "var(--text-secondary)" }}>
            No test runs or acceptance criteria reported.
          </span>
        )}
      </section>
    </div>
  );
}
