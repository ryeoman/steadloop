import { Download, RefreshCw, Sparkles, X } from "lucide-react";
import { api } from "../api/client";
import type { UpdateInfo } from "../types/steadloop";

interface UpdateModalProps {
  open: boolean;
  updateInfo: UpdateInfo | null;
  checking: boolean;
  onClose: () => void;
  onCheckAgain: () => void;
  onDismissVersion: (version: string) => void;
  onError: (msg: string) => void;
}

export function UpdateModal({
  open,
  updateInfo,
  checking,
  onClose,
  onCheckAgain,
  onDismissVersion,
  onError,
}: UpdateModalProps) {
  if (!open) return null;

  const downloadUrl =
    updateInfo?.gui_download_url ?? updateInfo?.release_url ?? null;

  const handleDownload = async () => {
    if (!downloadUrl) return;
    try {
      await api.openExternalUrl(downloadUrl);
    } catch (e) {
      onError(String(e));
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
        style={{ width: "min(540px, 92vw)", padding: 0 }}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "16px 20px",
            borderBottom: "1px solid var(--border-subtle)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 15, fontWeight: 700 }}>
            <Sparkles size={15} style={{ color: "var(--accent-text)" }} />
            Steadloop Updates
          </div>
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

        <div
          style={{
            padding: "18px 20px",
            display: "flex",
            flexDirection: "column",
            gap: 14,
          }}
        >
          {!updateInfo ? (
            <div style={{ fontSize: 13, color: "var(--text-secondary)" }}>
              Checking for updates…
            </div>
          ) : (
            <>
              <div
                style={{
                  background: "var(--bg-surface)",
                  border: "1px solid var(--border-subtle)",
                  borderRadius: 8,
                  padding: "12px 14px",
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                  <span style={{ fontSize: 13, fontWeight: 600 }}>
                    {updateInfo.update_available
                      ? `Update available: v${updateInfo.current_version} → v${updateInfo.latest_version}`
                      : updateInfo.state === "up_to_date"
                        ? `You're up to date (v${updateInfo.current_version})`
                        : updateInfo.state === "disabled"
                          ? "Update checks are disabled"
                          : "Could not check for updates"}
                  </span>
                  {updateInfo.published_at && (
                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {new Date(updateInfo.published_at).toLocaleDateString()}
                    </span>
                  )}
                </div>

                <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                  {updateInfo.upgrade_hint}
                </div>

                {updateInfo.error && (
                  <div style={{ fontSize: 11.5, color: "var(--amber)" }}>
                    {updateInfo.error}
                  </div>
                )}
              </div>

              {updateInfo.release_notes && (
                <div>
                  <div
                    style={{
                      fontSize: 11,
                      fontWeight: 700,
                      textTransform: "uppercase",
                      letterSpacing: "0.05em",
                      color: "var(--text-muted)",
                      marginBottom: 6,
                    }}
                  >
                    Release Notes
                  </div>
                  <pre
                    className="mono"
                    style={{
                      margin: 0,
                      maxHeight: 220,
                      overflowY: "auto",
                      background: "var(--bg-code)",
                      border: "1px solid var(--border-subtle)",
                      borderRadius: 8,
                      padding: 12,
                      fontSize: 11.5,
                      lineHeight: 1.5,
                      whiteSpace: "pre-wrap",
                      wordBreak: "break-word",
                      color: "#cbd5e1",
                    }}
                  >
                    {updateInfo.release_notes}
                  </pre>
                </div>
              )}
            </>
          )}

          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              paddingTop: 4,
            }}
          >
            <button
              className="btn"
              disabled={checking}
              onClick={onCheckAgain}
            >
              <RefreshCw size={12} className={checking ? "spin" : undefined} />
              {checking ? "Checking…" : "Check Again"}
            </button>

            <div style={{ display: "flex", gap: 8 }}>
              {updateInfo?.update_available && updateInfo.latest_version && (
                <button
                  className="btn"
                  onClick={() => {
                    onDismissVersion(updateInfo.latest_version!);
                    onClose();
                  }}
                >
                  Dismiss
                </button>
              )}
              {downloadUrl && updateInfo?.update_available && (
                <button className="btn btn-primary" onClick={handleDownload}>
                  <Download size={12} />
                  Download Update
                </button>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
