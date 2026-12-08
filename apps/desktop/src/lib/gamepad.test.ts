import { describe, expect, it } from "vitest";
import { collectVisibleFocusables, findNextFocusable, readGamepadAction } from "./gamepad";

function makeRectEl(x: number, y: number, w = 100, h = 40): HTMLElement {
  const el = document.createElement("button");
  el.getBoundingClientRect = () =>
    ({
      left: x,
      top: y,
      right: x + w,
      bottom: y + h,
      width: w,
      height: h,
      x,
      y,
      toJSON: () => ({}),
    }) as DOMRect;
  return el;
}

describe("Gamepad Spatial Focus & Input Mapping", () => {
  it("moves spatial focus accurately across rows and columns", () => {
    const a = makeRectEl(0, 0);
    const b = makeRectEl(140, 0);
    const c = makeRectEl(0, 80);
    const d = makeRectEl(140, 80);
    const all = [a, b, c, d];

    expect(findNextFocusable(all, a, "right")).toBe(b);
    expect(findNextFocusable(all, a, "down")).toBe(c);
    expect(findNextFocusable(all, d, "left")).toBe(c);
    expect(findNextFocusable(all, d, "up")).toBe(b);
  });

  it("maps standard gamepad buttons and enforces directional repeat cooldown", () => {
    const padRight = {
      id: "Xbox Controller",
      connected: true,
      axes: [0, 0, 0, 0],
      buttons: Array.from({ length: 16 }, (_, idx) => ({
        pressed: idx === 15,
        touched: idx === 15,
        value: idx === 15 ? 1 : 0,
      })),
    } as unknown as Gamepad;

    const first = readGamepadAction(padRight, [], 0, 1000);
    expect(first.action).toBe("right");

    // Repeated directional hold within 180ms cooldown is suppressed
    const tooSoon = readGamepadAction(padRight, first.pressed, first.nextRepeatAt, 1050);
    expect(tooSoon.action).toBeNull();

    const afterCooldown = readGamepadAction(padRight, first.pressed, first.nextRepeatAt, 1250);
    expect(afterCooldown.action).toBe("right");

    // Edge-triggered A / LB / Y buttons
    const padA = {
      ...padRight,
      buttons: Array.from({ length: 16 }, (_, idx) => ({
        pressed: idx === 0,
        touched: idx === 0,
        value: idx === 0 ? 1 : 0,
      })),
    } as unknown as Gamepad;
    const pressA = readGamepadAction(padA, [], 0, 2000);
    expect(pressA.action).toBe("activate");
    const holdA = readGamepadAction(padA, pressA.pressed, 0, 2500);
    expect(holdA.action).toBeNull();
  });

  it("scopes collectVisibleFocusables to the active player or topmost dialog", () => {
    const bgBtn = makeRectEl(10, 10);
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    const dlgBtn = makeRectEl(20, 20);
    dialog.appendChild(dlgBtn);

    const player = document.createElement("div");
    player.setAttribute("data-streambert-player", "true");
    const playerBtn = makeRectEl(30, 30);
    player.appendChild(playerBtn);

    document.body.append(bgBtn, dialog, player);
    try {
      expect(collectVisibleFocusables()).toEqual([playerBtn]);
      player.remove();
      expect(collectVisibleFocusables()).toEqual([dlgBtn]);
      dialog.remove();
      expect(collectVisibleFocusables()).toEqual([bgBtn]);
    } finally {
      bgBtn.remove();
      dialog.remove();
      player.remove();
    }
  });

  it("excludes elements inside [inert] containers from collectVisibleFocusables (#47)", () => {
    const player = document.createElement("div");
    player.setAttribute("data-streambert-player", "true");
    const hud = document.createElement("div");
    hud.setAttribute("inert", "");
    const hiddenBtn = makeRectEl(20, 20);
    hud.appendChild(hiddenBtn);
    const skipBtn = makeRectEl(200, 200);
    player.append(hud, skipBtn);
    document.body.appendChild(player);

    try {
      expect(collectVisibleFocusables()).toEqual([skipBtn]);
      hud.removeAttribute("inert");
      expect(collectVisibleFocusables()).toEqual([hiddenBtn, skipBtn]);
    } finally {
      player.remove();
    }
  });
});
