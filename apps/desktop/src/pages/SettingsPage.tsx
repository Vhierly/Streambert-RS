import { useEffect, useRef, useState, type SetStateAction } from "react";
import { api } from "@/lib/ipc";
import { useAppUpdater, type UseAppUpdaterResult } from "@/lib/useAppUpdater";
import type { LocalBackupEntry } from "@/types/backup";
import type { BootstrapStatus, DohSettings } from "@/types/catalog";
import type { ScrobbleSettings } from "@/types/library";
import type { ExternalPlayerInfo, FfmpegStatus, StremioAddon } from "@/types/player";
import type { DiscordRpcStatus, PrivacyBlockStats } from "@/types/privacy";
import { AboutSection } from "./settings/AboutSection";
import { BackupRestoreSection } from "./settings/BackupRestoreSection";
import { GeneralSection } from "./settings/GeneralSection";
import { NetworkSection } from "./settings/NetworkSection";
import { PlayerAddonsSection } from "./settings/PlayerAddonsSection";
import { PrivacyExperienceSection } from "./settings/PrivacyExperienceSection";
import { DEFAULT_DOH, errorMessage } from "./settings/shared";

interface SettingsPageProps {
  bootstrap: BootstrapStatus | null;
  onBootstrapUpdated: (next: BootstrapStatus) => void;
  onDohUpdated: (next: DohSettings) => void;
  onOpenTokenModal: () => void;
  watchHistoryCount?: number;
  onWatchHistoryCleared?: () => void;
  onBackupRestored?: () => void;
  updater?: UseAppUpdaterResult;
  onOpenShortcuts?: () => void;
}

