import { useState, type RefObject } from "react";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/ipc";
import type { BootstrapStatus } from "@/types/catalog";
import { controlClass, LANGUAGE_OPTIONS } from "./shared";

interface GeneralSectionProps {
  sectionRef: RefObject<HTMLElement>;
  bootstrap: BootstrapStatus | null;
  onBootstrapUpdated: (next: BootstrapStatus) => void;
  onOpenTokenModal: () => void;
}

export function GeneralSection({
  sectionRef,
  bootstrap,
  onBootstrapUpdated,
  onOpenTokenModal,
}: GeneralSectionProps) {
  const [tokenBusy, setTokenBusy] = useState(false);
  const [tokenTestBusy, setTokenTestBusy] = useState(false);
  const [tokenTestStatus, setTokenTestStatus] = useState<string | null>(null);
  const [languageBusy, setLanguageBusy] = useState(false);
  const [generalError, setGeneralError] = useState<string | null>(null);

  async function handleClearToken() {
    setTokenBusy(true);
    setGeneralError(null);
    setTokenTestStatus(null);
    try {
      const updated = await api.clearTmdbToken();
      onBootstrapUpdated(updated);
    } catch (err) {
      setGeneralError(err instanceof Error ? err.message : String(err));
    } finally {
      setTokenBusy(false);
    }
  }

  async function handleTestToken() {
    setTokenTestBusy(true);
    setGeneralError(null);
    setTokenTestStatus(null);
    try {
      await api.testTmdbToken();
      setTokenTestStatus("TMDB token is valid and authenticated.");
    } catch (err) {
      setGeneralError(err instanceof Error ? err.message : String(err));
    } finally {
      setTokenTestBusy(false);
    }
  }

  async function handleLanguageChange(nextLanguage: string) {
    setLanguageBusy(true);
    setGeneralError(null);
    try {
      const saved = await api.setTmdbLanguage(nextLanguage);
      if (bootstrap) {
        onBootstrapUpdated({ ...bootstrap, tmdb_language: saved });
      }
    } catch (err) {
      setGeneralError(err instanceof Error ? err.message : String(err));
    } finally {
      setLanguageBusy(false);
    }
  }

  return (
    <section ref={sectionRef} aria-label="General settings" className="flex flex-col gap-6 pb-10">
      <div>
        <h2 className="font-display text-[20px] font-semibold text-ink">General</h2>
        <p className="mt-1 text-[15px] text-ink-muted">
          Manage your TMDB credentials and preferred catalog metadata language.
        </p>
      </div>

      {generalError ? (
        <div
          role="alert"
          className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
        >
          {generalError}
        </div>
      ) : null}

      {tokenTestStatus ? (
        <div
          role="status"
          className="rounded-[4px] border border-emerald-400/30 bg-emerald-500/10 px-4 py-3 text-[13px] text-emerald-300"
        >
          {tokenTestStatus}
        </div>
      ) : null}

      {bootstrap?.secret_storage_backend === "encrypted_file_fallback" ? (
        <div
          role="status"
          className="rounded-[4px] border border-amber-400/30 bg-amber-500/10 px-3 py-2 text-[12.5px] text-amber-200"
        >
          OS keychain is unavailable. Saved credentials are stored in a local encrypted fallback
          file protected by your OS user account.
        </div>
      ) : null}

      <div className="flex flex-wrap items-center justify-between gap-4 py-1">
        <div>
          <div className="text-[15px] font-medium text-ink">TMDB API read token</div>
          <div className="text-[13px] text-ink-muted">
            {bootstrap?.has_tmdb_token
              ? bootstrap.secret_storage_backend === "encrypted_file_fallback"
                ? "Stored in local encrypted fallback file (OS keychain unavailable)"
                : "Stored securely in your OS keychain"
              : "Not configured"}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <Button variant="secondary" size="sm" onClick={onOpenTokenModal} disabled={tokenBusy}>
            {bootstrap?.has_tmdb_token ? "Update token" : "Set TMDB token"}
          </Button>
          {bootstrap?.has_tmdb_token ? (
            <>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void handleTestToken()}
                disabled={tokenBusy || tokenTestBusy}
              >
                {tokenTestBusy ? "Testing..." : "Test Token"}
              </Button>
              <Button
                variant="danger"
                size="sm"
                onClick={() => void handleClearToken()}
                disabled={tokenBusy || tokenTestBusy}
              >
                Clear token
              </Button>
            </>
          ) : null}
        </div>
      </div>

      <label className="flex flex-col gap-2">
        <span className="text-[15px] font-medium text-ink">Metadata language</span>
        <select
          aria-label="Metadata language"
          className={controlClass}
          value={bootstrap?.tmdb_language ?? "en-US"}
          disabled={languageBusy}
          onChange={(e) => void handleLanguageChange(e.target.value)}
        >
          {LANGUAGE_OPTIONS.map((lang) => (
            <option key={lang.value} value={lang.value}>
              {lang.label}
            </option>
          ))}
        </select>
      </label>
    </section>
  );
}
