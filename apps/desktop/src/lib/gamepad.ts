import { useEffect } from "react";

export type GamepadDirection = "up" | "down" | "left" | "right";

export type GamepadAction =
  | GamepadDirection
  | "activate"
  | "back"
  | "prevTab"
  | "nextTab"
  | "search";

export const GAMEPAD_STORAGE_KEY = "streambert_gamepad_enabled";
export const GAMEPAD_EVENT_NAME = "streambert:gamepad-setting-changed";

const AXIS_THRESHOLD = 0.55;
const REPEAT_COOLDOWN_MS = 180;
let memoryGamepadEnabled = true;

export function isGamepadEnabled(): boolean {
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    const raw = ls?.getItem(GAMEPAD_STORAGE_KEY);
    if (raw === undefined || raw === null) {
      return memoryGamepadEnabled;
    }
    return raw !== "false";
  } catch {
    return memoryGamepadEnabled;
  }
}

export function setGamepadEnabled(enabled: boolean): void {
  memoryGamepadEnabled = enabled;
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    ls?.setItem(GAMEPAD_STORAGE_KEY, String(enabled));
  } catch {
    // Ignore storage errors in restricted environments.
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(GAMEPAD_EVENT_NAME, { detail: enabled }));
  }
}

export function getConnectedGamepadNames(): string[] {
  if (typeof navigator === "undefined" || typeof navigator.getGamepads !== "function") {
    return [];
  }
  return Array.from(navigator.getGamepads() ?? [])
    .filter((pad): pad is Gamepad => Boolean(pad && pad.connected))
    .map((pad) => pad.id);
}

export function findNextFocusable(
  elements: HTMLElement[],
  current: HTMLElement | null,
  direction: GamepadDirection,
): HTMLElement | null {
  if (elements.length === 0) {
    return null;
  }
  if (!current || !elements.includes(current)) {
    return elements[0];
  }

  const origin = current.getBoundingClientRect();
  const ox = origin.left + origin.width / 2;
  const oy = origin.top + origin.height / 2;

  let best: HTMLElement | null = null;
  let bestScore = Number.POSITIVE_INFINITY;

  for (const candidate of elements) {
    if (candidate === current) {
      continue;
    }
    const r = candidate.getBoundingClientRect();
    const cx = r.left + r.width / 2;
    const cy = r.top + r.height / 2;
    const dx = cx - ox;
    const dy = cy - oy;

    let primary = 0;
    let secondary = 0;
    if (direction === "right") {
      if (dx <= 4) continue;
      primary = dx;
      secondary = Math.abs(dy);
    } else if (direction === "left") {
      if (dx >= -4) continue;
      primary = -dx;
      secondary = Math.abs(dy);
    } else if (direction === "down") {
      if (dy <= 4) continue;
      primary = dy;
      secondary = Math.abs(dx);
    } else {
      if (dy >= -4) continue;
      primary = -dy;
      secondary = Math.abs(dx);
    }

    const score = primary + secondary * 2.5;
    if (score < bestScore) {
      bestScore = score;
      best = candidate;
    }
  }

  return best;
}

export function readGamepadAction(
  pad: Gamepad,
  prevPressed: boolean[],
  nextRepeatAt: number,
  now: number,
): { action: GamepadAction | null; pressed: boolean[]; nextRepeatAt: number } {
  const pressed = pad.buttons.map((b) => Boolean(b?.pressed || b?.value > 0.5));
  const justPressed = (idx: number) => Boolean(pressed[idx] && !prevPressed[idx]);

  if (justPressed(0)) {
    return { action: "activate", pressed, nextRepeatAt };
  }
  if (justPressed(1)) {
    return { action: "back", pressed, nextRepeatAt };
  }
  if (justPressed(3)) {
    return { action: "search", pressed, nextRepeatAt };
  }
  if (justPressed(4)) {
    return { action: "prevTab", pressed, nextRepeatAt };
  }
  if (justPressed(5)) {
    return { action: "nextTab", pressed, nextRepeatAt };
  }

  const axX = pad.axes[0] ?? 0;
  const axY = pad.axes[1] ?? 0;
  let dir: GamepadDirection | null = null;
  if (pressed[12] || axY < -AXIS_THRESHOLD) {
    dir = "up";
  } else if (pressed[13] || axY > AXIS_THRESHOLD) {
    dir = "down";
  } else if (pressed[14] || axX < -AXIS_THRESHOLD) {
    dir = "left";
  } else if (pressed[15] || axX > AXIS_THRESHOLD) {
    dir = "right";
  }

  if (dir && now >= nextRepeatAt) {
    return { action: dir, pressed, nextRepeatAt: now + REPEAT_COOLDOWN_MS };
  }

  return { action: null, pressed, nextRepeatAt };
}

interface UseGamepadNavigationOptions {
  enabled: boolean;
  onCycleTab: (delta: -1 | 1) => void;
  onBack: () => void;
  onOpenSearch: () => void;
}

export function collectVisibleFocusables(root?: ParentNode | null): HTMLElement[] {
  const scope: ParentNode =
    root ??
    document.querySelector<HTMLElement>('[data-streambert-player="true"]') ??
    Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]')).pop() ??
    document;
  const nodes = scope.querySelectorAll<HTMLElement>(
    'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])',
  );
  return Array.from(nodes).filter((el) => {
    if (el.closest("[inert]")) {
      return false;
    }
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  });
}

export function useGamepadNavigation({
  enabled,
  onCycleTab,
  onBack,
  onOpenSearch,
}: UseGamepadNavigationOptions): void {
  useEffect(() => {
    if (!enabled || typeof window === "undefined") {
      return;
    }

    let rafId: number | null = null;
    let prevPressed: boolean[] = [];
    let nextRepeatAt = 0;

    function tick(now: number) {
      const pads = Array.from(navigator.getGamepads?.() ?? []).filter(
        (p): p is Gamepad => Boolean(p && p.connected),
      );
      if (pads.length === 0) {
        prevPressed = [];
        rafId = null;
        return;
      }

      const res = readGamepadAction(pads[0], prevPressed, nextRepeatAt, now);
      prevPressed = res.pressed;
      nextRepeatAt = res.nextRepeatAt;

      if (res.action === "activate") {
        const active = document.activeElement as HTMLElement | null;
        active?.click?.();
      } else if (res.action === "back") {
        onBack();
      } else if (res.action === "search") {
        onOpenSearch();
      } else if (res.action === "prevTab") {
        onCycleTab(-1);
      } else if (res.action === "nextTab") {
        onCycleTab(1);
      } else if (res.action) {
        const focusables = collectVisibleFocusables();
        const active = document.activeElement as HTMLElement | null;
        const next = findNextFocusable(focusables, active, res.action);
        next?.focus?.();
      }

      rafId = window.requestAnimationFrame(tick);
    }

    function ensureLoop() {
      if (rafId === null && getConnectedGamepadNames().length > 0) {
        rafId = window.requestAnimationFrame(tick);
      }
    }

    ensureLoop();
    window.addEventListener("gamepadconnected", ensureLoop);
    window.addEventListener("gamepaddisconnected", ensureLoop);

    return () => {
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
      }
      window.removeEventListener("gamepadconnected", ensureLoop);
      window.removeEventListener("gamepaddisconnected", ensureLoop);
    };
  }, [enabled, onCycleTab, onBack, onOpenSearch]);
}