export function SettingsPage({
  bootstrap,
  onBootstrapUpdated,
  onDohUpdated,
  onOpenTokenModal,
  watchHistoryCount = 0,
  onWatchHistoryCleared,
  onBackupRestored,
  updater,
  onOpenShortcuts,
}: SettingsPageProps) {
  const fallbackUpdater = useAppUpdater({ autoCheck: false });
  const activeUpdater = updater ?? fallbackUpdater;
  const currentAppVersion = bootstrap?.app_version ?? "1.0.0";

  const [doh, setDoh] = useState<DohSettings>(bootstrap?.doh ?? DEFAULT_DOH);
  const lastBootstrapDohRef = useRef<string | null>(null);
  const [addons, setAddons] = useState<StremioAddon[]>([]);
  const [externalPlayers, setExternalPlayers] = useState<ExternalPlayerInfo[]>([]);
  const [ffmpegStatus, setFfmpegStatus] = useState<FfmpegStatus | null>(null);
  const [scrobbleSettings, setScrobbleSettings] = useState<ScrobbleSettings>({
    completion_threshold_pct: 85,
    auto_update_library: true,
    auto_scrobble_anilist: false,
    auto_scrobble_trakt: false,
  });
  const [scrobbleLoaded, setScrobbleLoaded] = useState(false);
  const scrobbleTouchedRef = useRef(false);
  function updateScrobbleSettingsFromSection(next: SetStateAction<ScrobbleSettings>) {
    scrobbleTouchedRef.current = true;
    setScrobbleSettings(next);
  }
  const [privacyStats, setPrivacyStats] = useState<PrivacyBlockStats>({
    enabled: true,
    blocked_total: 0,
    builtin_rule_count: 45,
    custom_domains: [],
    recent_blocked: [],
  });
  const [discordStatus, setDiscordStatus] = useState<DiscordRpcStatus>({
    enabled: false,
    connected: false,
    client_id: "1522558650076627076",
    show_timestamps: true,
    current_activity: null,
    last_error: null,
  });
  const [localBackups, setLocalBackups] = useState<LocalBackupEntry[]>([]);
  const [localBackupsLoading, setLocalBackupsLoading] = useState(true);
  const [localBackupsError, setLocalBackupsError] = useState<string | null>(null);

  const generalRef = useRef<HTMLElement | null>(null);
  const networkRef = useRef<HTMLElement | null>(null);
  const playerRef = useRef<HTMLElement | null>(null);
  const privacyRef = useRef<HTMLElement | null>(null);
  const backupRef = useRef<HTMLElement | null>(null);
  const aboutRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    let active = true;
    Promise.all([
      api.listStremioAddons().catch(() => []),
      api.detectExternalPlayers().catch(() => []),
      api.getFfmpegStatus().catch(() => ({ available: false, executable_path: null })),
      api.getPrivacyStats().catch(() => null),
      api.getDiscordRpcStatus().catch(() => null),
      api.getScrobbleSettings().catch(() => null),
    ]).then(([loadedAddons, players, ff, pStats, dStatus, loadedScrobble]) => {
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
      }
      if (loadedScrobble && !scrobbleTouchedRef.current) {
        setScrobbleSettings(loadedScrobble);
      }
      setScrobbleLoaded(true);
    });

    api
      .listLocalBackups()
      .then((backups) => {
        if (!active) {
          return;
        }
        setLocalBackups(backups);
        setLocalBackupsError(null);
      })
      .catch((err: unknown) => {
        if (active) {
          setLocalBackupsError(errorMessage(err));
        }
      })
      .finally(() => {
        if (active) {
          setLocalBackupsLoading(false);
        }
      });

    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    const next = bootstrap?.doh;
    if (!next) {
      return;
    }
    const key = JSON.stringify([next.enabled, next.provider, next.custom_url]);
    if (lastBootstrapDohRef.current === key) {
      return;
    }
    lastBootstrapDohRef.current = key;
    setDoh(next);
  }, [bootstrap]);

  function jumpTo(target: HTMLElement | null) {
    target?.scrollIntoView?.({ behavior: "smooth" });
  }

  async function reloadLocalBackups() {
    setLocalBackupsLoading(true);
    try {
      const backups = await api.listLocalBackups();
      setLocalBackups(backups);
      setLocalBackupsError(null);
    } catch (err) {
      setLocalBackupsError(errorMessage(err));
    } finally {
      setLocalBackupsLoading(false);
    }
  }

  async function refreshAfterBackupChange() {
    const [nextBoot, nextDoh, nextPrivacy, nextDiscord, backupsResult, nextAddons, nextScrobble] =
      await Promise.all([
        api.bootstrap().catch(() => null),
        api.getDohSettings().catch(() => null),
        api.getPrivacyStats().catch(() => null),
        api.getDiscordRpcStatus().catch(() => null),
        api.listLocalBackups().then(
          (backups) => ({ ok: true as const, backups }),
          (err: unknown) => ({ ok: false as const, error: errorMessage(err) }),
        ),
        api.listStremioAddons().catch(() => null),
        api.getScrobbleSettings().catch(() => null),
      ]);
    if (nextBoot) {
      onBootstrapUpdated(nextBoot);
    }
    if (nextDoh) {
      setDoh(nextDoh);
      onDohUpdated(nextDoh);
    }
    if (nextPrivacy) {
      setPrivacyStats(nextPrivacy);
    }
    if (nextDiscord) {
      setDiscordStatus(nextDiscord);
    }
    if (nextAddons) {
      setAddons(nextAddons);
    }
    if (nextScrobble) {
      setScrobbleSettings(nextScrobble);
    }
    if (backupsResult.ok) {
      setLocalBackups(backupsResult.backups);
      setLocalBackupsError(null);
    } else {
      setLocalBackupsError(backupsResult.error);
    }
    onBackupRestored?.();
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
          <button
            type="button"
            onClick={() => onOpenShortcuts?.()}
            className="text-left text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            Keyboard shortcuts
          </button>
        </nav>
      </aside>

      <div className="flex max-w-2xl flex-col divide-y divide-white/[0.08]">
        <GeneralSection
          sectionRef={generalRef}
          bootstrap={bootstrap}
          onBootstrapUpdated={onBootstrapUpdated}
          onOpenTokenModal={onOpenTokenModal}
        />

        <NetworkSection
          sectionRef={networkRef}
          doh={doh}
          setDoh={setDoh}
          onDohUpdated={onDohUpdated}
        />

        <PlayerAddonsSection
          sectionRef={playerRef}
          addons={addons}
          setAddons={setAddons}
          externalPlayers={externalPlayers}
          setExternalPlayers={setExternalPlayers}
          ffmpegStatus={ffmpegStatus}
          setFfmpegStatus={setFfmpegStatus}
          scrobbleSettings={scrobbleSettings}
          setScrobbleSettings={updateScrobbleSettingsFromSection}
          scrobbleLoaded={scrobbleLoaded}
        />

        <PrivacyExperienceSection
          sectionRef={privacyRef}
          privacyStats={privacyStats}
          setPrivacyStats={setPrivacyStats}
          discordStatus={discordStatus}
          setDiscordStatus={setDiscordStatus}
          watchHistoryCount={watchHistoryCount}
          onWatchHistoryCleared={onWatchHistoryCleared}
        />

        <BackupRestoreSection
          sectionRef={backupRef}
          localBackups={localBackups}
          localBackupsLoading={localBackupsLoading}
          localBackupsError={localBackupsError}
          onReloadLocalBackups={reloadLocalBackups}
          refreshAfterBackupChange={refreshAfterBackupChange}
        />

        <AboutSection
          sectionRef={aboutRef}
          currentAppVersion={currentAppVersion}
          activeUpdater={activeUpdater}
        />
      </div>
    </div>
  );
}
