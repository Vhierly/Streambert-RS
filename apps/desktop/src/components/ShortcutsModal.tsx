import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";

const isMac = (): boolean =>
  typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform ?? "");

const MOD = isMac() ? "Cmd" : "Ctrl";

interface Shortcut {
  keys: string[];
  description: string;
}

const APP_NAVIGATION: Shortcut[] = [
  { keys: [`${MOD}+1`, `${MOD}+2`, `${MOD}+3`, `${MOD}+4`, `${MOD}+5`], description: "Go to Home, Explore, Library, Downloads, Settings" },
  { keys: [`${MOD}+,`], description: "Open Settings" },
  { keys: [`${MOD}+K`, `${MOD}+F`], description: "Open Smart Search" },
  { keys: ["/"], description: "Open Smart Search when not typing" },
  { keys: ["?", `${MOD}+/`], description: "Open this keyboard shortcuts sheet" },
  { keys: ["Alt+←"], description: "Go back from a detail page" },
  { keys: ["Esc"], description: "Close search or a dialog" },
];

const PLAYER_SHORTCUTS: Shortcut[] = [
  { keys: ["Space", "K"], description: "Play / pause" },
  { keys: ["←", "→"], description: "Seek back / forward 10 seconds" },
  { keys: ["↑", "↓"], description: "Volume up / down" },
  { keys: ["M"], description: "Mute / unmute" },
  { keys: ["F"], description: "Toggle fullscreen" },
  { keys: ["P"], description: "Toggle picture-in-picture" },
  { keys: ["C"], description: "Toggle captions" },
  { keys: ["G", "H"], description: "Subtitle offset down / up (0.25s)" },
  { keys: ["Shift+G"], description: "Reset subtitle offset" },
];

function ShortcutRow({ shortcut }: { shortcut: Shortcut }) {
  return (
    <div className="flex items-center justify-between gap-4 py-1.5">
      <span className="text-[13px] text-ink-muted">{shortcut.description}</span>
      <span className="flex shrink-0 items-center gap-1">
        {shortcut.keys.map((key) => (
          <kbd
            key={key}
            className="rounded border border-white/15 bg-white/5 px-1.5 py-0.5 font-mono text-[11px] font-medium text-ink"
          >
            {key}
          </kbd>
        ))}
      </span>
    </div>
  );
}

function ShortcutGroup({ title, shortcuts }: { title: string; shortcuts: Shortcut[] }) {
  return (
    <section className="mt-5">
      <h3 className="text-[12px] font-semibold uppercase tracking-[0.12em] text-ink-muted">
        {title}
      </h3>
      <div className="mt-1 divide-y divide-white/[0.06]">
        {shortcuts.map((shortcut) => (
          <ShortcutRow key={shortcut.description} shortcut={shortcut} />
        ))}
      </div>
    </section>
  );
}

interface ShortcutsModalProps {
  open: boolean;
  onClose: () => void;
}

export function ShortcutsModal({ open, onClose }: ShortcutsModalProps) {
  return (
    <Dialog open={open} onOpenChange={(nextOpen) => (!nextOpen ? onClose() : undefined)}>
      <DialogContent className="max-w-xl">
        <div className="flex items-start justify-between gap-4">
          <div className="flex flex-col gap-1.5">
            <DialogTitle>Keyboard shortcuts</DialogTitle>
            <DialogDescription>
              Navigate Streambert and control the player without a mouse. Shortcuts pause while a
              dialog or the video player is open, and while you are typing.
            </DialogDescription>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            onClick={onClose}
            aria-label="Close keyboard shortcuts"
          >
            <X size={16} aria-hidden="true" />
          </Button>
        </div>

        <ShortcutGroup title="App navigation" shortcuts={APP_NAVIGATION} />
        <ShortcutGroup title="Video player" shortcuts={PLAYER_SHORTCUTS} />

        <div className="mt-6 flex justify-end">
          <Button type="button" variant="primary" onClick={onClose}>
            Close
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}