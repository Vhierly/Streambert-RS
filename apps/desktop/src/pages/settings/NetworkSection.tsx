import { useEffect, useRef, useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { api } from "@/lib/ipc";
import type { DohProbeDto, DohProvider, DohSettings } from "@/types/catalog";
import { controlClass, DOH_PROVIDER_OPTIONS, resolveDisplayEndpoint } from "./shared";

interface NetworkSectionProps {
  sectionRef: RefObject<HTMLElement>;
  doh: DohSettings;
  setDoh: Dispatch<SetStateAction<DohSettings>>;
  onDohUpdated: (next: DohSettings) => void;
}

export function NetworkSection({
  sectionRef,
  doh,
  setDoh,
  onDohUpdated,
}: NetworkSectionProps) {
  const [customUrlInput, setCustomUrlInput] = useState(doh.custom_url);
  const customUrlInputRef = useRef(doh.custom_url);
  const savedCustomUrlRef = useRef(doh.custom_url);
  const customUrlFocusedRef = useRef(false);
  const [activeServer, setActiveServer] = useState<string | null>(() =>
    resolveDisplayEndpoint(doh),
  );
  const [dohBusy, setDohBusy] = useState(false);
  const [dohError, setDohError] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<DohProbeDto | null>(null);

  function updateCustomUrlDraft(value: string) {
    customUrlInputRef.current = value;
    setCustomUrlInput(value);
  }

  useEffect(() => {
    setActiveServer(resolveDisplayEndpoint(doh));
    if (dohBusy) {
      return;
    }
    if (doh.custom_url === savedCustomUrlRef.current) {
      return;
    }
    const wasDirty = customUrlInputRef.current !== savedCustomUrlRef.current;
    savedCustomUrlRef.current = doh.custom_url;
    if (customUrlFocusedRef.current || wasDirty) {
      return;
    }
    updateCustomUrlDraft(doh.custom_url);
  }, [doh, dohBusy]);

  async function applyDoh(next: DohSettings) {
    const previous = doh;
    setDoh(next);
    setDohBusy(true);
    setDohError(null);
    try {
      const result = await api.setDohSettings(next);
      savedCustomUrlRef.current = result.settings.custom_url;
      updateCustomUrlDraft(result.settings.custom_url);
      setDoh(result.settings);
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

  return (
    <section
      ref={sectionRef}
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
              onChange={(e) => updateCustomUrlDraft(e.target.value)}
              onFocus={() => {
                customUrlFocusedRef.current = true;
              }}
              onBlur={() => {
                customUrlFocusedRef.current = false;
              }}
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
  );
}
