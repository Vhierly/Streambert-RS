import { useState, type RefObject } from "react";
import { Download, ExternalLink, RefreshCw, RotateCcw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { api, type DiagnosticLogExport } from "@/lib/ipc";
import { GITHUB_RELEASES_URL } from "@/lib/updater";
import type { UseAppUpdaterResult } from "@/lib/useAppUpdater";

interface AboutSectionProps {
  sectionRef: RefObject<HTMLElement>;
  currentAppVersion: string;
  activeUpdater: UseAppUpdaterResult;
}

export function AboutSection({
  sectionRef,
  currentAppVersion,
  activeUpdater,
}: AboutSectionProps) {
  const updateState = activeUpdater.state;
  const [diagBusy, setDiagBusy] = useState(false);
  const [diagError, setDiagError] = useState<string | null>(null);
  const [diagResult, setDiagResult] = useState<DiagnosticLogExport | null>(null);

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
    <section ref={sectionRef} aria-label="About and Credits" className="flex flex-col gap-4 pt-10">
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
              <pre className="cinema-scroll max-h-36 overflow-y-auto whitespace-pre-wrap break-words rounded-[4px] border border-white/[0.06] bg-void/60 p-3 font-sans text-[12px] leading-relaxed text-ink-muted">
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
            <pre className="cinema-scroll max-h-40 overflow-y-auto whitespace-pre-wrap break-all rounded-[4px] border border-white/[0.06] bg-void/60 p-3 text-[11.5px] leading-relaxed text-ink-muted">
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
  );
}
