import { useEffect, useState } from "react";
import { RefreshCw, Search, X } from "lucide-react";
import { api } from "../api/client";
import type { ExecutionRecord, ProviderHealthRecord } from "../types/steadloop";
import { relativeTime } from "./TaskList";

interface ProvidersModalProps {
  open: boolean;
  providers: ProviderHealthRecord[];
  onClose: () => void;
  onRefresh: () => void;
  onError: (msg: string) => void;
}

export function ProvidersModal({
  open,
  providers,
  onClose,
  onRefresh,
  onError,
}: ProvidersModalProps) {
  const [executions, setExecutions] = useState<ExecutionRecord[]>([]);
  const [search, setSearch] = useState("");
  const [busyProvider, setBusyProvider] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    api
      .listExecutions()
      .then(setExecutions)
      .catch((e) => onError(String(e)));
  }, [open]);

  if (!open) return null;

  const toggleProvider = async (p: ProviderHealthRecord) => {
    setBusyProvider(p.provider);
    try {
      if (p.manually_disabled) {
        await api.enableProvider(p.provider);
      } else {
        await api.disableProvider(p.provider);
      }
      onRefresh();
    } catch (e) {
      onError(String(e));
    } finally {
      setBusyProvider(null);
    }
  };

  const resetHealth = async (p: ProviderHealthRecord) => {
    setBusyProvider(p.provider);
    try {
      await api.resetProviderHealth(p.provider);
      onRefresh();
    } catch (e) {
      onError(String(e));
    } finally {
      setBusyProvider(null);
    }
  };

  const filteredExecs = executions.filter((ex) => {
    if (!search.trim()) return true;
    const q = search.toLowerCase();
    return (
      ex.task_id.toLowerCase().includes(q) ||
      ex.provider.toLowerCase().includes(q) ||
      ex.model.toLowerCase().includes(q) ||
      ex.status.toLowerCase().includes(q)
    );
  });

  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal-card"
        style={{ width: "min(860px, 94vw)", padding: 0 }}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "16px 22px",
            borderBottom: "1px solid var(--border-subtle)",
          }}
        >
          <div style={{ fontSize: 15, fontWeight: 700 }}>
            Providers &amp; Execution History
          </div>
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <button className="btn" onClick={onRefresh}>
              <RefreshCw size={12} />
              Refresh Health
            </button>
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
        </div>

        <div
          style={{
            padding: "18px 22px",
            overflowY: "auto",
            display: "flex",
            flexDirection: "column",
            gap: 20,
          }}
        >
          {/* Provider Cards */}
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
              gap: 12,
            }}
          >
            {providers.map((p) => (
              <div
                key={p.provider}
                style={{
                  background: "var(--bg-surface)",
                  border: "1px solid var(--border-subtle)",
                  borderRadius: 9,
                  padding: 14,
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                  }}
                >
                  <strong style={{ fontSize: 13.5 }}>{p.provider}</strong>
                  <span
                    className={
                      p.manually_disabled
                        ? "badge badge-neutral"
                        : p.state === "AVAILABLE"
                          ? "badge badge-completed"
                          : p.state === "RATE_LIMITED" || p.state === "DEGRADED"
                            ? "badge badge-blocked"
                            : "badge badge-failed"
                    }
                  >
                    {p.manually_disabled ? "DISABLED" : p.state}
                  </span>
                </div>

                <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                  Installed: {p.installed ? "Yes" : "No"} · Auth:{" "}
                  {p.authenticated ? "Yes" : "No"}
                </div>

                {p.last_error && (
                  <div
                    style={{
                      fontSize: 11,
                      color: "var(--amber)",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                    title={p.last_error}
                  >
                    {p.last_error}
                  </div>
                )}

                <div style={{ display: "flex", gap: 6, marginTop: "auto" }}>
                  <button
                    className="btn"
                    disabled={busyProvider === p.provider}
                    onClick={() => toggleProvider(p)}
                    style={{ flex: 1 }}
                  >
                    {p.manually_disabled ? "Enable Provider" : "Disable Provider"}
                  </button>
                  {(p.state === "AUTH_REQUIRED" || p.state === "UNAVAILABLE") && (
                    <button
                      className="btn btn-primary"
                      disabled={busyProvider === p.provider}
                      onClick={() => resetHealth(p)}
                      title="Re-probe provider auth and health"
                    >
                      Reset Health
                    </button>
                  )}
                </div>
              </div>
            ))}
          </div>

          {/* Execution History */}
          <div>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                marginBottom: 10,
                gap: 12,
              }}
            >
              <span
                style={{
                  fontSize: 11,
                  fontWeight: 700,
                  textTransform: "uppercase",
                  letterSpacing: "0.06em",
                  color: "var(--text-muted)",
                }}
              >
                Execution History ({filteredExecs.length})
              </span>

              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 6,
                  background: "var(--bg-input)",
                  border: "1px solid var(--border-default)",
                  borderRadius: 6,
                  padding: "4px 9px",
                  width: 240,
                }}
              >
                <Search size={12} style={{ color: "var(--text-muted)" }} />
                <input
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="Filter by task, provider, model..."
                  style={{
                    border: "none",
                    background: "transparent",
                    outline: "none",
                    width: "100%",
                    fontSize: 12,
                  }}
                />
              </div>
            </div>

            <div
              style={{
                border: "1px solid var(--border-subtle)",
                borderRadius: 8,
                overflow: "hidden",
              }}
            >
              <table
                style={{
                  width: "100%",
                  borderCollapse: "collapse",
                  fontSize: 12,
                }}
              >
                <thead>
                  <tr
                    style={{
                      background: "var(--bg-surface)",
                      color: "var(--text-muted)",
                      textAlign: "left",
                      fontSize: 11,
                    }}
                  >
                    <th style={{ padding: "8px 10px" }}>Time</th>
                    <th style={{ padding: "8px 10px" }}>Task</th>
                    <th style={{ padding: "8px 10px" }}>Provider</th>
                    <th style={{ padding: "8px 10px" }}>Model</th>
                    <th style={{ padding: "8px 10px" }}>Status</th>
                    <th style={{ padding: "8px 10px" }}>Duration</th>
                    <th style={{ padding: "8px 10px" }}>Files</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredExecs.slice(0, 50).map((ex) => (
                    <tr
                      key={ex.id}
                      style={{ borderTop: "1px solid var(--border-subtle)" }}
                    >
                      <td style={{ padding: "8px 10px", color: "var(--text-muted)" }}>
                        {relativeTime(ex.started_at)}
                      </td>
                      <td className="mono" style={{ padding: "8px 10px", fontSize: 11 }}>
                        {ex.task_id.slice(0, 8)}
                      </td>
                      <td style={{ padding: "8px 10px" }}>{ex.provider}</td>
                      <td className="mono" style={{ padding: "8px 10px", fontSize: 11 }}>
                        {ex.model}
                      </td>
                      <td style={{ padding: "8px 10px" }}>
                        <span
                          className={
                            ex.status === "SUCCEEDED"
                              ? "badge badge-completed"
                              : "badge badge-failed"
                          }
                        >
                          {ex.status}
                        </span>
                      </td>
                      <td style={{ padding: "8px 10px", color: "var(--text-secondary)" }}>
                        {(ex.duration_ms / 1000).toFixed(1)}s
                      </td>
                      <td style={{ padding: "8px 10px", color: "var(--text-secondary)" }}>
                        {ex.changed_files.length}
                      </td>
                    </tr>
                  ))}
                  {filteredExecs.length === 0 && (
                    <tr>
                      <td
                        colSpan={7}
                        style={{
                          padding: 20,
                          textAlign: "center",
                          color: "var(--text-muted)",
                        }}
                      >
                        No executions recorded yet.
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
