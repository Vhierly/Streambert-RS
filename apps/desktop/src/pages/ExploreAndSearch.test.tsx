import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
// Preload the lazy nav routes at module-eval time. First-time Vite transform
// under parallel Vitest workers can outlast Testing Library's 1s findBy timeout.
import "@/pages/LibraryPage";
import "@/pages/DownloadsPage";
import "@/pages/SettingsPage";
import App from "../App";
import { MediaCard } from "../components/MediaCard";
import { SearchModal } from "../components/SearchModal";
import { api, isDemoPreviewEnabled, resetDemoState } from "../lib/ipc";
import type { MediaItem, SmartSearchResponse } from "../types/catalog";
import { ExplorePage } from "./ExplorePage";
import { HomePage } from "./HomePage";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("App Shell, Onboarding, Home, Explore & Smart Search", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders TokenSetupModal when bootstrap reports has_tmdb_token: false and supports Demo Preview and token save", async () => {
    const setTokenSpy = vi.spyOn(api, "setTmdbToken");

    render(<App />);

    const dialog = await screen.findByRole("dialog");
    expect(dialog).toBeInTheDocument();

    const tokenInput = within(dialog).getByLabelText("TMDB Read Access Token");
    expect(tokenInput).toHaveAttribute("type", "password");

    const previewButton = within(dialog).getByRole("button", { name: /Preview Demo Catalog/i });
    fireEvent.click(previewButton);

    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    // Also verify saving a token calls api.setTmdbToken and closes the modal without leaking the token
    cleanup();
    resetDemoState();
    render(<App />);

    const dialog2 = await screen.findByRole("dialog");
    const secret = "tmdb_secret_token_98765";
    fireEvent.change(within(dialog2).getByLabelText("TMDB Read Access Token"), {
      target: { value: secret },
    });
    fireEvent.click(within(dialog2).getByRole("button", { name: /Save Token/i }));

    await waitFor(() => {
      expect(setTokenSpy).toHaveBeenCalledWith(secret);
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    expect(document.body.textContent).not.toContain(secret);
  });

  it("keeps demo preview active when token save fails and exits preview when token save succeeds", async () => {
    const setTokenSpy = vi.spyOn(api, "setTmdbToken");

    render(<App />);

    const dialog = await screen.findByRole("dialog", {}, { timeout: 5000 });
    fireEvent.click(within(dialog).getByRole("button", { name: /Preview Demo Catalog/i }));

    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    expect(isDemoPreviewEnabled()).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    const openTokenModal = await screen.findByRole(
      "button",
      { name: "Set TMDB token" },
      { timeout: 5000 },
    );
    fireEvent.click(openTokenModal);

    const tokenModal = await screen.findByRole("dialog", {}, { timeout: 5000 });
    const tokenInput = within(tokenModal).getByLabelText("TMDB Read Access Token");

    setTokenSpy.mockRejectedValueOnce(new Error("Token validation failed"));
    fireEvent.change(tokenInput, { target: { value: "invalid_token_123" } });
    fireEvent.click(within(tokenModal).getByRole("button", { name: /Save Token/i }));

    expect(await within(tokenModal).findByRole("alert")).toHaveTextContent(
      "Token validation failed",
    );
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(isDemoPreviewEnabled()).toBe(true);

    setTokenSpy.mockResolvedValueOnce({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    fireEvent.change(tokenInput, { target: { value: "valid_token_456" } });
    fireEvent.click(within(tokenModal).getByRole("button", { name: /Save Token/i }));

    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    expect(isDemoPreviewEnabled()).toBe(false);
  });

  it("opens SearchModal on Ctrl+F, searches Frieren on Anime tab, and prevents stale response overwrites", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();

    const staleSearch = deferred<SmartSearchResponse>();
    const freshAnimeSearch = deferred<SmartSearchResponse>();

    const smartSearchSpy = vi
      .spyOn(api, "smartSearch")
      .mockImplementation((query, _page, tab) => {
        if (tab === "All" && query === "Frieren") {
          return staleSearch.promise;
        }
        return freshAnimeSearch.promise;
      });

    render(<App />);

    await screen.findByText("Trending today");

    fireEvent.keyDown(window, { key: "f", ctrlKey: true });

    const searchDialog = await screen.findByRole("dialog", { name: "Smart search" });
    const searchInput = within(searchDialog).getByPlaceholderText(
      "Search movies, series, anime, people...",
    );
    expect(searchInput).toHaveFocus();

    fireEvent.change(searchInput, { target: { value: "Frieren" } });

    await waitFor(() => {
      expect(smartSearchSpy).toHaveBeenCalledWith("Frieren", 1, "All");
    });

    const animeTab = within(searchDialog).getByRole("tab", { name: "Anime" });
    fireEvent.mouseDown(animeTab);
    fireEvent.click(animeTab);

    await waitFor(() => {
      expect(smartSearchSpy).toHaveBeenCalledWith("Frieren", 1, "Anime");
    });

    const freshItem: MediaItem = {
      id: 209867,
      media_type: "tv",
      name: "Frieren: Beyond Journey's End",
      first_air_date: "2023-09-29",
      vote_average: 8.9,
      is_anime: true,
    };

    freshAnimeSearch.resolve({
      page: 1,
      total_pages: 1,
      results: [freshItem],
    });

    expect(
      await within(searchDialog).findByText("Frieren: Beyond Journey's End"),
    ).toBeInTheDocument();

    // Now resolve the older "All" request with a stale item that must be ignored
    staleSearch.resolve({
      page: 1,
      total_pages: 1,
      results: [
        {
          id: 999999,
          media_type: "movie",
          title: "Stale Result Should Not Render",
          release_date: "2020-01-01",
        },
      ],
    });

    await waitFor(() => {
      expect(
        within(searchDialog).queryByText("Stale Result Should Not Render"),
      ).not.toBeInTheDocument();
      expect(
        within(searchDialog).getByText("Frieren: Beyond Journey's End"),
      ).toBeInTheDocument();
    });

    // ArrowDown + Enter opens the selected result in Detail view and closes modal
    fireEvent.keyDown(searchInput, { key: "ArrowDown" });
    fireEvent.keyDown(searchInput, { key: "Enter" });
    await waitFor(() => {
      expect(
        screen.queryByRole("dialog", { name: "Smart search" }),
      ).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Back/i })).toBeInTheDocument();
    });

    // Re-open with Ctrl+F and verify Escape closes the SearchModal
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(
      await screen.findByRole("dialog", { name: "Smart search" }),
    ).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => {
      expect(
        screen.queryByRole("dialog", { name: "Smart search" }),
      ).not.toBeInTheDocument();
    });
  });

  it("wires SearchModal combobox aria-activedescendant and scrolls the active option into view", async () => {
    const scrollSpy = vi.fn();
    const previousScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scrollSpy;
    try {
      vi.spyOn(api, "smartSearch").mockResolvedValue({
        page: 1,
        total_pages: 1,
        results: [
          { id: 1, media_type: "movie", title: "First Result" },
          { id: 2, media_type: "movie", title: "Second Result" },
        ],
      });

      render(<SearchModal open={true} onClose={vi.fn()} onSelectItem={vi.fn()} />);

      const input = await screen.findByPlaceholderText(
        "Search movies, series, anime, people...",
      );
      expect(input).toHaveAttribute("role", "combobox");
      fireEvent.change(input, { target: { value: "Result" } });

      const firstOption = await screen.findByRole("option", { name: /First Result/i });
      const secondOption = screen.getByRole("option", { name: /Second Result/i });
      expect(firstOption.id).toBeTruthy();
      expect(input).toHaveAttribute("aria-controls", screen.getByRole("listbox").id);
      await waitFor(() => {
        expect(input).toHaveAttribute("aria-activedescendant", firstOption.id);
      });

      fireEvent.keyDown(input, { key: "ArrowDown" });
      await waitFor(() => {
        expect(input).toHaveAttribute("aria-activedescendant", secondOption.id);
      });
      expect(scrollSpy).toHaveBeenCalledWith({ block: "nearest" });
    } finally {
      Element.prototype.scrollIntoView = previousScroll;
    }
  });

  it("navigates to Explore via Ctrl+E, filters by Anime Series, and selects an item with Surprise Me", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();

    const discoverSpy = vi.spyOn(api, "discoverCatalog");

    render(<App />);
    await screen.findByText("Trending today");

    fireEvent.keyDown(window, { key: "e", ctrlKey: true });

    const animeSeriesTab = await screen.findByRole("tab", { name: "Anime series" });
    fireEvent.mouseDown(animeSeriesTab);
    fireEvent.click(animeSeriesTab);

    await waitFor(() => {
      expect(discoverSpy).toHaveBeenCalledWith(
        expect.objectContaining({ mode: "AnimeTv" }),
        1,
        "US",
      );
    });

    expect(await screen.findByText("Frieren: Beyond Journey's End")).toBeInTheDocument();

    const surpriseBtn = screen.getByRole("button", { name: /Surprise Me/i });
    fireEvent.click(surpriseBtn);

    // Detail placeholder view opens for the selected anime item
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Back/i })).toBeInTheDocument();
    });
  });

  it("renders hero title and trending shelves in HomePage from fetchHomeTrending", async () => {
    const data = await api.fetchHomeTrending();
    const onOpenDetail = vi.fn();
    const onOpenExplore = vi.fn();

    render(
      <HomePage
        data={data}
        loading={false}
        onOpenDetail={onOpenDetail}
        onOpenExplore={onOpenExplore}
      />,
    );

    expect(
      screen.getByRole("heading", { level: 1, name: "Dune: Part Two" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Trending today")).toBeInTheDocument();
    expect(screen.getByText("Popular films")).toBeInTheDocument();
    expect(screen.getByText("Series and anime")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /View Details/i }));
    expect(onOpenDetail).toHaveBeenCalledWith(data.hero);
  });

  it("shows Checking for new episodes indicator, New episodes shelf, and unreleased MediaCard badge", async () => {
    const data = await api.fetchHomeTrending();
    const onOpenDetail = vi.fn();
    const onRefresh = vi.fn();

    const { rerender } = render(
      <HomePage
        data={data}
        loading={false}
        checkingNewEpisodes={true}
        newEpisodes={[]}
        onOpenDetail={onOpenDetail}
        onOpenExplore={vi.fn()}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent(/Checking for new episodes…/i);

    rerender(
      <HomePage
        data={data}
        loading={false}
        checkingNewEpisodes={false}
        newEpisodes={[
          {
            tmdb_id: 95396,
            title: "Severance",
            season_number: 2,
            episode_number: 4,
            episode_name: "Woe's Hollow",
            air_date: "2026-12-05",
            next_air_date: "2026-12-12",
          },
        ]}
        onRefreshNewEpisodes={onRefresh}
        onOpenDetail={onOpenDetail}
        onOpenExplore={vi.fn()}
      />,
    );

    expect(screen.getByText("New episodes")).toBeInTheDocument();
    expect(screen.getByText(/New • S2 E4/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Check again/i }));
    expect(onRefresh).toHaveBeenCalledTimes(1);

    const futureDate = new Date(Date.now() + 10 * 86_400_000).toISOString().slice(0, 10);
    render(
      <MediaCard
        item={{
          id: 9001,
          media_type: "movie",
          title: "Future Odyssey",
          release_date: futureDate,
        }}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText(/In \d+d/i)).toBeInTheDocument();
  });

  it("cancels pending SearchModal debounce timer on immediate tab switch and blocks Ctrl+F during playback", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();
    const smartSearchSpy = vi.spyOn(api, "smartSearch");

    render(<App />);
    await screen.findByText("Trending today");

    // Simulate active player overlay in DOM: Ctrl+F must not open SearchModal underneath.
    const playerMarker = document.createElement("div");
    playerMarker.setAttribute("data-streambert-player", "true");
    document.body.appendChild(playerMarker);
    try {
      fireEvent.keyDown(window, { key: "f", ctrlKey: true });
      expect(screen.queryByRole("dialog", { name: "Smart search" })).not.toBeInTheDocument();
    } finally {
      playerMarker.remove();
    }

    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    const searchDialog = await screen.findByRole("dialog", { name: "Smart search" });
    const searchInput = within(searchDialog).getByPlaceholderText(
      "Search movies, series, anime, people...",
    );

    // Type query and switch to Anime tab within 180ms: old "All" timer must be cancelled.
    fireEvent.change(searchInput, { target: { value: "Frieren" } });
    const animeTab = within(searchDialog).getByRole("tab", { name: "Anime" });
    fireEvent.mouseDown(animeTab);
    fireEvent.click(animeTab);

    await new Promise((r) => setTimeout(r, 240));
    expect(smartSearchSpy).not.toHaveBeenCalledWith("Frieren", 1, "All");
    expect(smartSearchSpy).toHaveBeenCalledTimes(1);
    expect(smartSearchSpy).toHaveBeenCalledWith("Frieren", 1, "Anime");
  });

  it("supports ExplorePage pagination (Load more), original language, and watch region filters", async () => {
    const discoverSpy = vi
      .spyOn(api, "discoverCatalog")
      .mockResolvedValueOnce({
        media_kind: "Movie",
        page: 1,
        total_pages: 2,
        results: [
          {
            id: 101,
            media_type: "movie",
            title: "Page One Film",
            release_date: "2024-01-01",
          },
        ],
      })
      .mockResolvedValueOnce({
        media_kind: "Movie",
        page: 2,
        total_pages: 2,
        results: [
          {
            id: 102,
            media_type: "movie",
            title: "Page Two Film",
            release_date: "2024-02-01",
          },
        ],
      })
      .mockResolvedValueOnce({
        media_kind: "Movie",
        page: 1,
        total_pages: 1,
        results: [
          {
            id: 103,
            media_type: "movie",
            title: "Japanese Region Film",
            release_date: "2024-03-01",
          },
        ],
      });

    render(<ExplorePage onOpenDetail={vi.fn()} />);

    expect(await screen.findByText("Page One Film")).toBeInTheDocument();
    expect(screen.getByText("Page 1 of 2")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Load more/i }));
    expect(await screen.findByText("Page Two Film")).toBeInTheDocument();
    expect(screen.getByText("Page One Film")).toBeInTheDocument();
    expect(screen.getByText("Page 2 of 2")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Watch region"), {
      target: { value: "JP" },
    });

    await waitFor(() => {
      expect(discoverSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ mode: "Movie" }),
        1,
        "JP",
      );
    });
    expect(await screen.findByText("Japanese Region Film")).toBeInTheDocument();
  });

  it("ignores gamepad tab cycling and search triggers while a non-player modal dialog is open (#48)", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();

    let activeButton: number | null = null;
    const prevGetGamepads = navigator.getGamepads;
    Object.defineProperty(navigator, "getGamepads", {
      configurable: true,
      value: () => [
        {
          id: "Test Gamepad",
          connected: true,
          axes: [0, 0, 0, 0],
          buttons: Array.from({ length: 16 }, (_, idx) => ({
            pressed: activeButton === idx,
            touched: activeButton === idx,
            value: activeButton === idx ? 1 : 0,
          })),
        },
      ],
    });

    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-label", "Active Modal");

    try {
      render(<App />);
      await screen.findByText("Trending today");

      document.body.appendChild(dialog);
      window.dispatchEvent(new Event("gamepadconnected"));

      // RB (button 5) must not switch away from Home while a dialog is open.
      activeButton = 5;
      await new Promise((r) => setTimeout(r, 80));
      expect(screen.getByText("Trending today")).toBeInTheDocument();
      expect(screen.queryByRole("tab", { name: "Anime series" })).not.toBeInTheDocument();

      // Y (button 3) must not stack Smart search over the open dialog.
      activeButton = 3;
      await new Promise((r) => setTimeout(r, 80));
      expect(screen.queryByRole("dialog", { name: "Smart search" })).not.toBeInTheDocument();

      // Remove synthetic dialog and verify RB works normally outside dialogs.
      dialog.remove();
      activeButton = null;
      await new Promise((r) => setTimeout(r, 40));
      activeButton = 5;
      await waitFor(() => {
        expect(screen.getByRole("tab", { name: "Anime series" })).toBeInTheDocument();
      });
    } finally {
      dialog.remove();
      Object.defineProperty(navigator, "getGamepads", {
        configurable: true,
        value: prevGetGamepads,
      });
    }
  });
});
