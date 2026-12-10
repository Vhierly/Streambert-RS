import { useEffect, useRef, useState } from "react";
import { Download, ExternalLink, RefreshCw, RotateCcw, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { DISCORD_APP_ICON_URL } from "@/lib/discord";
import { api, type DiagnosticLogExport } from "@/lib/ipc";
import { GITHUB_RELEASES_URL } from "@/lib/updater";
import { useAppUpdater, type UseAppUpdaterResult } from "@/lib/useAppUpdater";
import type {
  AppBackupExport,
  AppBackupPreview,
  AppBackupRestoreResult,
  LocalBackupEntry,
} from "@/types/backup";
import type {
  BootstrapStatus,
  DohProbeDto,
  DohProvider,
  DohSettings,
} from "@/types/catalog";
import type { ExternalPlayerInfo, FfmpegStatus, StremioAddon } from "@/types/player";
import type { DiscordRpcStatus, PrivacyBlockStats } from "@/types/privacy";
import {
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
  onBackupRestored?: () => void;
  updater?: UseAppUpdaterResult;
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
  onBackupRestored,
  updater,
}: SettingsPageProps) {
  const fallbackUpdater = useAppUpdater({ autoCheck: false });
  const activeUpdater = updater ?? fallbackUpdater;
  const updateState = activeUpdater.state;
  const currentAppVersion = bootstrap?.app_version ?? "0.5.4";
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
  const backupRef = useRef<HTMLElement | null>(null);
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
  const [testUrlInput, setTestUrlInput] = useState("");
  const [urlCheckResult, setUrlCheckResult] = useState<{ url: string; blocked: boolean } | null>(
    null,
  );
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
  const [discordTestNotice, setDiscordTestNotice] = useState<string | null>(null);
  const [discordBusy, setDiscordBusy] = useState(false);

  const [gamepadEnabled, setGamepadEnabledState] = useState<boolean>(() => isGamepadEnabled());
  const [connectedGamepads, setConnectedGamepads] = useState<string[]>(() =>
    getConnectedGamepadNames(),
  );
  const [historyBusy, setHistoryBusy] = useState(false);
  const [historyMessage, setHistoryMessage] = useState<string | null>(null);

  const [backupBusy, setBackupBusy] = useState(false);
  const [backupError, setBackupError] = useState<string | null>(null);
  const [exportResult, setExportResult] = useState<AppBackupExport | null>(null);
  const [backupJsonInput, setBackupJsonInput] = useState("");
  const [backupPreview, setBackupPreview] = useState<AppBackupPreview | null>(null);
  const [replaceExisting, setReplaceExisting] = useState(false);
  const [confirmUploadRestore, setConfirmUploadRestore] = useState(false);
  const [confirmLocalFile, setConfirmLocalFile] = useState<string | null>(null);
  const [restoreResult, setRestoreResult] = useState<AppBackupRestoreResult | null>(null);
  const [localBackups, setLocalBackups] = useState<LocalBackupEntry[]>([]);
  const [diagBusy, setDiagBusy] = useState(false);
  const [diagError, setDiagError] = useState<string | null>(null);
  const [diagResult, setDiagResult] = useState<DiagnosticLogExport | null>(null);

  useEffect(() => {
    let active = true;
    Promise.all([
      api.listStremioAddons().catch(() => []),
      api.detectExternalPlayers().catch(() => []),
      api.getFfmpegStatus().catch(() => ({ available: false, executable_path: null })),
      api.getPrivacyStats().catch(() => null),
      api.getDiscordRpcStatus().catch(() => null),
      api.listLocalBackups().catch(() => []),
    ]).then(([loadedAddons, players, ff, pStats, dStatus, backups]) => {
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
      setLocalBackups(backups);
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

  async function handleTestUrlFilter(event: React.FormEvent) {
    event.preventDefault();
    const candidate = testUrlInput.trim();
    if (!candidate) {
      return;
    }
    setPrivacyBusy(true);
    setPrivacyError(null);
    try {
      const blocked = await api.checkPrivacyUrl(candidate);
      const updated = await api.getPrivacyStats();
      setPrivacyStats(updated);
      setUrlCheckResult({ url: candidate, blocked });
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPrivacyBusy(false);
    }
  }

  async function handleApplyDiscord(nextSettings: {
    enabled: boolean;
    client_id: string;
    show_timestamps: boolean;
  }) {
    setDiscordBusy(true);
    setPrivacyError(null);
    setDiscordTestNotice(null);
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
    const wasEnabled = discordStatus.enabled;
    setDiscordBusy(true);
    setPrivacyError(null);
    setDiscordTestNotice(null);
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
        large_image: DISCORD_APP_ICON_URL,
        small_image: null,
        small_text: null,
        start_timestamp: Math.floor(Date.now() / 1000),
        end_timestamp: null,
      });
      if (!wasEnabled) {
        const restored = await api.setDiscordRpcSettings({
          enabled: false,
          client_id: tested.client_id,
          show_timestamps: discordStatus.show_timestamps,
        });
        setDiscordStatus({
          ...restored,
          last_error: tested.last_error,
        });
        setDiscordClientIdInput(restored.client_id);
      } else {
        setDiscordStatus(tested);
        setDiscordClientIdInput(tested.client_id);
      }
      setDiscordTestNotice(
        tested.connected
          ? "Connected to Discord Rich Presence IPC."
          : tested.last_error ?? "Discord desktop client not detected.",
      );
    } catch (err) {
      setPrivacyError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscordBusy(false);
    }
  }

  function handleToggleGamepad(next: boolean) {
    setGamepadEnabledState(next);
    persistGamepadEnabled(next);
  }

  async function refreshAfterBackupChange() {
    const [nextBoot, nextDoh, nextPrivacy, nextDiscord, backups, nextAddons] = await Promise.all([
      api.bootstrap().catch(() => null),
      api.getDohSettings().catch(() => null),
      api.getPrivacyStats().catch(() => null),
      api.getDiscordRpcStatus().catch(() => null),
      api.listLocalBackups().catch(() => []),
      api.listStremioAddons().catch(() => null),
    ]);
    if (nextBoot) {
      onBootstrapUpdated(nextBoot);
    }
    if (nextDoh) {
      setDoh(nextDoh);
      setCustomUrlInput(nextDoh.custom_url);
      setActiveServer(resolveDisplayEndpoint(nextDoh));
      onDohUpdated(nextDoh);
    }
    if (nextPrivacy) {
      setPrivacyStats(nextPrivacy);
    }
    if (nextDiscord) {
      setDiscordStatus(nextDiscord);
      setDiscordClientIdInput(nextDiscord.client_id);
    }
    if (nextAddons) {
      setAddons(nextAddons);
    }
    setLocalBackups(backups);
    onBackupRestored?.();
  }

  async function handleExportBackup() {
    setBackupBusy(true);
    setBackupError(null);
    setRestoreResult(null);
    try {
      const exported = await api.exportAppBackup();
      setExportResult(exported);
      if (typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
        const blob = new Blob([exported.backup_json], { type: "application/json" });
        const url = URL.createObjectURL(blob);
        const anchor = document.createElement("a");
        anchor.href = url;
        anchor.download = exported.file_name;
        document.body.appendChild(anchor);
        anchor.click();
        anchor.remove();
        URL.revokeObjectURL(url);
      }
      const backups = await api.listLocalBackups().catch(() => []);
      setLocalBackups(backups);
    } catch (err) {
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  }

  async function handleBackupFileSelect(event: React.ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) {
      return;
    }
    setBackupBusy(true);
    setBackupError(null);
    setBackupPreview(null);
    setConfirmUploadRestore(false);
    setRestoreResult(null);
    try {
      const text = await file.text();
      setBackupJsonInput(text);
      const preview = await api.previewAppBackup(text);
      setBackupPreview(preview);
    } catch (err) {
      setBackupJsonInput("");
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
      event.target.value = "";
    }
  }

  async function handleConfirmUploadRestore() {
    if (!backupJsonInput || !backupPreview) {
      return;
    }
    setBackupBusy(true);
    setBackupError(null);
    try {
      const res = await api.restoreAppBackup(backupJsonInput, replaceExisting);
      setRestoreResult(res);
      setConfirmUploadRestore(false);
      await refreshAfterBackupChange();
    } catch (err) {
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  }

  async function handleConfirmLocalRestore(fileName: string) {
    setBackupBusy(true);
    setBackupError(null);
    try {
      const res = await api.restoreLocalBackup(fileName, replaceExisting);
      setRestoreResult(res);
      setConfirmLocalFile(null);
      await refreshAfterBackupChange();
    } catch (err) {
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  }

  async function handleExportDiagnosticLogs() {
    setDiagBusy(true);
    setDiagError(null);
    try {
      const exported = await api.exportDiagnosticLogs();
      setDiagResult(exported);
      if (typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
        const blob = new Blob([exported.logs_text], { type: "text/plain" });
        const url = URL.createObjectURL(blob);
        const anchor = document.createElement("a");
        anchor.href = url;
        anchor.download = exported.file_name;
        document.body.appendChild(anchor);
        anchor.click();
        anchor.remove();
        URL.revokeObjectURL(url);
      }
    } catch (err) {
      setDiagError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiagBusy(false);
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
            onClick={() => jumpTo(backupRef.current)}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            Backup & Restore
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
              onCheckedChange={(checked) =>
                void applyDoh({
                  ...doh,
                  enabled: checked,
                  custom_url: doh.provider === "custom" ? customUrlInput : doh.custom_url,
                })
              }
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
            <form
              onSubmit={(e) => {
                e.preventDefault();
                void applyDoh({
                  ...doh,
                  enabled: true,
                  provider: "custom",
                  custom_url: customUrlInput,
                });
              }}
              className="flex flex-wrap items-end gap-3"
            >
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
              <Button type="submit" variant="primary" disabled={dohBusy}>
                Save custom URL
              </Button>
            </form>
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

          <div
            aria-label="DNS-over-HTTPS Scope"
            className="rounded-[4px] border border-white/[0.08] bg-surface/60 p-4 space-y-3"
          >
            <div className="text-[13px] font-semibold text-ink">DNS-over-HTTPS Scope</div>
            <div className="grid gap-4 sm:grid-cols-2 text-[12.5px]">
              <div className="space-y-1">
                <div className="font-medium text-emerald-400">Protected by Rust DoH</div>
                <p className="text-ink-muted">
                  TMDB catalog &amp; search, AniList season &amp; sync APIs, Stremio addon
                  manifests/streams, OpenSubtitles lookups, HTTP/HLS downloads, and OAuth cloud
                  sync.
                </p>
              </div>
              <div className="space-y-1">
                <div className="font-medium text-amber-300">Outside Rust DoH (Direct / OS DNS)</div>
                <p className="text-ink-muted">
                  WebView2 video playback, poster images, YouTube trailer embeds, and BitTorrent
                  P2P swarm/DHT peer traffic.
                </p>
              </div>
            </div>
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

            <form onSubmit={(e) => void handleTestUrlFilter(e)} className="flex flex-wrap items-center gap-3">
              <input
                type="url"
                aria-label="Test URL against privacy filter"
                value={testUrlInput}
                onChange={(e) => setTestUrlInput(e.target.value)}
                placeholder="https://doubleclick.net/ad.mp4"
                className={controlClass}
              />
              <Button type="submit" variant="ghost" size="sm" disabled={privacyBusy}>
                Test URL filter
              </Button>
              {urlCheckResult ? (
                <span
                  className={`text-[12px] font-medium ${
                    urlCheckResult.blocked ? "text-amber-300" : "text-emerald-400"
                  }`}
                >
                  {urlCheckResult.blocked ? "Blocked by filter" : "Allowed"}
                </span>
              ) : null}
            </form>

            {privacyStats.recent_blocked.length > 0 ? (
              <div className="rounded-[4px] border border-white/[0.08] bg-surface/50 p-3 space-y-1.5">
                <div className="text-[12px] font-semibold uppercase tracking-wide text-ink-muted">
                  Recent blocked domains
                </div>
                <div className="max-h-32 divide-y divide-white/[0.06] overflow-y-auto text-[12px]">
                  {privacyStats.recent_blocked.map((entry, idx) => (
                    <div
                      key={`${entry.domain}-${entry.blocked_at}-${idx}`}
                      className="flex items-center justify-between gap-3 py-1.5"
                    >
                      <span className="truncate font-medium text-ink">{entry.domain}</span>
                      <span className="shrink-0 text-ink-muted">{entry.reason}</span>
                    </div>
                  ))}
                </div>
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
            {discordTestNotice ? (
              <p className="text-[12px] text-ink-muted">{discordTestNotice}</p>
            ) : null}
            <p className="text-[12px] text-ink-muted">
              Works out of the box with the built-in Streambert Discord App ID while Discord Desktop
              is running. Optional: override with your own ID from{" "}
              <a
                href="https://discord.com/developers/applications"
                target="_blank"
                rel="noopener noreferrer"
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

        <section
          ref={backupRef}
          aria-label="Backup and Restore"
          className="flex flex-col gap-6 py-10"
        >
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div>
              <h2 className="font-display text-[20px] font-semibold text-ink">
                Backup &amp; Restore
              </h2>
              <p className="mt-1 text-[15px] text-ink-muted">
                Export settings, Library 2.0 entries, and collections as a SHA-256 verified JSON
                archive. API keys and OAuth tokens stay encrypted in your OS keychain and are never
                included.
              </p>
            </div>
            <Button
              type="button"
              variant="primary"
              size="sm"
              disabled={backupBusy}
              onClick={() => void handleExportBackup()}
            >
              <Download size={14} aria-hidden="true" />
              <span>{backupBusy ? "Working..." : "Export Backup JSON"}</span>
            </Button>
          </div>

          {backupError ? (
            <div
              role="alert"
              className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
            >
              {backupError}
            </div>
          ) : null}

          {exportResult ? (
            <div className="rounded-[4px] border border-emerald-400/30 bg-emerald-500/10 px-4 py-3 text-[13px] text-emerald-200 space-y-1">
              <div className="font-medium">
                Exported {exportResult.file_name} ({exportResult.library_entries_count} library
                entries, {exportResult.collections_count} collections)
              </div>
              <div className="text-[12px] text-emerald-300/80 break-all tabular-nums">
                SHA-256: {exportResult.sha256}
              </div>
              <div className="text-[12px] text-emerald-300/80 break-all">
                Saved to: {exportResult.saved_path}
              </div>
            </div>
          ) : null}

          {restoreResult ? (
            <div className="rounded-[4px] border border-brass/40 bg-brass/10 px-4 py-3 text-[13px] text-ink space-y-1">
              <div className="font-medium text-brass">
                Restored {restoreResult.settings_restored} setting groups,{" "}
                {restoreResult.library_entries_restored} library entries, and{" "}
                {restoreResult.collections_restored} collections.
              </div>
              <div className="text-[12px] text-ink-muted break-all">
                Safety backup saved: {restoreResult.safety_backup_path}
              </div>
            </div>
          ) : null}

          <div className="rounded-[4px] border border-white/[0.08] bg-surface/50 p-4 space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="text-[14px] font-medium text-ink">Restore mode</div>
              <div
                role="radiogroup"
                aria-label="Restore mode"
                className="inline-flex rounded-[4px] border border-white/15 bg-void p-0.5"
              >
                <button
                  type="button"
                  role="radio"
                  aria-checked={!replaceExisting}
                  onClick={() => setReplaceExisting(false)}
                  className={`rounded-[3px] px-3 py-1 text-[12px] font-medium transition-colors ${
                    !replaceExisting ? "bg-brass text-void" : "text-ink-muted hover:text-ink"
                  }`}
                >
                  Merge (keep existing)
                </button>
                <button
                  type="button"
                  role="radio"
                  aria-checked={replaceExisting}
                  onClick={() => setReplaceExisting(true)}
                  className={`rounded-[3px] px-3 py-1 text-[12px] font-medium transition-colors ${
                    replaceExisting ? "bg-brass text-void" : "text-ink-muted hover:text-ink"
                  }`}
                >
                  Full Replace
                </button>
              </div>
            </div>

            {replaceExisting ? (
              <p className="rounded-[4px] border border-amber-400/30 bg-amber-500/10 px-3 py-2 text-[12px] text-amber-200">
                Full Replace removes existing library entries, collections, and non-secret settings
                not present in the backup after saving an automatic safety backup first.
              </p>
            ) : null}

            <div className="space-y-3 border-t border-white/[0.06] pt-3">
              <label className="flex flex-col gap-2">
                <span className="text-[13px] font-medium text-ink">
                  Restore from backup JSON file
                </span>
                <input
                  type="file"
                  aria-label="Choose backup JSON file"
                  accept=".json,application/json"
                  disabled={backupBusy}
                  onChange={(e) => void handleBackupFileSelect(e)}
                  className="text-[12px] text-ink-muted file:mr-3 file:rounded-[4px] file:border file:border-white/15 file:bg-void file:px-3 file:py-1.5 file:text-[12px] file:text-ink"
                />
              </label>

              {backupPreview ? (
                <div className="rounded-[4px] border border-white/10 bg-void/70 p-3 space-y-2 text-[12.5px]">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-medium text-ink">
                      Backup v{backupPreview.version} • {backupPreview.exported_at}
                    </span>
                    <span
                      className={`rounded-[4px] border px-2 py-0.5 text-[11px] font-medium ${
                        backupPreview.sha256_verified
                          ? "border-emerald-400/35 bg-emerald-500/10 text-emerald-300"
                          : "border-amber-400/35 bg-amber-500/10 text-amber-200"
                      }`}
                    >
                      {backupPreview.sha256_verified
                        ? "Checksum verified"
                        : "Checksum unverified"}
                    </span>
                  </div>
                  <div className="text-ink-muted tabular-nums">
                    {backupPreview.settings_count} settings •{" "}
                    {backupPreview.library_entries_count} library entries •{" "}
                    {backupPreview.collections_count} collections
                    {backupPreview.has_download_settings ? " • includes download settings" : ""}
                  </div>
                  <div className="flex flex-wrap items-center gap-2 pt-1">
                    {!confirmUploadRestore ? (
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        disabled={backupBusy}
                        onClick={() => setConfirmUploadRestore(true)}
                      >
                        <RotateCcw size={13} aria-hidden="true" />
                        <span>Restore Backup</span>
                      </Button>
                    ) : (
                      <>
                        <Button
                          type="button"
                          variant="danger"
                          size="sm"
                          disabled={backupBusy}
                          onClick={() => void handleConfirmUploadRestore()}
                        >
                          Confirm Restore ({replaceExisting ? "Full Replace" : "Merge"})
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          disabled={backupBusy}
                          onClick={() => setConfirmUploadRestore(false)}
                        >
                          Cancel
                        </Button>
                      </>
                    )}
                  </div>
                </div>
              ) : null}
            </div>

            <div className="space-y-2 border-t border-white/[0.06] pt-3">
              <div className="text-[13px] font-medium text-ink">Local safety backups</div>
              {localBackups.length === 0 ? (
                <p className="text-[12px] text-ink-muted">No local backups saved yet.</p>
              ) : (
                <div className="divide-y divide-white/[0.06] border-y border-white/[0.06]">
                  {localBackups.map((item) => (
                    <div
                      key={item.file_name}
                      className="flex flex-wrap items-center justify-between gap-3 py-2 text-[12.5px]"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-medium text-ink">{item.file_name}</div>
                        <div className="text-[11.5px] text-ink-muted tabular-nums">
                          {item.size_bytes} B • {item.modified_at}
                        </div>
                      </div>
                      <div className="flex items-center gap-2">
                        {confirmLocalFile === item.file_name ? (
                          <>
                            <Button
                              type="button"
                              variant="danger"
                              size="sm"
                              disabled={backupBusy}
                              onClick={() => void handleConfirmLocalRestore(item.file_name)}
                            >
                              Confirm Restore
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              disabled={backupBusy}
                              onClick={() => setConfirmLocalFile(null)}
                            >
                              Cancel
                            </Button>
                          </>
                        ) : (
                          <Button
                            type="button"
                            variant="secondary"
                            size="sm"
                            disabled={backupBusy}
                            onClick={() => setConfirmLocalFile(item.file_name)}
                          >
                            Restore
                          </Button>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        </section>

        <section ref={aboutRef} aria-label="About and Credits" className="flex flex-col gap-4 pt-10">
          <div className="flex items-baseline justify-between gap-4">
            <h2 className="font-display text-[20px] font-semibold text-ink">
              About & Credits
            </h2>
            <span className="text-[13px] text-ink-muted tabular-nums">
              v{currentAppVersion}
            </span>
          </div>

          <div className="space-y-3 rounded-[4px] border border-white/[0.08] bg-surface/60 p-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <div className="text-[15px] font-medium text-ink">Software Updates</div>
                <div className="text-[12.5px] text-ink-muted">
                  Current version v{currentAppVersion} • Checks GitHub Releases
                </div>
              </div>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                disabled={
                  updateState.status === "checking" ||
                  updateState.status === "downloading" ||
                  updateState.status === "installing"
                }
                onClick={() => void activeUpdater.checkNow({ silent: false })}
              >
                <RefreshCw
                  size={14}
                  className={updateState.status === "checking" ? "animate-spin" : undefined}
                  aria-hidden="true"
                />
                <span>
                  {updateState.status === "checking" ? "Checking..." : "Check for Updates"}
                </span>
              </Button>
            </div>

            {updateState.status === "available" && updateState.info ? (
              <div className="space-y-3 border-t border-white/[0.06] pt-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="text-[14px] font-medium text-ink">
                    Update available: v{updateState.info.version}
                  </div>
                  {updateState.info.date ? (
                    <span className="text-[12px] text-ink-muted tabular-nums">
                      {updateState.info.date}
                    </span>
                  ) : null}
                </div>
                {updateState.info.body ? (
                  <pre className="max-h-36 overflow-y-auto whitespace-pre-wrap rounded-[4px] border border-white/[0.06] bg-void/60 p-3 text-[12px] leading-relaxed text-ink-muted">
                    {updateState.info.body}
                  </pre>
                ) : null}
                <div className="flex flex-wrap items-center gap-2">
                  <Button
                    type="button"
                    size="sm"
                    onClick={() => void activeUpdater.installUpdate()}
                  >
                    <Download size={14} aria-hidden="true" />
                    <span>Download & Install</span>
                  </Button>
                </div>
              </div>
            ) : null}

            {(updateState.status === "downloading" || updateState.status === "installing") &&
            updateState.info ? (
              <div className="space-y-2 border-t border-white/[0.06] pt-3">
                <div className="flex items-center justify-between text-[12.5px] text-ink-muted tabular-nums">
                  <span>
                    {updateState.status === "installing"
                      ? `Installing v${updateState.info.version}...`
                      : `Downloading v${updateState.info.version}...`}
                  </span>
                  <span>
                    {updateState.progress?.percent !== null &&
                    updateState.progress?.percent !== undefined
                      ? `${updateState.progress.percent}%`
                      : "In progress"}
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
                  <div
                    className="h-full bg-brass transition-all duration-150"
                    style={{
                      width: `${updateState.progress?.percent ?? 15}%`,
                    }}
                  />
                </div>
                {updateState.progress ? (
                  <div className="text-[11.5px] text-ink-muted tabular-nums">
                    {(updateState.progress.downloadedBytes / (1024 * 1024)).toFixed(2)} MB
                    {updateState.progress.totalBytes
                      ? ` / ${(updateState.progress.totalBytes / (1024 * 1024)).toFixed(2)} MB`
                      : ""}
                  </div>
                ) : null}
              </div>
            ) : null}

            {updateState.status === "ready-to-restart" && updateState.info ? (
              <div className="flex flex-wrap items-center justify-between gap-3 border-t border-white/[0.06] pt-3">
                <span className="text-[13px] text-emerald-300">
                  Update v{updateState.info.version} installed. Restart to apply.
                </span>
                <Button
                  type="button"
                  size="sm"
                  onClick={() => void activeUpdater.restartNow()}
                >
                  <RotateCcw size={14} aria-hidden="true" />
                  <span>Restart Now</span>
                </Button>
              </div>
            ) : null}

            {updateState.status === "up-to-date" ? (
              <div className="border-t border-white/[0.06] pt-2.5 text-[12.5px] text-emerald-300">
                You are running the latest version.
              </div>
            ) : null}

            {(updateState.status === "error" || updateState.status === "unsupported") &&
            updateState.error ? (
              <div
                role="alert"
                className="flex flex-wrap items-center justify-between gap-2 rounded-[4px] border border-amber-400/25 bg-amber-500/10 px-3 py-2 text-[12.5px] text-amber-200"
              >
                <span>{updateState.error}</span>
                <a
                  href={GITHUB_RELEASES_URL}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex items-center gap-1 font-medium text-brass hover:underline"
                >
                  <span>GitHub Releases</span>
                  <ExternalLink size={12} aria-hidden="true" />
                </a>
              </div>
            ) : null}
          </div>

          <div className="space-y-3 rounded-[4px] border border-white/[0.08] bg-surface/60 p-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <div className="text-[15px] font-medium text-ink">Diagnostic Logs</div>
                <div className="text-[12.5px] text-ink-muted">
                  Export redacted rotating logs for troubleshooting. Tokens and API keys are
                  stripped automatically.
                </div>
              </div>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                disabled={diagBusy}
                onClick={() => void handleExportDiagnosticLogs()}
              >
                <Download size={14} aria-hidden="true" />
                <span>{diagBusy ? "Exporting..." : "Export Diagnostic Logs"}</span>
              </Button>
            </div>

            {diagError ? (
              <div
                role="alert"
                className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-3 py-2 text-[12.5px] text-red-300"
              >
                {diagError}
              </div>
            ) : null}

            {diagResult ? (
              <div className="space-y-2 border-t border-white/[0.06] pt-3 text-[12px]">
                <div className="font-medium text-emerald-300">
                  Exported {diagResult.file_name} ({diagResult.line_count} lines across{" "}
                  {diagResult.file_count} {diagResult.file_count === 1 ? "file" : "files"})
                </div>
                <div className="text-ink-muted break-all">
                  Logs folder: {diagResult.logs_dir}
                </div>
                <div className="text-ink-muted break-all">
                  Saved to: {diagResult.saved_path}
                </div>
                <pre className="max-h-40 overflow-y-auto whitespace-pre-wrap rounded-[4px] border border-white/[0.06] bg-void/60 p-3 text-[11.5px] leading-relaxed text-ink-muted">
                  {diagResult.logs_text}
                </pre>
              </div>
            ) : null}
          </div>

          <p className="text-[15px] leading-relaxed text-ink-muted">
            Streambert-RS runs locally on your machine with zero telemetry and OS keychain secret
            encryption. Built in Rust with Tauri v2 and React.
          </p>

          <div className="flex flex-col gap-2.5 pt-2 text-[15px]">
            <a
              href="https://github.com/truelockmc/streambert"
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-2 text-ink transition-colors duration-150 hover:text-brass"
            >
              <span>truelockmc/streambert (Original Streambert)</span>
              <ExternalLink size={14} aria-hidden="true" />
            </a>
            <a
              href="https://github.com/Vhierly/streambert"
              target="_blank"
              rel="noopener noreferrer"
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
