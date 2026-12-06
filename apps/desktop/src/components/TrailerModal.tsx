import { ExternalLink, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";

interface TrailerModalProps {
  open: boolean;
  onOpenChange: (next: boolean) => void;
  title: string;
  youtubeKey: string | null;
}

const YOUTUBE_KEY_RE = /^[A-Za-z0-9_-]{6,20}$/;

export function TrailerModal({ open, onOpenChange, title, youtubeKey }: TrailerModalProps) {
  const safeKey = youtubeKey && YOUTUBE_KEY_RE.test(youtubeKey.trim()) ? youtubeKey.trim() : null;
  const watchUrl = safeKey ? `https://www.youtube.com/watch?v=${safeKey}` : null;
  const embedUrl = safeKey
    ? `https://www.youtube-nocookie.com/embed/${safeKey}?autoplay=1&rel=0`
    : null;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent aria-label={`${title} trailer`} className="max-w-4xl">
        <div className="flex items-start justify-between gap-4">
          <DialogTitle>{title} — Trailer</DialogTitle>
          <div className="flex items-center gap-2">
            {watchUrl ? (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => window.open(watchUrl, "_blank", "noopener,noreferrer")}
              >
                <ExternalLink size={14} aria-hidden="true" />
                <span>YouTube</span>
              </Button>
            ) : null}
            <button
              type="button"
              aria-label="Close trailer"
              onClick={() => onOpenChange(false)}
              className="rounded-[4px] p-1 text-ink-muted transition-colors duration-150 hover:text-ink"
            >
              <X size={18} aria-hidden="true" />
            </button>
          </div>
        </div>

        <div className="mt-4 aspect-video w-full overflow-hidden rounded-[4px] bg-black">
          {embedUrl ? (
            <iframe
              title={`${title} official trailer`}
              src={embedUrl}
              allow="autoplay; encrypted-media; picture-in-picture; fullscreen"
              allowFullScreen
              className="h-full w-full border-0"
            />
          ) : (
            <div className="grid h-full w-full place-items-center text-[14px] text-ink-muted">
              No YouTube trailer key available for this title.
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
