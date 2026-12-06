import { useEffect, useRef, useState } from "react";
import { ExternalLink, RefreshCw, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { api } from "@/lib/ipc";
import type {
  BootstrapStatus,
  DohProbeDto,
  DohProvider,
  DohSettings,
} from "@/types/catalog";
import type { ExternalPlayerInfo, FfmpegStatus, StremioAddon } from "@/types/player";

interface SettingsPageProps {
  bootstrap: BootstrapStatus | null;
  onBootstrapUpdated: (next: BootstrapStatus) => void;
  onDohUpdated: (next: DohSettings) => void;
  onOpenTokenModal: () => void;
}

const LANGUAGE_OPTIONS = [
  { value: "en-US", label: "English (US)" },
  { value: "id-ID", label: "Indonesian" },
  { value: "ja-JP", label: "Japanese" },
  { value: "ko-KR", label: "Korean" },
  { value: "es-ES", label: "Spanish" },
  { value: "fr-FR", label: "French" },
  { value: "de-DE", label: "German" },
];

const DOH_PROVIDER_OPTIONS: Array<{ value: DohProvider; label: string; url: string | null }> = [
  { value: "cloudflare", label: "Cloudflare (1.1.1.1)", url: "https://1.1.1.1/dns-query" },
  { value: "google", label: "Google (8.8.8.8)", url: "https://8.8.8.8/dns-query" },
  { value: "quad9", label: "Quad9 (9.9.9.9)", url: "https://9.9.9.9:5053/dns-query" },
  { value: "adguard", label: "AdGuard DNS (94.140.14.14)", url: "https://94.140.14.14/dns-query" },
  { value: "custom", label: "Custom HTTPS resolver", url: null },
];

const DEFAULT_DOH: DohSettings = {
  enabled: false,
  provider: "cloudflare",
  custom_url: "",
};

function resolveDisplayEndpoint(settings: DohSettings): string | null {
  if (!settings.enabled) {
    return null;
  }
  if (settings.provider === "custom") {
    return settings.custom_url.trim() || null;
  }
  return DOH_PROVIDER_OPTIONS.find((p) => p.value === settings.provider)?.url ?? null;
}

const controlClass =
  "h-10 w-full max-w-sm rounded-[4px] border border-white/10 bg-surface px-3 text-[15px] text-ink focus:border-brass focus:outline-none";

export function SettingsPage({
  bootstrap,
  onBootstrapUpdated,
  onDohUpdated,
  onOpenTokenModal,
}: SettingsPageProps) {
  const [doh, setDoh] = useState<DohSettings>(bootstrap?.doh ?? DEFAULT_DOH);
  const [customUrlInput, setCustomUrlInput] = useState(bootstrap?.doh.custom_url ?? "");
  const [activeServer, setActiveServer] = useState<string | null>(() =>
    resolveDisplayEndpoint(bootstrap?.doh ?? DEFAULT_DOH),
  );
  const [dohBusy, setDohBusy] = useState(false);
  const [dohError, setDohError] = useState<string | null>(null);

  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<DohProbeDto | null>(null);

  const [tokenBusy, setTokenBusy] = useState(false);
  const [languageBusy, setLanguageBusy] = useState(false);
  const [generalError, setGeneralError] = useState<string | null>(null);

  const generalRef = useRef<HTMLElement | null>(null);
  const networkRef = useRef<HTMLElement | null>(null);
  const playerRef = useRef<HTMLElement | null>(null);
  const aboutRef = useRef<HTMLElement | null>(null);

  const [addons, setAddons] = useState<StremioAddon[]>([]);
  const [addonInput, setAddonInput] = useState("");
  const [addonBusy, setAddonBusy] = useState(false);
  const [addonError, setAddonError] = useState<string | null>(null);
  const [addonPingStatus, setAddonPingStatus] = useState<Record<string, string>>({});
  const [externalPlayers, setExternalPlayers] = useState<ExternalPlayerInfo[]>([]);
  const [ffmpegStatus, setFfmpegStatus] = useState<FfmpegStatus | null>(null);
  const [ffmpegBusy, setFfmpegBusy] = useState(false);

  useEffect(() => {
    let active = true;
    Promise.all([
      api.listStremioAddons().catch(() => []),
      api.detectExternalPlayers().catch(() => []),
      api.getFfmpegStatus().catch(() => ({ available: false, executable_path: null })),
    ]).then(([loadedAddons, players, ff]) => {
      if (!active) {
        return;
      }
      setAddons((prev) => (prev.length > 0 ? prev : loadedAddons));
      setExternalPlayers(players);
      setFfmpegStatus(ff);
    });
    return () => {
      active = false;
    };
  }, []);

  async function handleAddAddon(event: React.FormEvent) {
    event.preventDefault();
    if (!addonInput.trim()) {
      return;
    }
    setAddonBusy(true);
    setAddonError(null);
    try {
      const next = await api.addStremioAddon(addonInput.trim());
      setAddons(next);
      setAddonInput("");
    } catch (err) {
      setAddonError(err instanceof Error ? err.message : String(err));
    } finally {
      setAddonBusy(false);
    }
  }

  async function handleToggleAddon(addonId: string, enabled: boolean) {
    setAddonError(null);
    try {
      const next = await api.toggleStremioAddon(addonId, enabled);
      setAddons(next);
    } catch (err) {
      setAddonError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleRemoveAddon(addonId: string) {
    setAddonError(null);
    try {
      const next = await api.removeStremioAddon(addonId);
      setAddons(next);
    } catch (err) {
      setAddonError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handlePingAddon(addonId: string) {
    setAddonPingStatus((prev) => ({ ...prev, [addonId]: "Pinging..." }));
    try {
      const res = await api.pingStremioAddon(addonId);
      setAddonPingStatus((prev) => ({
        ...prev,
        [addonId]: res.ok ? `OK ${res.latency_ms} ms` : res.error ?? "Offline",
      }));
    } catch (err) {
      setAddonPingStatus((prev) => ({
        ...prev,
        [addonId]: err instanceof Error ? err.message : String(err),
      }));
    }
  }

  async function handleRefreshExternalPlayers() {
    const players = await api.detectExternalPlayers().catch(() => []);
    setExternalPlayers(players);
  }

  async function handleEnsureFfmpeg() {
    setFfmpegBusy(true);
    setAddonError(null);
    try {
      const next = await api.ensureFfmpeg();
      setFfmpegStatus(next);
    } catch (err) {
      setAddonError(err instanceof Error ? err.message : String(err));
    } finally {
      setFfmpegBusy(false);
    }
  }

  useEffect(() => {
    if (bootstrap?.doh) {
      setDoh(bootstrap.doh);
      setCustomUrlInput(bootstrap.doh.custom_url);
      setActiveServer(resolveDisplayEndpoint(bootstrap.doh));
    }
  }, [bootstrap]);

  async function applyDoh(next: DohSettings) {
    const previous = doh;
    setDoh(next);
    setDohBusy(true);
    setDohError(null);
    try {
      const result = await api.setDohSettings(next);
      setDoh(result.settings);
      setCustomUrlInput(result.settings.custom_url);
      setActiveServer(result.active_server);
      onDohUpdated(result.settings);
    } catch (err) {
      setDoh(previous);
      setActiveServer(resolveDisplayEndpoint(previous));
      setDohError(err instanceof Error ? err.message : String(err));
    } finally {
      setDohBusy(false);
    }
  }

  async function handleTestLatency() {
    setProbing(true);
    setProbeResult(null);
    try {
      const res = await api.testDohConnection();
      setProbeResult(res);
    } catch (err) {
      setProbeResult({
        ok: false,
        latency_ms: 0,
        active_server: activeServer,
        error: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setProbing(false);
    }
  }

  async function handleClearToken() {
    setTokenBusy(true);
    setGeneralError(null);
    try {
      const updated = await api.clearTmdbToken();
      onBootstrapUpdated(updated);
    } catch (err) {
      setGeneralError(err instanceof Error ? err.message : String(err));
    } finally {
      setTokenBusy(false);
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

  function jumpTo(target: HTMLElement | null) {
    target?.scrollIntoView?.({ behavior: "smooth" });
  }

  return (
    <div className="mx-auto grid w-full max-w-5xl gap-10 px-6 pt-24 pb-24 md:grid-cols-[180px_1fr] sm:px-10">
      <aside className="flex flex-col gap-6 md:sticky md:top-24 md:self-start">
        <h1 className="font-display text-[32px] font-bold leading-none text-ink">
          Settings
        </h1>
        <nav aria-label="Settings sections" className="flex flex-row gap-4 md:flex-col md:gap-2">
          <button
            type="button"
            onClick={() => jumpTo(generalRef.current)}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            General
          </button>
          <button
            type="button"
            onClick={() => jumpTo(networkRef.current)}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            Network & DoH
          </button>
          <button
            type="button"
            onClick={() => jumpTo(playerRef.current)}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            Player & Addons
          </button>
          <button
            type="button"
            onClick={() => jumpTo(aboutRef.current)}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            About & Credits
          </button>
        </nav>
      </aside>

      <div className="flex max-w-2xl flex-col divide-y divide-white/[0.08]">
        <section ref={generalRef} aria-label="General settings" className="flex flex-col gap-6 pb-10">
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

          <div className="flex flex-wrap items-center justify-between gap-4 py-1">
            <div>
              <div className="text-[15px] font-medium text-ink">TMDB API read token</div>
              <div className="text-[13px] text-ink-muted">
                {bootstrap?.has_tmdb_token
                  ? "Stored securely in your OS keychain"
                  : "Not configured"}
              </div>
            </div>

            <div className="flex items-center gap-2">
              <Button variant="secondary" size="sm" onClick={onOpenTokenModal} disabled={tokenBusy}>
                {bootstrap?.has_tmdb_token ? "Update token" : "Set TMDB token"}
              </Button>
              {bootstrap?.has_tmdb_token ? (
                <Button
                  variant="danger"
                  size="sm"
                  onClick={() => void handleClearToken()}
                  disabled={tokenBusy}
                >
                  Clear token
                </Button>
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

        <section
          ref={networkRef}
          aria-label="Network and Anti-ISP DoH settings"
          className="flex flex-col gap-6 py-10"
        >
          <div>
            <h2 className="font-display text-[20px] font-semibold text-ink">
              Network & Anti-ISP DoH
            </h2>
            <p className="mt-1 text-[15px] text-ink-muted">
              Route DNS queries over HTTPS using IP-literal resolvers to bypass ISP DNS blocking
              without restarting the app.
            </p>
          </div>

          <div className="flex items-center justify-between gap-4">
            <div className="flex flex-col gap-0.5">
              <span className="text-[15px] font-medium text-ink">
                Enable Anti-ISP Encrypted DNS (DoH)
              </span>
              {activeServer ? (
                <span className="text-[13px] text-emerald-400 tabular-nums">
                  Active: {activeServer}
                </span>
              ) : (
                <span className="text-[13px] text-ink-muted">Using system DNS resolver</span>
              )}
            </div>
            <Switch
              aria-label="Enable Anti-ISP Encrypted DNS (DoH)"
              checked={doh.enabled}
              disabled={dohBusy}
              onCheckedChange={(checked) => void applyDoh({ ...doh, enabled: checked })}
            />
          </div>

          <label className="flex flex-col gap-2">
            <span className="text-[15px] font-medium text-ink">DoH provider</span>
            <select
              aria-label="DoH provider"
              className={controlClass}
              value={doh.provider}
              disabled={dohBusy}
              onChange={(e) => {
                const nextProvider = e.target.value as DohProvider;
                if (nextProvider === "custom" && !customUrlInput.trim()) {
                  setDoh((prev) => ({ ...prev, provider: "custom" }));
                  setDohError(null);
                  return;
                }
                void applyDoh({
                  ...doh,
                  provider: nextProvider,
                  custom_url: customUrlInput,
                });
              }}
            >
              {DOH_PROVIDER_OPTIONS.map((p) => (
                <option key={p.value} value={p.value}>
                  {p.label}
                </option>
              ))}
            </select>
          </label>

          {doh.provider === "custom" ? (
            <div className="flex flex-wrap items-end gap-3">
              <label className="flex min-w-[260px] flex-1 flex-col gap-2">
                <span className="text-[15px] font-medium text-ink">Custom HTTPS URL</span>
                <input
                  type="url"
                  aria-label="Custom HTTPS DoH URL"
                  placeholder="https://dns.example/dns-query"
                  value={customUrlInput}
                  onChange={(e) => setCustomUrlInput(e.target.value)}
                  disabled={dohBusy}
                  className="h-10 rounded-[4px] border border-white/10 bg-surface px-3.5 text-[15px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
                />
              </label>
              <Button
                variant="primary"
                disabled={dohBusy}
                onClick={() =>
                  void applyDoh({
                    ...doh,
                    enabled: true,
                    provider: "custom",
                    custom_url: customUrlInput,
                  })
                }
              >
                Save custom URL
              </Button>
            </div>
          ) : null}

          {dohError ? (
            <div
              role="alert"
              className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
            >
              {dohError}
            </div>
          ) : null}

          <div className="flex flex-wrap items-center gap-4 pt-1">
            <Button
              variant="secondary"
              onClick={() => void handleTestLatency()}
              disabled={probing}
            >
              {probing ? "Probing..." : "Test latency"}
            </Button>

            {probeResult ? (
              probeResult.ok ? (
                <span className="text-[13px] font-medium text-emerald-400 tabular-nums">
                  Connected   {probeResult.latency_ms} ms
                </span>
              ) : (
                <span className="text-[13px] text-red-300">
                  {probeResult.error ?? "Probe failed"}
                </span>
              )
            ) : null}
          </div>
        </section>

        <section
          ref={playerRef}
          aria-label="Player and Stremio Addons settings"
          className="flex flex-col gap-6 py-10"
        >
          <div>
            <h2 className="font-display text-[20px] font-semibold text-ink">
              Player & Addons
            </h2>
            <p className="mt-1 text-[15px] text-ink-muted">
              Connect Stremio Addon Protocol v1 manifests for stream discovery and manage external
              desktop players.
            </p>
          </div>

          <form onSubmit={(e) => void handleAddAddon(e)} className="flex flex-wrap gap-3">
            <input
              type="text"
              aria-label="Install Stremio addon URL"
              placeholder="https://addon.example.com/manifest.json"
              value={addonInput}
              onChange={(e) => setAddonInput(e.target.value)}
              disabled={addonBusy}
              className="h-10 min-w-[240px] flex-1 rounded-[4px] border border-white/10 bg-surface px-3.5 text-[15px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
            />
            <Button type="submit" variant="secondary" disabled={addonBusy}>
              {addonBusy ? "Installing..." : "Add Stremio addon"}
            </Button>
          </form>

          {addonError ? (
            <div
              role="alert"
              className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
            >
              {addonError}
            </div>
          ) : null}

          {addons.length === 0 ? (
            <p className="text-[14px] text-ink-muted">No Stremio addons configured yet.</p>
          ) : (
            <div className="flex flex-col divide-y divide-white/[0.06] border-y border-white/[0.06]">
              {addons.map((addon) => (
                <div key={addon.id} className="flex flex-wrap items-center justify-between gap-4 py-3">
                  <div className="min-w-0 flex-1">
                    <div className="text-[15px] font-medium text-ink">{addon.name}</div>
                    <div className="truncate text-[12px] text-ink-muted">
                      v{addon.version} • {addon.manifest_url}
                    </div>
                  </div>

                  <div className="flex items-center gap-3">
                    {addonPingStatus[addon.id] ? (
                      <span className="text-[12px] text-ink-muted tabular-nums">
                        {addonPingStatus[addon.id]}
                      </span>
                    ) : null}
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => void handlePingAddon(addon.id)}
                    >
                      Ping
                    </Button>
                    <Switch
                      aria-label={`Enable ${addon.name}`}
                      checked={addon.enabled}
                      onCheckedChange={(checked) => void handleToggleAddon(addon.id, checked)}
                    />
                    <Button
                      variant="ghost"
                      size="sm"
                      aria-label={`Remove ${addon.name}`}
                      onClick={() => void handleRemoveAddon(addon.id)}
                    >
                      <Trash2 size={14} aria-hidden="true" />
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-4 border-t border-white/[0.06] pt-4">
            <div>
              <div className="text-[15px] font-medium text-ink">
                FFmpeg Audio Remux Engine (AC3 / DTS to AAC)
              </div>
              <div className="text-[13px] text-ink-muted">
                {ffmpegStatus?.available
                  ? `Ready (${ffmpegStatus.executable_path})`
                  : "Not installed yet (auto-downloads when playing MKV/AC3 streams)"}
              </div>
            </div>
            <Button
              variant="secondary"
              size="sm"
              disabled={ffmpegBusy}
              onClick={() => void handleEnsureFfmpeg()}
            >
              {ffmpegBusy
                ? "Checking..."
                : ffmpegStatus?.available
                  ? "Verify FFmpeg"
                  : "Install FFmpeg"}
            </Button>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-4 border-t border-white/[0.06] pt-4">
            <div>
              <div className="text-[15px] font-medium text-ink">External players (MPV / VLC)</div>
              <div className="text-[13px] text-ink-muted">
                {externalPlayers.length > 0
                  ? externalPlayers.map((p) => p.name).join(", ")
                  : "No MPV or VLC binary detected on PATH."}
              </div>
            </div>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => void handleRefreshExternalPlayers()}
            >
              <RefreshCw size={14} aria-hidden="true" />
              <span>Rescan players</span>
            </Button>
          </div>
        </section>

        <section ref={aboutRef} aria-label="About and Credits" className="flex flex-col gap-4 pt-10">
          <div className="flex items-baseline justify-between gap-4">
            <h2 className="font-display text-[20px] font-semibold text-ink">
              About & Credits
            </h2>
            <span className="text-[13px] text-ink-muted tabular-nums">
              v{bootstrap?.app_version ?? "0.1.0"}
            </span>
          </div>

          <p className="text-[15px] leading-relaxed text-ink-muted">
            Streambert-RS runs locally on your machine with zero telemetry and OS keychain secret
            encryption. Built in Rust with Tauri v2 and React.
          </p>

          <div className="flex flex-col gap-2.5 pt-2 text-[15px]">
            <a
              href="https://github.com/truelockmc/streambert"
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-2 text-ink transition-colors duration-150 hover:text-brass"
            >
              <span>truelockmc/streambert (Original Streambert)</span>
              <ExternalLink size={14} aria-hidden="true" />
            </a>
            <a
              href="https://github.com/Vhierly/streambert"
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-2 text-ink transition-colors duration-150 hover:text-brass"
            >
              <span>Vhierly/streambert (v3.0 Feature Inspiration)</span>
              <ExternalLink size={14} aria-hidden="true" />
            </a>
          </div>
        </section>
      </div>
    </div>
  );
}
