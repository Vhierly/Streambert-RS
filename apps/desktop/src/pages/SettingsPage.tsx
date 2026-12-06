import { useEffect, useRef, useState } from "react";
import { Activity, Globe, Info, KeyRound, Shield } from "lucide-react";
import { api } from "../lib/ipc";
import type {
  BootstrapStatus,
  DohProbeDto,
  DohProvider,
  DohSettings,
} from "../types/catalog";

export interface SettingsPageProps {
  bootstrap: BootstrapStatus | null;
  onBootstrapUpdated: (next: BootstrapStatus) => void;
  onDohUpdated: (next: DohSettings) => void;
  onOpenTokenModal: () => void;
}

const LANGUAGE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "en-US", label: "English (US) · en-US" },
  { value: "id-ID", label: "Bahasa Indonesia · id-ID" },
  { value: "ja-JP", label: "Japanese · ja-JP" },
  { value: "ko-KR", label: "Korean · ko-KR" },
  { value: "es-ES", label: "Spanish · es-ES" },
  { value: "fr-FR", label: "French · fr-FR" },
  { value: "de-DE", label: "German · de-DE" },
];

const DOH_PROVIDERS: Array<{ value: DohProvider; label: string }> = [
  { value: "cloudflare", label: "Cloudflare (1.1.1.1)" },
  { value: "google", label: "Google (8.8.8.8)" },
  { value: "quad9", label: "Quad9 (9.9.9.9)" },
  { value: "adguard", label: "AdGuard (94.140.14.14)" },
  { value: "custom", label: "Custom HTTPS" },
];

type SettingsSection = "general" | "doh" | "about";

