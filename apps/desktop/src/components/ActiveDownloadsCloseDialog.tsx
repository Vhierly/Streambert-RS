import { Download, Minimize2, Power } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";

interface ActiveDownloadsCloseDialogProps {
  open: boolean;
  activeCount: number;
  busy: boolean;
  error: string | null;
  onKeepDownloading: () => void;
  onMinimizeToBackground: () => void;
  onPauseAndQuit: () => void;
}

export function ActiveDownloadsCloseDialog({
  open,
  activeCount,
  busy,
  error,
  onKeepDownloading,
  onMinimizeToBackground,
  onPauseAndQuit,
}: ActiveDownloadsCloseDialogProps) {
  const headline =
    activeCount === 0
      ? "All active downloads have finished."
      : activeCount === 1
        ? "1 download is still in progress."
        : `${activeCount} downloads are still in progress.`;

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen && !busy) {
          onKeepDownloading();
        }
      }}
    >
      <DialogContent className="max-w-lg" aria-label="Active downloads in progress">
        <div className="flex items-start gap-3">
          <div className="mt-0.5 rounded-[6px] border border-brass/30 bg-brass/10 p-2 text-brass">
            <Download size={18} aria-hidden="true" />
          </div>
          <div className="flex flex-col gap-1.5">
            <DialogTitle>Active downloads in progress</DialogTitle>
            <DialogDescription>
              {headline} Closing now will interrupt active transfers unless you keep Streambert-RS
              running or pause them first.
            </DialogDescription>
          </div>
        </div>

        {error ? (
          <div
            role="alert"
            className="mt-4 rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
          >
            {error}
          </div>
        ) : null}

        <div className="mt-6 flex flex-wrap items-center justify-end gap-2.5">
          <Button
            type="button"
            variant="primary"
            disabled={busy}
            onClick={onKeepDownloading}
          >
            Keep Downloading
          </Button>
          <Button
            type="button"
            variant="secondary"
            disabled={busy}
            onClick={onMinimizeToBackground}
          >
            <Minimize2 size={14} aria-hidden="true" />
            <span>Minimize to Background</span>
          </Button>
          <Button
            type="button"
            variant="danger"
            disabled={busy}
            onClick={onPauseAndQuit}
          >
            <Power size={14} aria-hidden="true" />
            <span>{busy ? "Pausing..." : activeCount === 0 ? "Quit Now" : "Pause & Quit"}</span>
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
