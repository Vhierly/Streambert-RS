// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useGlobalShortcuts, type GlobalShortcutsActions } from "./useGlobalShortcuts";

function makeActions(overrides: Partial<GlobalShortcutsActions> = {}): GlobalShortcutsActions {
  return {
    onNavigate: vi.fn(),
    onOpenSearch: vi.fn(),
    onOpenShortcuts: vi.fn(),
    onBack: vi.fn(),
    onCloseSearch: vi.fn(),
    onCloseTokenModal: vi.fn(),
    searchOpen: false,
    tokenModalOpen: false,
    ...overrides,
  };
}

function Probe({ actions }: { actions: GlobalShortcutsActions }) {
  useGlobalShortcuts(actions);
  return (
    <div>
      <input aria-label="text-input" />
      <textarea aria-label="textarea" />
      <select aria-label="select">
        <option>a</option>
      </select>
      <div aria-label="editable" contentEditable="true" />
    </div>
  );
}

function press(init: KeyboardEventInit, target: Window = window) {
  fireEvent.keyDown(target, init);
}

describe("useGlobalShortcuts", () => {
  let actions: GlobalShortcutsActions;

  beforeEach(() => {
    actions = makeActions();
  });

  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
  });

  it("maps Ctrl/Cmd+1..5 to Home, Explore, Library, Downloads, Settings", () => {
    render(<Probe actions={actions} />);
    const expected = ["home", "explore", "library", "downloads", "settings"] as const;

    expected.forEach((page, index) => {
      press({ key: String(index + 1), ctrlKey: true });
      expect(actions.onNavigate).toHaveBeenLastCalledWith(page);
    });
    expect(actions.onNavigate).toHaveBeenCalledTimes(5);
  });

  it("opens Settings with Ctrl/Cmd+, and Explore with Ctrl/Cmd+E", () => {
    render(<Probe actions={actions} />);
    press({ key: ",", ctrlKey: true });
    expect(actions.onNavigate).toHaveBeenLastCalledWith("settings");

    press({ key: "e", ctrlKey: true });
    expect(actions.onNavigate).toHaveBeenLastCalledWith("explore");
  });

  it("opens Smart Search with Ctrl/Cmd+K, Ctrl/Cmd+F and /", () => {
    render(<Probe actions={actions} />);
    press({ key: "k", ctrlKey: true });
    press({ key: "f", ctrlKey: true });
    press({ key: "/" });
    expect(actions.onOpenSearch).toHaveBeenCalledTimes(3);
  });

  it("opens the shortcuts sheet with ? and Ctrl+/", () => {
    render(<Probe actions={actions} />);
    press({ key: "?" });
    press({ key: "/", ctrlKey: true });
    expect(actions.onOpenShortcuts).toHaveBeenCalledTimes(2);
  });

  it("treats Alt+ArrowLeft as back", () => {
    render(<Probe actions={actions} />);
    press({ key: "ArrowLeft", altKey: true });
    expect(actions.onBack).toHaveBeenCalledTimes(1);
    expect(actions.onNavigate).not.toHaveBeenCalled();
  });

  it("closes search with Escape, then the token modal", () => {
    const { rerender } = render(<Probe actions={actions} />);

    press({ key: "Escape" });
    expect(actions.onCloseSearch).not.toHaveBeenCalled();
    expect(actions.onCloseTokenModal).not.toHaveBeenCalled();

    rerender(<Probe actions={{ ...actions, searchOpen: true }} />);
    press({ key: "Escape" });
    expect(actions.onCloseSearch).toHaveBeenCalledTimes(1);

    rerender(
      <Probe actions={{ ...actions, searchOpen: false, tokenModalOpen: true }} />,
    );
    press({ key: "Escape" });
    expect(actions.onCloseTokenModal).toHaveBeenCalledTimes(1);
  });

  it.each(["text-input", "textarea", "select"])(
    "ignores every shortcut while typing in %s",
    (label) => {
      render(<Probe actions={actions} />);
      const field = screen.getByLabelText(label);

      fireEvent.keyDown(field, { key: "?" });
      fireEvent.keyDown(field, { key: "/" });
      fireEvent.keyDown(field, { key: "1", ctrlKey: true });
      fireEvent.keyDown(field, { key: "k", ctrlKey: true });
      fireEvent.keyDown(field, { key: "ArrowLeft", altKey: true });

      expect(actions.onNavigate).not.toHaveBeenCalled();
      expect(actions.onOpenSearch).not.toHaveBeenCalled();
      expect(actions.onOpenShortcuts).not.toHaveBeenCalled();
      expect(actions.onBack).not.toHaveBeenCalled();
    },
  );

  it("ignores shortcuts while typing in a contenteditable element", () => {
    render(<Probe actions={actions} />);
    const editable = screen.getByLabelText("editable");
    Object.defineProperty(editable, "isContentEditable", { value: true, configurable: true });

    fireEvent.keyDown(editable, { key: "?" });
    fireEvent.keyDown(editable, { key: "3", ctrlKey: true });

    expect(actions.onNavigate).not.toHaveBeenCalled();
    expect(actions.onOpenShortcuts).not.toHaveBeenCalled();
  });

  it("ignores shortcuts while a modal dialog or the player is open", () => {
    render(<Probe actions={actions} />);

    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.appendChild(dialog);

    press({ key: "1", ctrlKey: true });
    press({ key: "?" });
    expect(actions.onNavigate).not.toHaveBeenCalled();
    expect(actions.onOpenShortcuts).not.toHaveBeenCalled();

    dialog.remove();

    const player = document.createElement("div");
    player.setAttribute("data-streambert-player", "true");
    document.body.appendChild(player);

    press({ key: "2", ctrlKey: true });
    press({ key: "/" });
    expect(actions.onNavigate).not.toHaveBeenCalled();
    expect(actions.onOpenSearch).not.toHaveBeenCalled();
  });
});