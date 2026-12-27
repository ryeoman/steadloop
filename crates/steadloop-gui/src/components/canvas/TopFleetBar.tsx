import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  LayoutGrid,
  List,
  PanelLeft,
  RefreshCw,
} from "lucide-react";
import type {
  LiveSessionSnapshot,
  ProviderHealthRecord,
  StreamMode,
  StreamStateSnapshot,
  TaskRecord,
} from "../../types/steadloop";

export type ViewMode = "canvas" | "list";

interface TopFleetBarProps {
  daemonOnline: boolean;
  daemonChecking: boolean;
  streamState: StreamStateSnapshot;
  tasks: TaskRecord[];
  providers: ProviderHealthRecord[];
  activeSessions: Record<string, LiveSessionSnapshot>;
  viewMode: ViewMode;
  sidebarCollapsed: boolean;
  onToggleSidebar: () => void;
  onChangeViewMode: (mode: ViewMode) => void;
  onTriageNext: () => void;
  onReconnectDaemon: () => void;
  onOpenProviders: () => void;
}

function providerDot(p: ProviderHealthRecord): string {
  if (p.manually_disabled) return "var(--text-muted)";
  if (p.state === "AVAILABLE") return "var(--green)";
  if (p.state === "RATE_LIMITED" || p.state === "DEGRADED") return "var(--amber)";
  return "var(--red)";
}

function formatCooldown(iso: string | null, nowMs: number): string | null {
  if (!iso) return null;
  const diff = new Date(iso).getTime() - nowMs;
  if (diff <= 0) return null;
  const secs = Math.ceil(diff / 1000);
  const mins = Math.floor(secs / 60);
  const hours = Math.floor(mins / 60);
  if (hours >= 24) return `${Math.floor(hours / 24)}d ${hours % 24}h`;
  if (hours > 0) return `${hours}h ${mins % 60}m`;
  return mins > 0 ? `${mins}m ${secs % 60}s` : `${secs}s`;
}

function transportLabel(mode: StreamMode, daemonOnline: boolean): {
  label: string;
  color: string;
} {
  if (!daemonOnline && mode === "offline") {
    return { label: "Offline", color: "var(--red)" };
  }
  switch (mode) {
    case "live":
      return { label: "Live", color: "var(--green)" };
    case "polling_fallback":
      return { label: "Polling", color: "var(--amber)" };
    case "reconnecting":
    case "connecting":
      return { label: "Reconnecting", color: "var(--amber)" };
    case "offline":
      return { label: "Offline", color: "var(--red)" };
  }
}

