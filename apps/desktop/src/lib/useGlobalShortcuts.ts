import { useEffect } from "react";
import { isTextInputElement } from "@/components/player/types";

export type AppPage = "home" | "explore" | "library" | "downloads" | "settings";

const APP_PAGES: AppPage[] = ["home", "explore", "library", "downloads", "settings"];

export interface GlobalShortcutsActions {
  onNavigate: (page: AppPage) => void;
  onOpenSearch: () => void;
  onOpenShortcuts: () => void;
  onBack: () => void;
  onCloseSearch: () => void;
  onCloseTokenModal: () => void;
  searchOpen: boolean;
  tokenModalOpen: boolean;
}

function isPlayerOpen(): boolean {
  return Boolean(document.querySelector('[data-streambert-player="true"]'));
}

function hasDialogOpen(): boolean {
  return Boolean(document.querySelector('[role="dialog"]'));
}

/**
 * Global desktop shortcuts.
 *
 * Every shortcut is suppressed while a modal dialog or the video player is open
 * (Radix/player own the keyboard), and while focus sits in a text entry so
 * typing "?" or "/" never triggers navigation.
 */
export function useGlobalShortcuts(actions: GlobalShortcutsActions): void {
  const {
    onNavigate,
    onOpenSearch,
    onOpenShortcuts,
    onBack,
    onCloseSearch,
    onCloseTokenModal,
    searchOpen,
    tokenModalOpen,
  } = actions;

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.repeat) {
        return;
      }
      if (event.key === "Escape" && (searchOpen || tokenModalOpen)) {
        event.preventDefault();
        if (searchOpen) {
          onCloseSearch();
        } else {
          onCloseTokenModal();
        }
        return;
      }
      if (isPlayerOpen() || hasDialogOpen()) {
        return;
      }

      const target = event.target as HTMLElement | null;
      if (isTextInputElement(target) || target?.tagName === "SELECT") {
        return;
      }

      const mod = event.ctrlKey || event.metaKey;
      const key = event.key.toLowerCase();

      if (mod && !event.altKey) {
        if (key >= "1" && key <= "5") {
          event.preventDefault();
          onNavigate(APP_PAGES[Number(key) - 1]);
          return;
        }
        if (key === ",") {
          event.preventDefault();
          onNavigate("settings");
          return;
        }
        if (key === "k" || key === "f") {
          event.preventDefault();
          onOpenSearch();
          return;
        }
        if (key === "e") {
          event.preventDefault();
          onNavigate("explore");
          return;
        }
        if (key === "/") {
          event.preventDefault();
          onOpenShortcuts();
          return;
        }
        return;
      }

      if (!mod && !event.altKey) {
        if (event.key === "?") {
          event.preventDefault();
          onOpenShortcuts();
          return;
        }
        if (event.key === "/") {
          event.preventDefault();
          onOpenSearch();
          return;
        }
      }

      if (event.altKey && !mod && event.key === "ArrowLeft") {
        event.preventDefault();
        onBack();
        return;
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    onNavigate,
    onOpenSearch,
    onOpenShortcuts,
    onBack,
    onCloseSearch,
    onCloseTokenModal,
    searchOpen,
    tokenModalOpen,
  ]);
}