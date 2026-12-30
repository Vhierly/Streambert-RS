import { useEffect, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/ipc";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";

interface TokenSetupModalProps {
  open: boolean;
  onSaveToken: (token: string) => Promise<void>;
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

  function handleClose() {
    if (saving) {
      return;
    }
    setToken("");
    setError(null);
    onClose();
  }

  async function handleSubmit(event: FormEvent) {
    event.preventDefault();
    const trimmed = token.trim();
    if (!trimmed) {
      setError("Enter a TMDB read access token to continue.");
      return;
    }

    setSaving(true);
    setError(null);
    try {
      await api.testTmdbToken(trimmed);
      await onSaveToken(trimmed);
      setToken("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => (!nextOpen ? handleClose() : undefined)}>
      <DialogContent
        className="max-w-lg"
        aria-label="Configure TMDB token"
        onEscapeKeyDown={(event) => {
          if (saving) {
            event.preventDefault();
          }
        }}
      >
        <div className="flex flex-col gap-1.5">
          <DialogTitle>Connect TMDB metadata</DialogTitle>
          <DialogDescription>
            Paste your TMDB API read access token. It is encrypted inside your operating system
            keychain and never leaves this device.
          </DialogDescription>
        </div>

        <form onSubmit={handleSubmit} className="mt-5 flex flex-col gap-4">
          <label className="flex flex-col gap-2 text-[13px] font-medium text-ink">
            <span>TMDB read access token</span>
            <input
              type="password"
              autoComplete="off"
              spellCheck={false}
              aria-label="TMDB Read Access Token"
              placeholder="Paste token from TMDB account settings"
              value={token}
              onChange={(e) => setToken(e.target.value)}
              disabled={saving}
              className="h-10 rounded-[4px] border border-white/10 bg-elevated px-3.5 text-[15px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
            />
          </label>

          {error ? (
            <div
              role="alert"
              className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
            >
              {error}
            </div>
          ) : null}

          <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => {
                setToken("");
                setError(null);
                onEnableDemoPreview();
              }}
              disabled={saving}
            >
              Preview demo catalog
            </Button>

            <div className="flex items-center gap-2">
              <Button type="button" variant="ghost" onClick={handleClose} disabled={saving}>
                Cancel
              </Button>
              <Button type="submit" variant="primary" disabled={saving}>
                {saving ? "Validating..." : "Save token"}
              </Button>
            </div>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
