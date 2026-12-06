import { useEffect, useState, type FormEvent } from "react";

export interface TokenSetupModalProps {
  open: boolean;
  onSaveToken: (token: string) => Promise<void> | void;
  onEnableDemoPreview: () => void;
  onClose: () => void;
}

export function TokenSetupModal({
  open,
  onSaveToken,
  onEnableDemoPreview,
  onClose,
}: TokenSetupModalProps) {
  const [token, setToken] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setToken("");
      setError(null);
    }
  }, [open]);

  if (!open) {
    return null;
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const trimmed = token.trim();
    if (!trimmed) {
      setError("Please enter a TMDB Read Access Token.");
      return;
    }

    setSaving(true);
    setError(null);
    try {
      await onSaveToken(trimmed);
      setToken("");
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Failed to save TMDB token.",
      );
    } finally {
      setSaving(false);
    }
  }

  function handleClose() {
    setToken("");
    setError(null);
    onClose();
  }

  function handleDemoPreview() {
    setToken("");
    setError(null);
    onEnableDemoPreview();
  }

  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget && !saving) {
          handleClose();
        }
      }}
    >
      <div
        className="modal-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="token-setup-title"
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
          }}
        >
          <h2 id="token-setup-title" style={{ margin: 0, fontSize: "1.25rem" }}>
            Connect TMDB Catalog
          </h2>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={handleClose}
            disabled={saving}
            aria-label="Close"
          >
            ✕
          </button>
        </div>

        <p style={{ margin: 0, color: "var(--text-muted)", fontSize: "0.9rem" }}>
          Enter your TMDB v4 Read Access Token to unlock live movies, series,
          anime metadata, and watch providers. Your token stays local and is
          never echoed back.
        </p>

        <form
          onSubmit={handleSubmit}
          style={{ display: "flex", flexDirection: "column", gap: "14px" }}
        >
          <label
            style={{
              display: "flex",
              flexDirection: "column",
              gap: "6px",
              fontSize: "0.85rem",
              fontWeight: 600,
            }}
          >
            <span>TMDB Read Access Token</span>
            <input
              type="password"
              className="input"
              aria-label="TMDB Read Access Token"
              placeholder="Paste your TMDB Read Access Token..."
              autoComplete="off"
              value={token}
              onChange={(e) => setToken(e.target.value)}
              disabled={saving}
            />
          </label>

          {error ? (
            <div
              role="alert"
              style={{
                color: "#ff6b73",
                fontSize: "0.85rem",
                backgroundColor: "rgba(229, 9, 20, 0.12)",
                border: "1px solid rgba(229, 9, 20, 0.35)",
                borderRadius: "var(--radius-md)",
                padding: "8px 12px",
              }}
            >
              {error}
            </div>
          ) : null}

          <div
            style={{
              display: "flex",
              flexWrap: "wrap",
              justifyContent: "space-between",
              gap: "10px",
              marginTop: "4px",
            }}
          >
            <button
              type="button"
              className="btn"
              onClick={handleDemoPreview}
              disabled={saving}
            >
              Preview Demo Catalog
            </button>
            <div style={{ display: "flex", gap: "8px" }}>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={handleClose}
                disabled={saving}
              >
                Later
              </button>
              <button type="submit" className="btn btn-primary" disabled={saving}>
                {saving ? "Saving..." : "Save Token"}
              </button>
            </div>
          </div>
        </form>
      </div>
    </div>
  );
}
