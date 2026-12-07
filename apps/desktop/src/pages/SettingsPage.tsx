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
import type { DiscordRpcStatus, PrivacyBlockStats } from "@/types/privacy";
import {
  GAMEPAD_EVENT_NAME,
  getConnectedGamepadNames,
  isGamepadEnabled,
  setGamepadEnabled as persistGamepadEnabled,
} from "@/lib/gamepad";

interface SettingsPageProps {
  bootstrap: BootstrapStatus | null;
  onBootstrapUpdated: (next: BootstrapStatus) => void;
  onDohUpdated: (next: DohSettings) => void;
  onOpenTokenModal: () => void;
  watchHistoryCount?: number;
  onWatchHistoryCleared?: () => void;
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
  watchHistoryCount = 0,
  onWatchHistoryCleared,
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
  const privacyRef = useRef<HTMLElement | null>(null);
  const aboutRef = useRef<HTMLElement | null>(null);

  const [addons, setAddons] = useState<StremioAddon[]>([]);
  const [addonInput, setAddonInput] = useState("");
  const [addonBusy, setAddonBusy] = useState(false);
  const [addonError, setAddonError] = useState<string | null>(null);
  const [addonPingStatus, setAddonPingStatus] = useState<Record<string, string>>({});
  const [externalPlayers, setExternalPlayers] = useState<ExternalPlayerInfo[]>([]);
  const [ffmpegStatus, setFfmpegStatus] = useState<FfmpegStatus | null>(null);
  const [ffmpegBusy, setFfmpegBusy] = useState(false);

  const [privacyStats, setPrivacyStats] = useState<PrivacyBlockStats>({
    enabled: true,
    blocked_total: 0,
    builtin_rule_count: 45,
    custom_domains: [],
    recent_blocked: [],
  });
  const [customDomainInput, setCustomDomainInput] = useState("");
  const [privacyBusy, setPrivacyBusy] = useState(false);
  const [privacyError, setPrivacyError] = useState<string | null>(null);

  const [discordStatus, setDiscordStatus] = useState<DiscordRpcStatus>({
    enabled: false,
    connected: false,
    client_id: "1522558650076627076",
    show_timestamps: true,
    current_activity: null,
    last_error: null,
  });
  const [discordClientIdInput, setDiscordClientIdInput] = useState("1522558650076627076");
  const [discordBusy, setDiscordBusy] = useState(false);