export function TopFleetBar({
  daemonOnline,
  daemonChecking,
  streamState,
  tasks,
  providers,
  activeSessions,
  viewMode,
  sidebarCollapsed,
  onToggleSidebar,
  onChangeViewMode,
  onTriageNext,
  onReconnectDaemon,
  onOpenProviders,
}: TopFleetBarProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());

  const enabledProviders = useMemo(
    () => providers.filter((p) => !p.manually_disabled),
    [providers],
  );

  const hasActiveCooldown = useMemo(() => {
    const now = Date.now();
    return enabledProviders.some(
      (p) => p.cooldown_until && new Date(p.cooldown_until).getTime() > now,
    );
  }, [enabledProviders]);

  useEffect(() => {
    if (!hasActiveCooldown) return;
    setNowMs(Date.now());
    const timer = setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => clearInterval(timer);
  }, [hasActiveCooldown]);

  const nonArchived = useMemo(
    () => tasks.filter((t) => !t.archived_at),
    [tasks],
  );

  const runningCount = useMemo(
    () => nonArchived.filter((t) => t.state === "RUNNING").length,
    [nonArchived],
  );
  const queuedCount = useMemo(
    () =>
      nonArchived.filter((t) =>
        [
          "PENDING",
          "PLANNING",
          "ASSIGNED",
          "CHECKPOINTING",
          "HANDOFF",
        ].includes(t.state),
      ).length,
    [nonArchived],
  );
  const waitingCount = useMemo(
    () =>
      nonArchived.filter(
        (t) =>
          t.state === "BLOCKED" &&
          (t.blocked_reason === "cooldown_waiting" ||
            t.blocked_reason === "no_available_provider"),
      ).length,
    [nonArchived],
  );
  const needsYouCount = useMemo(
    () =>
      nonArchived.filter(
        (t) =>
          t.state === "REVIEW_REQUIRED" ||
          (t.state === "BLOCKED" &&
            t.blocked_reason !== "cooldown_waiting" &&
            t.blocked_reason !== "no_available_provider"),
      ).length,
    [nonArchived],
  );
  const failedCount = useMemo(
    () => nonArchived.filter((t) => t.state === "FAILED").length,
    [nonArchived],
  );

  const activeByProvider = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const s of Object.values(activeSessions)) {
      counts[s.provider] = (counts[s.provider] ?? 0) + 1;
    }
    return counts;
  }, [activeSessions]);

  const allProvidersPaused =
    enabledProviders.length > 0 &&
    enabledProviders.every(
      (p) => p.state !== "AVAILABLE" && p.state !== "DEGRADED",
    );

  const earliestCooldown = useMemo(() => {
    const future = enabledProviders
      .map((p) => p.cooldown_until)
      .filter((c): c is string => Boolean(c))
      .map((c) => new Date(c).getTime())
      .filter((t) => t > nowMs)
      .sort((a, b) => a - b);
    if (!future.length) return null;
    return formatCooldown(new Date(future[0]).toISOString(), nowMs);
  }, [enabledProviders, nowMs]);

  const transport = transportLabel(streamState.mode, daemonOnline);

  return (
    <>
      <header className="fleet-bar">
        <div className="fleet-group">
          <button
            onClick={onToggleSidebar}
            className="btn"
            style={{ padding: "4px 8px", fontSize: 12 }}
            title={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
          >
            <PanelLeft size={14} />
          </button>

          <button
            onClick={onReconnectDaemon}
            className="fleet-stat-pill"
            title={
              streamState.last_error
                ? `${transport.label}: ${streamState.last_error}`
                : daemonOnline
                  ? `Stream: ${transport.label} (click to reconnect)`
                  : "Click to start daemon"
            }
          >
            {daemonChecking || streamState.mode === "reconnecting" ? (
              <RefreshCw size={11} className="pulse-dot" />
            ) : (
              <span
                style={{
                  width: 7,
                  height: 7,
                  borderRadius: "50%",
                  background: transport.color,
                }}
              />
            )}
            <span>{daemonChecking ? "Starting" : transport.label}</span>
          </button>

          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: 6,
              overflowX: "auto",
            }}
          >
            <span className="fleet-stat-pill">
              <strong style={{ color: "var(--accent-text)" }}>
                {runningCount}
              </strong>{" "}
              running
            </span>
            <span className="fleet-stat-pill">
              <strong>{queuedCount}</strong> queued/handoff
            </span>
            {waitingCount > 0 && (
              <span
                className="fleet-stat-pill"
                title="Tasks waiting for provider cooldown or availability (auto-resumable)"
              >
                <strong style={{ color: "var(--amber)" }}>
                  {waitingCount}
                </strong>{" "}
                Waiting ({waitingCount})
              </span>
            )}
            <span className="fleet-stat-pill">
              <strong style={{ color: "var(--amber)" }}>
                {needsYouCount}
              </strong>{" "}
              need you
            </span>
            <span className="fleet-stat-pill">
              <strong style={{ color: "var(--red)" }}>{failedCount}</strong>{" "}
              failed
            </span>
          </div>

          <button
            onClick={onTriageNext}
            disabled={needsYouCount === 0}
            className={needsYouCount > 0 ? "btn btn-primary" : "btn"}
            style={{
              padding: "4px 10px",
              fontSize: 12,
              opacity: needsYouCount === 0 ? 0.55 : 1,
            }}
            title="Jump to next task needing review or unblock (T)"
          >
            Triage ({needsYouCount})
            <span className="mono" style={{ opacity: 0.75, fontSize: 10.5 }}>
              T
            </span>
          </button>
        </div>

        <div className="fleet-group">
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            {providers.map((p) => {
              const cd = formatCooldown(p.cooldown_until, nowMs);
              const active = activeByProvider[p.provider] ?? 0;
              return (
                <button
                  key={p.provider}
                  onClick={onOpenProviders}
                  className="fleet-stat-pill"
                  style={{
                    opacity: p.manually_disabled ? 0.55 : 1,
                  }}
                  title={`Provider ${p.provider}: ${p.state}`}
                >
                  <span
                    style={{
                      width: 6,
                      height: 6,
                      borderRadius: "50%",
                      background: providerDot(p),
                    }}
                  />
                  <span className="mono">{p.provider}</span>
                  <span style={{ color: "var(--text-muted)" }}>
                    {p.manually_disabled
                      ? "disabled"
                      : cd
                        ? cd
                        : active > 0
                          ? `${active} active`
                          : "ready"}
                  </span>
                </button>
              );
            })}
          </div>

          <div
            style={{
              display: "inline-flex",
              padding: 2,
              borderRadius: 7,
              border: "1px solid var(--border-default)",
              background: "var(--bg-panel)",
            }}
            role="group"
            aria-label="Workspace view mode"
          >
            <button
              onClick={() => onChangeViewMode("canvas")}
              style={{
                border: "none",
                borderRadius: 5,
                padding: "3px 8px",
                fontSize: 11.5,
                display: "inline-flex",
                alignItems: "center",
                gap: 4,
                fontWeight: viewMode === "canvas" ? 600 : 500,
                background:
                  viewMode === "canvas" ? "var(--accent)" : "transparent",
                color:
                  viewMode === "canvas" ? "var(--accent-fg)" : "var(--text-secondary)",
              }}
            >
              <LayoutGrid size={12} />
              Canvas
            </button>
            <button
              onClick={() => onChangeViewMode("list")}
              style={{
                border: "none",
                borderRadius: 5,
                padding: "3px 8px",
                fontSize: 11.5,
                display: "inline-flex",
                alignItems: "center",
                gap: 4,
                fontWeight: viewMode === "list" ? 600 : 500,
                background:
                  viewMode === "list" ? "var(--accent)" : "transparent",
                color:
                  viewMode === "list" ? "var(--accent-fg)" : "var(--text-secondary)",
              }}
            >
              <List size={12} />
              List
            </button>
          </div>
        </div>
      </header>

      {allProvidersPaused && (queuedCount > 0 || runningCount > 0 || needsYouCount > 0) && (
        <div className="continuity-paused-banner">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <AlertTriangle size={14} style={{ color: "var(--amber)" }} />
            <strong>Continuity Paused:</strong>
            <span>
              All enabled providers are in cooldown or require authentication.
              Queued tasks, checkpoints, and worktrees are safely preserved.
            </span>
            {earliestCooldown && (
              <span className="mono" style={{ color: "var(--text-secondary)" }}>
                Next cooldown: {earliestCooldown}
              </span>
            )}
          </div>
          <button
            className="btn"
            style={{ padding: "3px 9px", fontSize: 11.5 }}
            onClick={onOpenProviders}
          >
            Inspect Providers
          </button>
        </div>
      )}
    </>
  );
}
