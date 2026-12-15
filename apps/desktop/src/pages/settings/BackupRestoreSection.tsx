import { useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import { Download, RotateCcw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/ipc";
import type {
  AppBackupExport,
  AppBackupPreview,
  AppBackupRestoreResult,
  LocalBackupEntry,
} from "@/types/backup";

interface BackupRestoreSectionProps {
  sectionRef: RefObject<HTMLElement>;
  localBackups: LocalBackupEntry[];
  setLocalBackups: Dispatch<SetStateAction<LocalBackupEntry[]>>;
  refreshAfterBackupChange: () => Promise<void>;
}

export function BackupRestoreSection({
  sectionRef,
  localBackups,
  setLocalBackups,
  refreshAfterBackupChange,
}: BackupRestoreSectionProps) {
  const [backupBusy, setBackupBusy] = useState(false);
  const [backupError, setBackupError] = useState<string | null>(null);
  const [exportResult, setExportResult] = useState<AppBackupExport | null>(null);
  const [backupJsonInput, setBackupJsonInput] = useState("");
  const [backupPreview, setBackupPreview] = useState<AppBackupPreview | null>(null);
  const [replaceExisting, setReplaceExisting] = useState(false);
  const [confirmUploadRestore, setConfirmUploadRestore] = useState(false);
  const [confirmLocalFile, setConfirmLocalFile] = useState<string | null>(null);
  const [restoreResult, setRestoreResult] = useState<AppBackupRestoreResult | null>(null);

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

  return (
    <section
      ref={sectionRef}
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
  );
}