export function SettingsPage({
  bootstrap,
  onBootstrapUpdated,
  onDohUpdated,
  onOpenTokenModal,
}: SettingsPageProps) {
  const [activeSection, setActiveSection] = useState<SettingsSection>("general");
  const generalRef = useRef<HTMLElement | null>(null);
  const dohRef = useRef<HTMLElement | null>(null);
  const aboutRef = useRef<HTMLElement | null>(null);

  const [generalError, setGeneralError] = useState<string | null>(null);
  const [clearingToken, setClearingToken] = useState(false);
  const [savingLanguage, setSavingLanguage] = useState(false);

  const [dohEnabled, setDohEnabled] = useState(
    bootstrap?.doh.enabled ?? false,
  );
  const [dohProvider, setDohProvider] = useState<DohProvider>(
    bootstrap?.doh.provider ?? "cloudflare",
  );
  const [customUrl, setCustomUrl] = useState(bootstrap?.doh.custom_url ?? "");
  const [activeServer, setActiveServer] = useState<string | null>(null);
  const [dohSaving, setDohSaving] = useState(false);
  const [dohError, setDohError] = useState<string | null>(null);

  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<DohProbeDto | null>(null);
  const [probeError, setProbeError] = useState<string | null>(null);

  useEffect(() => {
    if (!bootstrap) {
      return;
    }
    setDohEnabled(bootstrap.doh.enabled);
    setDohProvider(bootstrap.doh.provider);
    setCustomUrl(bootstrap.doh.custom_url);
    if (!bootstrap.doh.enabled) {
      setActiveServer(null);
    }
  }, [bootstrap]);

  function jumpTo(section: SettingsSection) {
    setActiveSection(section);
    const target =
      section === "general"
        ? generalRef.current
        : section === "doh"
          ? dohRef.current
          : aboutRef.current;
    target?.scrollIntoView?.({ behavior: "smooth", block: "start" });
  }

  async function handleClearToken() {
    setClearingToken(true);
    setGeneralError(null);
    try {
      const updated = await api.clearTmdbToken();
      onBootstrapUpdated(updated);
    } catch (err) {
      setGeneralError(
        err instanceof Error ? err.message : "Failed to clear TMDB token.",
      );
    } finally {
      setClearingToken(false);
    }
  }

  async function handleLanguageChange(nextLanguage: string) {
    setSavingLanguage(true);
    setGeneralError(null);
    try {
      const savedLanguage = await api.setTmdbLanguage(nextLanguage);
      if (bootstrap) {
        onBootstrapUpdated({
          ...bootstrap,
          tmdb_language: savedLanguage,
        });
      } else {
        const refreshed = await api.bootstrap();
        onBootstrapUpdated(refreshed);
      }
    } catch (err) {
      setGeneralError(
        err instanceof Error ? err.message : "Failed to update language.",
      );
    } finally {
      setSavingLanguage(false);
    }
  }

  async function applyDoh(
    next: DohSettings,
    revertOnFailure: boolean,
  ): Promise<boolean> {
    setDohSaving(true);
    setDohError(null);
    try {
      const result = await api.setDohSettings(next);
      setDohEnabled(result.settings.enabled);
      setDohProvider(result.settings.provider);
      setCustomUrl(result.settings.custom_url);
      setActiveServer(result.active_server);
      setProbeResult(null);
      setProbeError(null);
      onDohUpdated(result.settings);
      return true;
    } catch (err) {
      setDohError(
        err instanceof Error ? err.message : "Invalid DoH configuration.",
      );
      if (revertOnFailure && bootstrap) {
        setDohEnabled(bootstrap.doh.enabled);
        setDohProvider(bootstrap.doh.provider);
      }
      return false;
    } finally {
      setDohSaving(false);
    }
  }

  async function handleToggleDoh(checked: boolean) {
    setDohEnabled(checked);
    await applyDoh(
      {
        enabled: checked,
        provider: dohProvider,
        custom_url: customUrl,
      },
      true,
    );
  }

  async function handleProviderChange(nextProvider: DohProvider) {
    setDohProvider(nextProvider);
    setDohError(null);
    if (nextProvider !== "custom") {
      await applyDoh(
        {
          enabled: dohEnabled,
          provider: nextProvider,
          custom_url: customUrl,
        },
        true,
      );
    }
  }

  async function handleSaveCustomUrl() {
    await applyDoh(
      {
        enabled: dohEnabled,
        provider: "custom",
        custom_url: customUrl,
      },
      false,
    );
  }

  async function handleTestLatency() {
    setProbing(true);
    setProbeError(null);
    try {
      const probe = await api.testDohConnection();
      setProbeResult(probe);
      if (probe.active_server) {
        setActiveServer(probe.active_server);
      }
      if (!probe.ok) {
        setProbeError(probe.error ?? "Connection test failed.");
      }
    } catch (err) {
      setProbeResult(null);
      setProbeError(
        err instanceof Error ? err.message : "Failed to test DoH connection.",
      );
    } finally {
      setProbing(false);
    }
  }

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "24px" }}>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
        }}
      >
        <h1 style={{ margin: 0, fontSize: "1.5rem" }}>Settings</h1>

        <nav
          className="tab-strip"
          aria-label="Settings sections"
          role="navigation"
        >
          <button
            type="button"
            className={`tab-pill ${activeSection === "general" ? "is-active" : ""}`}
            onClick={() => jumpTo("general")}
          >
            General
          </button>
          <button
            type="button"
            className={`tab-pill ${activeSection === "doh" ? "is-active" : ""}`}
            onClick={() => jumpTo("doh")}
          >
            Network &amp; DoH
          </button>
          <button
            type="button"
            className={`tab-pill ${activeSection === "about" ? "is-active" : ""}`}
            onClick={() => jumpTo("about")}
          >
            About &amp; Credits
          </button>
        </nav>
      </div>

      {/* General Section */}
      <section ref={generalRef} className="panel" aria-label="General">
        <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <KeyRound size={18} aria-hidden="true" />
          <h2 className="shelf-title">General</h2>
        </div>

        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
            <span style={{ fontWeight: 600 }}>TMDB Read Access Token</span>
            <span
              className={`badge ${bootstrap?.has_tmdb_token ? "badge-emerald" : ""}`}
            >
              {bootstrap?.has_tmdb_token ? "Configured" : "Not configured"}
            </span>
          </div>

          <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
            <button
              type="button"
              className="btn btn-primary"
              onClick={onOpenTokenModal}
            >
              {bootstrap?.has_tmdb_token ? "Update Token" : "Set TMDB Token"}
            </button>
            <button
              type="button"
              className="btn"
              onClick={handleClearToken}
              disabled={!bootstrap?.has_tmdb_token || clearingToken}
            >
              {clearingToken ? "Clearing..." : "Clear Token"}
            </button>
          </div>
        </div>

        <label
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
          }}
        >
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "8px",
              fontWeight: 600,
            }}
          >
            <Globe size={16} aria-hidden="true" />
            TMDB Metadata Language
          </span>
          <select
            className="select"
            aria-label="TMDB Metadata Language"
            value={bootstrap?.tmdb_language ?? "en-US"}
            onChange={(e) => void handleLanguageChange(e.target.value)}
            disabled={savingLanguage}
          >
            {LANGUAGE_OPTIONS.map((lang) => (
              <option key={lang.value} value={lang.value}>
                {lang.label}
              </option>
            ))}
          </select>
        </label>

        {generalError ? (
          <div role="alert" style={{ color: "#ff6b73", fontSize: "0.88rem" }}>
            {generalError}
          </div>
        ) : null}
      </section>

      {/* Network & Anti-ISP DoH Section */}
      <section
        ref={dohRef}
        className="panel"
        aria-label="Network and Anti-ISP DoH"
      >
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <Shield size={18} aria-hidden="true" />
            <h2 className="shelf-title">Network &amp; Anti-ISP DoH</h2>
          </div>

          {activeServer ? (
            <span className="badge badge-emerald">Active: {activeServer}</span>
          ) : null}
        </div>

        <label
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
            cursor: "pointer",
          }}
        >
          <span>
            <strong style={{ display: "block" }}>
              Anti-ISP Encrypted DNS (DNS-over-HTTPS)
            </strong>
            <span style={{ fontSize: "0.85rem", color: "var(--text-muted)" }}>
              Applies immediately to TMDB and AniList requests with no restart
              required.
            </span>
          </span>
          <input
            type="checkbox"
            aria-label="Enable Anti-ISP Encrypted DNS (DoH)"
            checked={dohEnabled}
            onChange={(e) => void handleToggleDoh(e.target.checked)}
            disabled={dohSaving}
            style={{ width: "18px", height: "18px" }}
          />
        </label>

        <label
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
          }}
        >
          <span style={{ fontWeight: 600 }}>DoH Provider</span>
          <select
            className="select"
            aria-label="DoH Provider"
            value={dohProvider}
            onChange={(e) =>
              void handleProviderChange(e.target.value as DohProvider)
            }
            disabled={dohSaving}
          >
            {DOH_PROVIDERS.map((provider) => (
              <option key={provider.value} value={provider.value}>
                {provider.label}
              </option>
            ))}
          </select>
        </label>

        {dohProvider === "custom" ? (
          <div
            style={{
              display: "flex",
              flexWrap: "wrap",
              gap: "8px",
              alignItems: "center",
            }}
          >
            <input
              type="url"
              className="input"
              aria-label="Custom DoH URL"
              placeholder="https://dns.example/dns-query"
              value={customUrl}
              onChange={(e) => setCustomUrl(e.target.value)}
              disabled={dohSaving}
              style={{ flex: 1, minWidth: "240px" }}
            />
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleSaveCustomUrl()}
              disabled={dohSaving}
            >
              Save Custom URL
            </button>
          </div>
        ) : null}

        {dohError ? (
          <div
            role="alert"
            style={{
              color: "#ff6b73",
              fontSize: "0.88rem",
              backgroundColor: "rgba(229, 9, 20, 0.12)",
              border: "1px solid rgba(229, 9, 20, 0.35)",
              borderRadius: "var(--radius-md)",
              padding: "8px 12px",
            }}
          >
            {dohError}
          </div>
        ) : null}

        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            gap: "12px",
          }}
        >
          <button
            type="button"
            className="btn"
            onClick={() => void handleTestLatency()}
            disabled={probing}
          >
            <Activity size={15} aria-hidden="true" />
            <span>{probing ? "Probing..." : "Test Latency"}</span>
          </button>

          {probeResult && probeResult.ok ? (
            <span className="badge badge-emerald">
              Connected · {probeResult.latency_ms} ms
            </span>
          ) : null}

          {probeError ? (
            <span className="badge badge-crimson" role="status">
              {probeError}
            </span>
          ) : null}
        </div>
      </section>

      {/* About & Credits Section */}
      <section ref={aboutRef} className="panel" aria-label="About and Credits">
        <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <Info size={18} aria-hidden="true" />
          <h2 className="shelf-title">About &amp; Credits</h2>
        </div>

        <p style={{ margin: 0, color: "var(--text-muted)", fontSize: "0.9rem" }}>
          Streambert-RS v{bootstrap?.app_version ?? "0.1.0"} · Zero telemetry,
          local OS keychain secret storage, and optional Anti-ISP
          DNS-over-HTTPS.
        </p>

        <div style={{ display: "flex", flexWrap: "wrap", gap: "12px" }}>
          <a
            href="https://github.com/truelockmc/streambert"
            target="_blank"
            rel="noreferrer noopener"
            className="btn"
          >
            truelockmc/streambert
          </a>
          <a
            href="https://github.com/Vhierly/streambert"
            target="_blank"
            rel="noreferrer noopener"
            className="btn"
          >
            Vhierly/streambert
          </a>
        </div>
      </section>
    </div>
  );
}
