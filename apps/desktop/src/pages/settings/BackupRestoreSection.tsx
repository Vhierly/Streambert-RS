import { useEffect, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import { Download, Eye, RotateCcw, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { downloadBlob } from "@/lib/downloadBlob";
import { api } from "@/lib/ipc";
import type {
  AppBackupExport,
  AppBackupPreview,
  AppBackupRestoreResult,
  AutoBackupSettings,
  LocalBackupEntry,
} from "@/types/backup";
import { errorMessage } from "./shared";

interface BackupRestoreSectionProps {
  sectionRef: RefObject<HTMLElement>;
  localBackups: LocalBackupEntry[];
  localBackupsLoading: boolean;
  localBackupsError: string | null;
  onReloadLocalBackups: () => Promise<void>;
  refreshAfterBackupChange: () => Promise<void>;
}

const DEFAULT_AUTO_BACKUP: AutoBackupSettings = {
  enabled: false,
  interval_hours: 24,
  max_retained: 5,
};

function BackupPreviewSummary({ preview }: { preview: AppBackupPreview }) {
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="font-medium text-ink">
          Backup v{preview.version} • {preview.exported_at}
        </span>
        <span
          className={`rounded-[4px] border px-2 py-0.5 text-[11px] font-medium ${
            preview.sha256_verified
              ? "border-emerald-400/35 bg-emerald-500/10 text-emerald-300"
              : "border-amber-400/35 bg-amber-500/10 text-amber-200"
          }`}
        >
          {preview.sha256_verified ? "Checksum verified" : "Checksum unverified"}
        </span>
      </div>
      <div className="text-ink-muted tabular-nums">
        {preview.settings_count} settings • {preview.library_entries_count} library entries •{" "}
        {preview.collections_count} collections • {preview.watch_progress_count} watch progress
        {preview.has_download_settings ? " • includes download settings" : ""}
      </div>
      {preview.has_download_settings && !preview.download_dir_available ? (
        <div
          role="alert"
          className="rounded-[4px] border border-amber-400/30 bg-amber-500/10 px-3 py-2 text-[12px] text-amber-200"
        >
          The download folder in this backup is unavailable on this machine. Restoring will fail
          and leave current download settings unchanged.
        </div>
      ) : null}
    </>
  );
}

export function BackupRestoreSection({
  sectionRef,
  localBackups,
  localBackupsLoading,
  localBackupsError,
  onReloadLocalBackups,
  refreshAfterBackupChange,
}: BackupRestoreSectionProps) {
  const [backupBusy, setBackupBusy] = useState(false);
  const [backupError, setBackupError] = useState<string | null>(null);
  const [exportResult, setExportResult] = useState<AppBackupExport | null>(null);
  const [backupJsonInput, setBackupJsonInput] = useState("");
  const [backupPreview, setBackupPreview] = useState<AppBackupPreview | null>(null);
  const [replaceExisting, setReplaceExisting] = useState(false);
  const [confirmUploadRestore, setConfirmUploadRestore] = useState(false);
  const [selectedLocalFile, setSelectedLocalFile] = useState<string | null>(null);
  const [localPreview, setLocalPreview] = useState<AppBackupPreview | null>(null);
  const [confirmLocalFile, setConfirmLocalFile] = useState<string | null>(null);
  const [confirmDeleteFile, setConfirmDeleteFile] = useState<string | null>(null);
  const [restoreResult, setRestoreResult] = useState<AppBackupRestoreResult | null>(null);
  const [autoBackup, setAutoBackup] = useState<AutoBackupSettings>(DEFAULT_AUTO_BACKUP);
  const [autoBackupLoading, setAutoBackupLoading] = useState(true);
  const [autoBackupError, setAutoBackupError] = useState<string | null>(null);
  const [autoBackupBusy, setAutoBackupBusy] = useState(false);
  const [autoBackupStatus, setAutoBackupStatus] = useState<string | null>(null);
  const mergeRadioRef = useRef<HTMLButtonElement | null>(null);
  const replaceRadioRef = useRef<HTMLButtonElement | null>(null);

  function handleRestoreModeKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const selectReplace = (next: boolean) => {
      event.preventDefault();
      setReplaceExisting(next);
      (next ? replaceRadioRef.current : mergeRadioRef.current)?.focus();
    };
    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      selectReplace(!replaceExisting);
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      selectReplace(!replaceExisting);
    } else if (event.key === "Home") {
      selectReplace(false);
    } else if (event.key === "End") {
      selectReplace(true);
    }
  }

  useEffect(() => {
    let active = true;
    api
      .getAutoBackupSettings()
      .then((loaded) => {
        if (!active) {
          return;
        }
        setAutoBackup(loaded);
        setAutoBackupError(null);
      })
      .catch((err: unknown) => {
        if (active) {
          setAutoBackupError(errorMessage(err));
        }
      })
      .finally(() => {
        if (active) {
          setAutoBackupLoading(false);
        }
      });
    return () => {
      active = false;
    };
  }, []);

  async function loadAutoBackupSettings() {
    setAutoBackupLoading(true);
    setAutoBackupError(null);
    try {
      const loaded = await api.getAutoBackupSettings();
      setAutoBackup(loaded);
    } catch (err) {
      setAutoBackupError(errorMessage(err));
    } finally {
      setAutoBackupLoading(false);
    }
  }

  async function handleExportBackup() {
    setBackupBusy(true);
    setBackupError(null);
    setRestoreResult(null);
    try {
      const exported = await api.exportAppBackup();
      setExportResult(exported);
      downloadBlob(
        new Blob([exported.backup_json], { type: "application/json" }),
        exported.file_name,
      );
      await onReloadLocalBackups();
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

  async function handleInspectLocalBackup(fileName: string) {
    setBackupBusy(true);
    setBackupError(null);
    setConfirmLocalFile(null);
    setConfirmDeleteFile(null);
    try {
      const preview = await api.previewLocalBackup(fileName);
      setSelectedLocalFile(fileName);
      setLocalPreview(preview);
    } catch (err) {
      setSelectedLocalFile(null);
      setLocalPreview(null);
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
      setSelectedLocalFile(null);
      setLocalPreview(null);
      await refreshAfterBackupChange();
    } catch (err) {
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  }

  async function handleConfirmDeleteLocal(fileName: string) {
    setBackupBusy(true);
    setBackupError(null);
    try {
      await api.deleteLocalBackup(fileName);
      setConfirmDeleteFile(null);
      if (selectedLocalFile === fileName) {
        setSelectedLocalFile(null);
        setLocalPreview(null);
        setConfirmLocalFile(null);
      }
      await onReloadLocalBackups();
    } catch (err) {
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  }

  async function handleSaveAutoBackup() {
    setAutoBackupBusy(true);
    setBackupError(null);
    setAutoBackupStatus(null);
    try {
      const saved = await api.setAutoBackupSettings(autoBackup);
      setAutoBackup(saved);
      setAutoBackupStatus(
        saved.enabled
          ? `Automatic backups enabled every ${
              saved.interval_hours === 168 ? "week" : `${saved.interval_hours} hours`
            }, keeping the newest ${saved.max_retained}.`
          : "Automatic local backups disabled.",
      );
    } catch (err) {
      setBackupError(err instanceof Error ? err.message : String(err));
    } finally {
      setAutoBackupBusy(false);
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
            onKeyDown={handleRestoreModeKeyDown}
            className="inline-flex rounded-[4px] border border-white/15 bg-void p-0.5"
          >
            <button
              ref={mergeRadioRef}
              type="button"
              role="radio"
              aria-checked={!replaceExisting}
              tabIndex={!replaceExisting ? 0 : -1}
              onClick={() => setReplaceExisting(false)}
              className={`rounded-[3px] px-3 py-1 text-[12px] font-medium transition-colors ${
                !replaceExisting ? "bg-brass text-void" : "text-ink-muted hover:text-ink"
              }`}
            >
              Merge (keep existing)
            </button>
            <button
              ref={replaceRadioRef}
              type="button"
              role="radio"
              aria-checked={replaceExisting}
              tabIndex={replaceExisting ? 0 : -1}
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

        {autoBackupLoading ? (
          <div
            role="status"
            className="border-t border-white/[0.06] pt-3 text-[12px] text-ink-muted"
          >
            Loading automatic backup schedule...
          </div>
        ) : autoBackupError ? (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-3 rounded-[4px] border border-red-400/25 bg-red-500/10 px-3 py-2 text-[12.5px] text-red-300"
          >
            <span>Could not load automatic backup settings: {autoBackupError}</span>
            <Button
              type="button"
              variant="secondary"
              size="sm"
              onClick={() => void loadAutoBackupSettings()}
            >
              Retry
            </Button>
          </div>
        ) : (
          <>
            <div className="flex flex-wrap items-center justify-between gap-4 border-t border-white/[0.06] pt-3">
              <div>
                <div className="text-[13px] font-medium text-ink">Automatic local backups</div>
                <div className="text-[12px] text-ink-muted">
                  Periodically save a verified snapshot to the local backups folder while the app
                  is running.
                </div>
              </div>
              <Switch
                aria-label="Enable automatic local backups"
                checked={autoBackup.enabled}
                disabled={autoBackupBusy}
                onCheckedChange={(checked) => {
                  setAutoBackup((prev) => ({ ...prev, enabled: checked }));
                  setAutoBackupStatus(null);
                }}
              />
            </div>

            <div className="flex flex-wrap items-end gap-3 border-t border-white/[0.06] pt-3">
              <label className="flex flex-col gap-1.5 text-[12px] text-ink-muted">
                <span>Schedule</span>
                <select
                  aria-label="Auto-backup interval"
                  disabled={autoBackupBusy}
                  value={autoBackup.interval_hours}
                  onChange={(e) => {
                    setAutoBackup((prev) => ({
                      ...prev,
                      interval_hours: Number(e.target.value),
                    }));
                    setAutoBackupStatus(null);
                  }}
                  className="h-9 rounded-[4px] border border-white/15 bg-void px-2.5 text-[12.5px] text-ink focus:border-brass focus:outline-none"
                >
                  <option value={24}>Daily (24 hours)</option>
                  <option value={168}>Weekly (7 days)</option>
                </select>
              </label>
              <label className="flex flex-col gap-1.5 text-[12px] text-ink-muted">
                <span>Keep newest</span>
                <input
                  type="number"
                  aria-label="Auto-backup retention count"
                  min={1}
                  max={50}
                  disabled={autoBackupBusy}
                  value={autoBackup.max_retained}
                  onChange={(e) => {
                    setAutoBackup((prev) => ({
                      ...prev,
                      max_retained: Number(e.target.value),
                    }));
                    setAutoBackupStatus(null);
                  }}
                  className="h-9 w-24 rounded-[4px] border border-white/15 bg-void px-2.5 text-[12.5px] text-ink tabular-nums focus:border-brass focus:outline-none"
                />
              </label>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                disabled={autoBackupBusy || backupBusy}
                onClick={() => void handleSaveAutoBackup()}
              >
                {autoBackupBusy ? "Saving..." : "Save Schedule"}
              </Button>
              {autoBackupStatus ? (
                <span className="text-[12px] text-ink-muted" role="status">
                  {autoBackupStatus}
                </span>
              ) : null}
            </div>
          </>
        )}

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
              <BackupPreviewSummary preview={backupPreview} />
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
          {localBackupsError ? (
            <div
              role="alert"
              className="flex flex-wrap items-center justify-between gap-3 rounded-[4px] border border-red-400/25 bg-red-500/10 px-3 py-2 text-[12.5px] text-red-300"
            >
              <span>Could not load local backups: {localBackupsError}</span>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                disabled={localBackupsLoading}
                onClick={() => void onReloadLocalBackups()}
              >
                {localBackupsLoading ? "Retrying..." : "Retry"}
              </Button>
            </div>
          ) : null}
          {localBackups.length === 0 ? (
            localBackupsLoading ? (
              <p className="text-[12px] text-ink-muted" role="status">
                Loading local backups...
              </p>
            ) : localBackupsError ? null : (
              <p className="text-[12px] text-ink-muted">No local backups saved yet.</p>
            )
          ) : (
            <div className="divide-y divide-white/[0.06] border-y border-white/[0.06]">
              {localBackups.map((item) => (
                <div key={item.file_name} className="py-2 text-[12.5px]">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-medium text-ink">{item.file_name}</div>
                      <div className="text-[11.5px] text-ink-muted tabular-nums">
                        {item.size_bytes} B • {item.modified_at}
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        disabled={backupBusy}
                        onClick={() => void handleInspectLocalBackup(item.file_name)}
                      >
                        <Eye size={13} aria-hidden="true" />
                        <span>Inspect / Restore</span>
                      </Button>
                      {confirmDeleteFile === item.file_name ? (
                        <>
                          <Button
                            type="button"
                            variant="danger"
                            size="sm"
                            disabled={backupBusy}
                            onClick={() => void handleConfirmDeleteLocal(item.file_name)}
                          >
                            Confirm Delete
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            disabled={backupBusy}
                            onClick={() => setConfirmDeleteFile(null)}
                          >
                            Cancel
                          </Button>
                        </>
                      ) : (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          aria-label={`Delete ${item.file_name}`}
                          disabled={backupBusy}
                          onClick={() => {
                            setConfirmDeleteFile(item.file_name);
                            setConfirmLocalFile(null);
                          }}
                        >
                          <Trash2 size={13} aria-hidden="true" />
                          <span>Delete</span>
                        </Button>
                      )}
                    </div>
                  </div>

                  {selectedLocalFile === item.file_name && localPreview ? (
                    <div className="mt-2 rounded-[4px] border border-white/10 bg-void/70 p-3 space-y-2">
                      <BackupPreviewSummary preview={localPreview} />
                      <div className="flex flex-wrap items-center gap-2 pt-1">
                        {confirmLocalFile === item.file_name ? (
                          <>
                            <Button
                              type="button"
                              variant="danger"
                              size="sm"
                              disabled={backupBusy}
                              onClick={() => void handleConfirmLocalRestore(item.file_name)}
                            >
                              Confirm Restore (
                              {replaceExisting ? "Full Replace" : "Merge"})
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
                            <RotateCcw size={13} aria-hidden="true" />
                            <span>Restore This Backup</span>
                          </Button>
                        )}
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          disabled={backupBusy}
                          onClick={() => {
                            setSelectedLocalFile(null);
                            setLocalPreview(null);
                            setConfirmLocalFile(null);
                          }}
                        >
                          Close
                        </Button>
                      </div>
                    </div>
                  ) : null}
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
