import { AlertCircle, CheckCircle2, Play, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { DownloadJob } from "@/types/downloads";

export interface DownloadToastItem {
  id: string;
  job: DownloadJob;
  kind: "completed" | "failed";
  title: string;
  body: string;
}

interface NotificationToastsProps {
  toasts: DownloadToastItem[];
  onDismiss: (id: string) => void;
  onPlayOffline: (job: DownloadJob, toastId: string) => void;
  onViewDownloads: (toastId: string) => void;
}

export function NotificationToasts({
  toasts,
  onDismiss,
  onPlayOffline,
  onViewDownloads,
}: NotificationToastsProps) {
  if (toasts.length === 0) {
    return null;
  }

  return (
    <div
      aria-label="Download notifications"
      className="pointer-events-none fixed bottom-5 right-5 z-40 flex w-[calc(100%-2.5rem)] max-w-sm flex-col gap-2.5"
    >
      {toasts.map((toast) => {
        const isCompleted = toast.kind === "completed";
        return (
          <div
            key={toast.id}
            role={isCompleted ? "status" : "alert"}
            className={`pointer-events-auto rounded-lg border bg-surface/95 p-3.5 shadow-2xl backdrop-blur-md ${
              isCompleted
                ? "border-emerald-400/35"
                : "border-red-400/35"
            }`}
          >
            <div className="flex items-start justify-between gap-3">
              <div className="flex min-w-0 items-start gap-2.5">
                {isCompleted ? (
                  <CheckCircle2
                    size={16}
                    className="mt-0.5 shrink-0 text-emerald-400"
                    aria-hidden="true"
                  />
                ) : (
                  <AlertCircle
                    size={16}
                    className="mt-0.5 shrink-0 text-red-400"
                    aria-hidden="true"
                  />
                )}
                <div className="min-w-0">
                  <div className="text-[13px] font-semibold text-ink">{toast.title}</div>
                  <p className="mt-0.5 break-words text-[12.5px] text-ink-muted">{toast.body}</p>
                </div>
              </div>
              <button
                type="button"
                aria-label="Dismiss notification"
                onClick={() => onDismiss(toast.id)}
                className="shrink-0 rounded-[4px] p-0.5 text-ink-muted transition-colors hover:text-ink"
              >
                <X size={14} aria-hidden="true" />
              </button>
            </div>

            <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
              {isCompleted ? (
                <Button
                  type="button"
                  variant="primary"
                  size="sm"
                  onClick={() => onPlayOffline(toast.job, toast.id)}
                >
                  <Play size={12} aria-hidden="true" />
                  <span>Play Offline</span>
                </Button>
              ) : null}
              <Button
                type="button"
                variant="secondary"
                size="sm"
                onClick={() => onViewDownloads(toast.id)}
              >
                View Downloads
              </Button>
            </div>
          </div>
        );
      })}
    </div>
  );
}
