import { useEffect, useRef, useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import { Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { DISCORD_APP_ICON_URL } from "@/lib/discord";
import {
  getConnectedGamepadNames,
  isGamepadEnabled,
  setGamepadEnabled as persistGamepadEnabled,
} from "@/lib/gamepad";
import { api } from "@/lib/ipc";
import {
  loadNotificationPreferences,
  NOTIFICATION_PREFS_EVENT_NAME,
  saveNotificationPreferences,
  sendDesktopNotification,
  type NotificationPreferences,
} from "@/lib/notifications";
import type { DiscordRpcStatus, PrivacyBlockStats } from "@/types/privacy";
import { controlClass } from "./shared";

interface PrivacyExperienceSectionProps {
  sectionRef: RefObject<HTMLElement>;
  privacyStats: PrivacyBlockStats;
  setPrivacyStats: Dispatch<SetStateAction<PrivacyBlockStats>>;
  discordStatus: DiscordRpcStatus;
  setDiscordStatus: Dispatch<SetStateAction<DiscordRpcStatus>>;
  watchHistoryCount: number;
  onWatchHistoryCleared?: () => void;
}

export function PrivacyExperienceSection({
  sectionRef,
  privacyStats,
  setPrivacyStats,
  discordStatus,
  setDiscordStatus,
  watchHistoryCount,
  onWatchHistoryCleared,
}: PrivacyExperienceSectionProps) {
  const [customDomainInput, setCustomDomainInput] = useState("");
  const [testUrlInput, setTestUrlInput] = useState("");
  const [urlCheckResult, setUrlCheckResult] = useState<{ url: string; blocked: boolean } | null>(
    null,
  );
  const [privacyBusy, setPrivacyBusy] = useState(false);
  const [privacyError, setPrivacyError] = useState<string | null>(null);

  const [discordClientIdInput, setDiscordClientIdInput] = useState(discordStatus.client_id);
  const discordClientIdInputRef = useRef(discordStatus.client_id);
  const savedDiscordClientIdRef = useRef(discordStatus.client_id);
  const discordClientIdFocusedRef = useRef(false);
  const [discordTestNotice, setDiscordTestNotice] = useState<string | null>(null);
  const [discordBusy, setDiscordBusy] = useState(false);

  const [gamepadEnabled, setGamepadEnabledState] = useState<boolean>(() => isGamepadEnabled());
  const [connectedGamepads, setConnectedGamepads] = useState<string[]>(() =>
    getConnectedGamepadNames(),
  );
  const [notificationPrefs, setNotificationPrefs] = useState<NotificationPreferences>(() =>
    loadNotificationPreferences(),
  );
  const [notificationNotice, setNotificationNotice] = useState<string | null>(null);
  const [historyBusy, setHistoryBusy] = useState(false);
  const [historyMessage, setHistoryMessage] = useState<string | null>(null);

  function updateDiscordClientIdDraft(value: string) {
    discordClientIdInputRef.current = value;
    setDiscordClientIdInput(value);
  }

  useEffect(() => {
    const persisted = discordStatus.client_id;
    if (persisted === savedDiscordClientIdRef.current) {
      return;
    }
    const wasDirty = discordClientIdInputRef.current !== savedDiscordClientIdRef.current;
    savedDiscordClientIdRef.current = persisted;
    if (discordClientIdFocusedRef.current || wasDirty) {
      return;
    }
    updateDiscordClientIdDraft(persisted);
  }, [discordStatus.client_id]);

  useEffect(() => {
    function syncPads() {
      setConnectedGamepads(getConnectedGamepadNames());
    }
    window.addEventListener("gamepadconnected", syncPads);
    window.addEventListener("gamepaddisconnected", syncPads);
    return () => {
      window.removeEventListener("gamepadconnected", syncPads);
      window.removeEventListener("gamepaddisconnected", syncPads);
    };
  }, []);

  useEffect(() => {
    function syncNotificationPrefs() {
      setNotificationPrefs(loadNotificationPreferences());
    }
    window.addEventListener(NOTIFICATION_PREFS_EVENT_NAME, syncNotificationPrefs);
    window.addEventListener("storage", syncNotificationPrefs);
    return () => {
      window.removeEventListener(NOTIFICATION_PREFS_EVENT_NAME, syncNotificationPrefs);
      window.removeEventListener("storage", syncNotificationPrefs);
    };
  }, []);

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
      savedDiscordClientIdRef.current = next.client_id;
      updateDiscordClientIdDraft(next.client_id);
      setDiscordStatus(next);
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
    let tested: DiscordRpcStatus | null = null;
    let testError: unknown = null;
    try {
      await api.setDiscordRpcSettings({
        enabled: true,
        client_id: discordClientIdInput,
        show_timestamps: discordStatus.show_timestamps,
      });
      tested = await api.updateDiscordActivity({
        details: "Idling",
        state: "Browsing Streambert-RS",
        large_text: "Streambert-RS",
        large_image: DISCORD_APP_ICON_URL,
        small_image: null,
        small_text: null,
        start_timestamp: Math.floor(Date.now() / 1000),
        end_timestamp: null,
      });
    } catch (err) {
      testError = err;
    }

    if (!wasEnabled) {
      try {
        const restored = await api.setDiscordRpcSettings({
          enabled: false,
          client_id: tested?.client_id ?? discordClientIdInput,
          show_timestamps: discordStatus.show_timestamps,
        });
        savedDiscordClientIdRef.current = restored.client_id;
        updateDiscordClientIdDraft(restored.client_id);
        setDiscordStatus({
          ...restored,
          last_error: tested?.last_error ?? restored.last_error,
        });
      } catch (restoreErr) {
        const restoreMessage =
          restoreErr instanceof Error ? restoreErr.message : String(restoreErr);
        const testMessage =
          testError === null
            ? null
            : testError instanceof Error
              ? testError.message
              : String(testError);
        setPrivacyError(
          testMessage
            ? `${testMessage}; failed to restore disabled Discord RPC state: ${restoreMessage}`
            : `Failed to restore disabled Discord RPC state: ${restoreMessage}`,
        );
        setDiscordBusy(false);
        return;
      }
    }

    if (testError !== null) {
      setPrivacyError(testError instanceof Error ? testError.message : String(testError));
      setDiscordBusy(false);
      return;
    }

    if (tested) {
      if (wasEnabled) {
        savedDiscordClientIdRef.current = tested.client_id;
        updateDiscordClientIdDraft(tested.client_id);
        setDiscordStatus(tested);
      }
      setDiscordTestNotice(
        tested.connected
          ? "Connected to Discord Rich Presence IPC."
          : tested.last_error ?? "Discord desktop client not detected.",
      );
    }
    setDiscordBusy(false);
  }

  function handleToggleGamepad(next: boolean) {
    setGamepadEnabledState(next);
    persistGamepadEnabled(next);
  }

  function handleUpdateNotificationPrefs(patch: Partial<NotificationPreferences>) {
    setNotificationNotice(null);
    const saved = saveNotificationPreferences({
      ...notificationPrefs,
      ...patch,
    });
    setNotificationPrefs(saved);
  }

  async function handleTestNotification() {
    setNotificationNotice(null);
    const sent = await sendDesktopNotification({
      title: "Streambert-RS",
      body: "Desktop notifications are active.",
      category: "test",
      force: true,
    });
    setNotificationNotice(
      sent
        ? "Test notification sent."
        : "Desktop notifications require the Tauri desktop app or OS permission.",
    );
  }

  return (
    <section
      ref={sectionRef}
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

        <form onSubmit={(e) => void handleAddCustomDomain(e)} className="flex flex-wrap items-center gap-3">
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
            onChange={(e) => updateDiscordClientIdDraft(e.target.value)}
            onFocus={() => {
              discordClientIdFocusedRef.current = true;
            }}
            onBlur={() => {
              discordClientIdFocusedRef.current = false;
            }}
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

      <div className="flex flex-col gap-4 border-b border-white/[0.06] pb-6">
        <div className="flex items-center justify-between gap-4">
          <div>
            <div className="text-[15px] font-medium text-ink">Desktop Notifications</div>
            <div className="text-[13px] text-ink-muted">
              Send native OS alerts while Streambert-RS is unfocused or minimized.
            </div>
          </div>
          <Switch
            aria-label="Enable Desktop Notifications"
            checked={notificationPrefs.desktopEnabled}
            onCheckedChange={(checked) =>
              handleUpdateNotificationPrefs({ desktopEnabled: checked })
            }
          />
        </div>

        <div className="flex items-center justify-between gap-4">
          <div className="text-[14px] text-ink-muted">Downloads completed or failed</div>
          <Switch
            aria-label="Notify on download completion or failure"
            checked={notificationPrefs.downloadAlerts}
            disabled={!notificationPrefs.desktopEnabled}
            onCheckedChange={(checked) =>
              handleUpdateNotificationPrefs({ downloadAlerts: checked })
            }
          />
        </div>

        <div className="flex items-center justify-between gap-4">
          <div className="text-[14px] text-ink-muted">New episodes available</div>
          <Switch
            aria-label="Notify when new episodes are found"
            checked={notificationPrefs.newEpisodeAlerts}
            disabled={!notificationPrefs.desktopEnabled}
            onCheckedChange={(checked) =>
              handleUpdateNotificationPrefs({ newEpisodeAlerts: checked })
            }
          />
        </div>

        <div className="flex flex-wrap items-center gap-3">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => void handleTestNotification()}
          >
            Test notification
          </Button>
          {notificationNotice ? (
            <span className="text-[12px] text-ink-muted">{notificationNotice}</span>
          ) : null}
        </div>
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
  );
}