  const [gamepadEnabled, setGamepadEnabledState] = useState<boolean>(() => isGamepadEnabled());
  const [connectedGamepads, setConnectedGamepads] = useState<string[]>(() =>
    getConnectedGamepadNames(),
  );
  const [historyBusy, setHistoryBusy] = useState(false);
  const [historyMessage, setHistoryMessage] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    Promise.all([
      api.listStremioAddons().catch(() => []),
      api.detectExternalPlayers().catch(() => []),
      api.getFfmpegStatus().catch(() => ({ available: false, executable_path: null })),
      api.getPrivacyStats().catch(() => null),
      api.getDiscordRpcStatus().catch(() => null),
    ]).then(([loadedAddons, players, ff, pStats, dStatus]) => {
      if (!active) {
        return;
      }
      setAddons((prev) => (prev.length > 0 ? prev : loadedAddons));
      setExternalPlayers(players);
      setFfmpegStatus(ff);
      if (pStats) {
        setPrivacyStats(pStats);
      }
      if (dStatus) {
        setDiscordStatus(dStatus);
        setDiscordClientIdInput(dStatus.client_id);
      }
    });
    function syncPads() {
      setConnectedGamepads(getConnectedGamepadNames());
    }
    window.addEventListener("gamepadconnected", syncPads);
    window.addEventListener("gamepaddisconnected", syncPads);
    return () => {
      active = false;
      window.removeEventListener("gamepadconnected", syncPads);
      window.removeEventListener("gamepaddisconnected", syncPads);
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

  async function handleTogglePrivacy(enabled: boolean) {
    setPrivacyBusy(true);
    setPrivacyError(null);
    try {
      const next = await api.setPrivacySettings({
        enabled,
        custom_blocked_domains: privacyStats.custom_domains,
      });
      setPrivacyStats(next);
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPrivacyBusy(false);
    }
  }

  async function handleAddCustomDomain(event: React.FormEvent) {
    event.preventDefault();
    const candidate = customDomainInput.trim();
    if (!candidate) {
      return;
    }
    setPrivacyBusy(true);
    setPrivacyError(null);
    try {
      const next = await api.setPrivacySettings({
        enabled: privacyStats.enabled,
        custom_blocked_domains: [...privacyStats.custom_domains, candidate],
      });
      setPrivacyStats(next);
      setCustomDomainInput("");
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPrivacyBusy(false);
    }
  }

  async function handleRemoveCustomDomain(domain: string) {
    setPrivacyBusy(true);
    setPrivacyError(null);
    try {
      const next = await api.setPrivacySettings({
        enabled: privacyStats.enabled,
        custom_blocked_domains: privacyStats.custom_domains.filter((d) => d !== domain),
      });
      setPrivacyStats(next);
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPrivacyBusy(false);
    }
  }

  async function handleResetPrivacyStats() {
    setPrivacyBusy(true);
    setPrivacyError(null);
    try {
      const next = await api.resetPrivacyStats();
      setPrivacyStats(next);
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPrivacyBusy(false);
    }
  }

  async function handleClearWatchHistory() {
    setHistoryBusy(true);
    setPrivacyError(null);
    setHistoryMessage(null);
    try {
      await api.clearWatchProgress();
      onWatchHistoryCleared?.();
      setHistoryMessage("Watch history cleared.");
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setHistoryBusy(false);
    }
  }

  async function handleApplyDiscord(nextSettings: {
    enabled: boolean;
    client_id: string;
    show_timestamps: boolean;
  }) {
    setDiscordBusy(true);
    setPrivacyError(null);
    try {
      const next = await api.setDiscordRpcSettings(nextSettings);
      setDiscordStatus(next);
      setDiscordClientIdInput(next.client_id);
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscordBusy(false);
    }
  }

  async function handleTestDiscord() {
    setDiscordBusy(true);
    setPrivacyError(null);
    try {
      await api.setDiscordRpcSettings({
        enabled: true,
        client_id: discordClientIdInput,
        show_timestamps: discordStatus.show_timestamps,
      });
      const tested = await api.updateDiscordActivity({
        details: "Idling",
        state: "Browsing Streambert-RS",
        large_text: "Streambert-RS",
        large_image: "https://raw.githubusercontent.com/truelockmc/streambert/main/public/icon.png",
        small_image: null,
        small_text: null,
        start_timestamp: Math.floor(Date.now() / 1000),
        end_timestamp: null,
      });
      setDiscordStatus(tested);
      setDiscordClientIdInput(tested.client_id);
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscordBusy(false);
    }
  }

  function handleToggleGamepad(next: boolean) {
    setGamepadEnabledState(next);
    persistGamepadEnabled(next);
    if (typeof window !== "undefined") {
      window.dispatchEvent(new CustomEvent(GAMEPAD_EVENT_NAME, { detail: next }));
    }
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
            onClick={() => jumpTo(privacyRef.current)}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            Privacy & Experience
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

        <section
          ref={privacyRef}
          aria-label="Privacy and Experience"
          className="flex flex-col gap-6 py-10"
        >
          <div className="flex items-baseline justify-between gap-4">
            <div>
              <h2 className="font-display text-[20px] font-semibold text-ink">
                Privacy & Experience
              </h2>
              <p className="mt-1 text-[15px] text-ink-muted">
                Block ad and tracker stream domains, share playback status on Discord, or navigate
                with a gamepad.
              </p>
            </div>
            <span className="text-[13px] text-brass tabular-nums">
              {privacyStats.blocked_total} blocked
            </span>
          </div>

          {privacyError ? (
            <div
              role="alert"
              className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
            >
              {privacyError}
            </div>
          ) : null}

          <div className="flex flex-col gap-4 border-b border-white/[0.06] pb-6">
            <div className="flex items-center justify-between gap-4">
              <div>
                <div className="text-[15px] font-medium text-ink">Ad & Tracker Filter</div>
                <div className="text-[13px] text-ink-muted">
                  Evaluates stream URLs against {privacyStats.builtin_rule_count} built-in tracker
                  rules plus custom domains.
                </div>
              </div>
              <Switch
                aria-label="Enable Ad & Tracker Filter"
                checked={privacyStats.enabled}
                disabled={privacyBusy}
                onCheckedChange={(checked) => void handleTogglePrivacy(checked)}
              />
            </div>

            <form onSubmit={handleAddCustomDomain} className="flex flex-wrap items-center gap-3">
              <input
                type="text"
                aria-label="Custom blocked domain"
                value={customDomainInput}
                onChange={(e) => setCustomDomainInput(e.target.value)}
                placeholder="tracker.example.org"
                className={controlClass}
              />
              <Button type="submit" variant="secondary" size="sm" disabled={privacyBusy}>
                Add domain
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={privacyBusy || privacyStats.blocked_total === 0}
                onClick={() => void handleResetPrivacyStats()}
              >
                Reset counter
              </Button>
            </form>

            {privacyStats.custom_domains.length > 0 ? (
              <div className="flex flex-wrap gap-2">
                {privacyStats.custom_domains.map((domain) => (
                  <span
                    key={domain}
                    className="inline-flex items-center gap-1.5 rounded-[4px] border border-white/10 bg-surface px-2.5 py-1 text-[12px] text-ink"
                  >
                    <span>{domain}</span>
                    <button
                      type="button"
                      aria-label={`Remove domain ${domain}`}
                      onClick={() => void handleRemoveCustomDomain(domain)}
                      className="text-ink-muted hover:text-ink"
                    >
                      <Trash2 size={12} aria-hidden="true" />
                    </button>
                  </span>
                ))}
              </div>
            ) : null}
          </div>

          <div className="flex flex-col gap-4 border-b border-white/[0.06] pb-6">
            <div className="flex items-center justify-between gap-4">
              <div>
                <div className="text-[15px] font-medium text-ink">Discord Rich Presence</div>
                <div className="text-[13px] text-ink-muted">
                  {discordStatus.enabled
                    ? discordStatus.connected
                      ? "Connected to local Discord desktop IPC."
                      : discordStatus.last_error ?? "Standby until playback starts."
                    : "Disabled. Displays active movie or episode on your Discord profile."}
                </div>
              </div>
              <Switch
                aria-label="Enable Discord Rich Presence"
                checked={discordStatus.enabled}
                disabled={discordBusy}
                onCheckedChange={(checked) =>
                  void handleApplyDiscord({
                    enabled: checked,
                    client_id: discordClientIdInput,
                    show_timestamps: discordStatus.show_timestamps,
                  })
                }
              />
            </div>

            <div className="flex items-center justify-between gap-4">
              <div className="text-[14px] text-ink-muted">Show elapsed timestamps</div>
              <Switch
                aria-label="Show Discord elapsed timestamps"
                checked={discordStatus.show_timestamps}
                disabled={discordBusy}
                onCheckedChange={(checked) =>
                  void handleApplyDiscord({
                    enabled: discordStatus.enabled,
                    client_id: discordClientIdInput,
                    show_timestamps: checked,
                  })
                }
              />
            </div>

            <div className="flex flex-wrap items-center gap-3">
              <input
                type="text"
                aria-label="Discord Application ID"
                value={discordClientIdInput}
                onChange={(e) => setDiscordClientIdInput(e.target.value)}
                placeholder="Discord Application Client ID"
                className={controlClass}
              />
              <Button
                type="button"
                variant="secondary"
                size="sm"
                disabled={discordBusy}
                onClick={() =>
                  void handleApplyDiscord({
                    enabled: discordStatus.enabled,
                    client_id: discordClientIdInput,
                    show_timestamps: discordStatus.show_timestamps,
                  })
                }
              >
                Save Client ID
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={discordBusy}
                onClick={() => void handleTestDiscord()}
              >
                Test Discord
              </Button>
            </div>
            <p className="text-[12px] text-ink-muted">
              Works out of the box with the built-in Streambert Discord App ID while Discord Desktop
              is running. Optional: override with your own ID from{" "}
              <a
                href="https://discord.com/developers/applications"
                target="_blank"
                rel="noreferrer"
                className="text-brass underline-offset-2 hover:underline"
              >
                discord.com/developers/applications
              </a>
              .
            </p>
          </div>

          <div className="flex items-center justify-between gap-4">
            <div>
              <div className="text-[15px] font-medium text-ink">Gamepad Navigation</div>
              <div className="text-[13px] text-ink-muted">
                {connectedGamepads.length > 0
                  ? `Connected: ${connectedGamepads.join(", ")}`
                  : "Use D-pad or analog stick to move focus, A to select, B to go back, and LB/RB to switch tabs."}
              </div>
            </div>
            <Switch
              aria-label="Enable Gamepad Navigation"
              checked={gamepadEnabled}
              onCheckedChange={handleToggleGamepad}
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-4 border-t border-white/[0.06] pt-6">
            <div>
              <div className="text-[15px] font-medium text-ink">Local Watch History</div>
              <div className="text-[13px] text-ink-muted">
                {historyMessage ??
                  (watchHistoryCount > 0
                    ? `${watchHistoryCount} saved resume ${watchHistoryCount === 1 ? "entry" : "entries"} in Continue watching.`
                    : "No saved watch history on this device.")}
              </div>
            </div>
            <Button
              type="button"
              variant="secondary"
              size="sm"
              disabled={historyBusy || watchHistoryCount === 0}
              onClick={() => void handleClearWatchHistory()}
            >
              {historyBusy ? "Clearing..." : "Clear watch history"}
            </Button>
          </div>
        </section>

        <section ref={aboutRef} aria-label="About and Credits" className="flex flex-col gap-4 pt-10">
          <div className="flex items-baseline justify-between gap-4">
            <h2 className="font-display text-[20px] font-semibold text-ink">
              About & Credits
            </h2>
            <span className="text-[13px] text-ink-muted tabular-nums">
              v{bootstrap?.app_version ?? "0.2.0"}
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
