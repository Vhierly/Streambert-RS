import { useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import { RefreshCw, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { api } from "@/lib/ipc";
import type { ExternalPlayerInfo, FfmpegStatus, StremioAddon } from "@/types/player";

interface PlayerAddonsSectionProps {
  sectionRef: RefObject<HTMLElement>;
  addons: StremioAddon[];
  setAddons: Dispatch<SetStateAction<StremioAddon[]>>;
  externalPlayers: ExternalPlayerInfo[];
  setExternalPlayers: Dispatch<SetStateAction<ExternalPlayerInfo[]>>;
  ffmpegStatus: FfmpegStatus | null;
  setFfmpegStatus: Dispatch<SetStateAction<FfmpegStatus | null>>;
}

export function PlayerAddonsSection({
  sectionRef,
  addons,
  setAddons,
  externalPlayers,
  setExternalPlayers,
  ffmpegStatus,
  setFfmpegStatus,
}: PlayerAddonsSectionProps) {
  const [addonInput, setAddonInput] = useState("");
  const [addonBusy, setAddonBusy] = useState(false);
  const [addonError, setAddonError] = useState<string | null>(null);
  const [addonPingStatus, setAddonPingStatus] = useState<Record<string, string>>({});
  const [ffmpegBusy, setFfmpegBusy] = useState(false);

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

  return (
    <section
      ref={sectionRef}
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
  );
}
