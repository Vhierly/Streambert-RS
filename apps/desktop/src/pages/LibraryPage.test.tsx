import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
// Preload the lazy nav routes at module-eval time. First-time Vite transform
// under parallel Vitest workers can outlast Testing Library's 1s findBy timeout.
import "@/pages/ExplorePage";
import "@/pages/DownloadsPage";
import "@/pages/SettingsPage";
import App from "../App";
import { DEMO_MOVIES } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { DetailPage } from "./DetailPage";
import { LibraryPage } from "./LibraryPage";

const { listenMock } = vi.hoisted(() => ({
  listenMock: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

describe("Library 2.0, Collections, Calendar, Stats, Import & Sync", () => {
  beforeEach(() => {
    listenMock.mockReset();
    window.history.replaceState({}, "", "/?demo=1");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("navigates to Library from App, filters statuses, increments episodes, and switches tabs", async () => {
    const upsertSpy = vi.spyOn(api, "upsertLibraryEntry");

    render(<App />);

    const navLibrary = await screen.findByRole("button", { name: /^Library$/i });
    fireEvent.click(navLibrary);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Library 2.0" }),
    ).toBeInTheDocument();

    // Seeded demo shelf shows Frieren (Watching) and Dune: Part Two (Completed).
    expect(await screen.findByText(/Frieren: Beyond Journey's End/i)).toBeInTheDocument();
    expect(screen.getByText(/Dune: Part Two/i)).toBeInTheDocument();

    // Filter to Completed hides Frieren.
    fireEvent.click(screen.getByRole("button", { name: /^Completed/i }));
    expect(screen.getByText(/Dune: Part Two/i)).toBeInTheDocument();
    expect(screen.queryByText(/Frieren: Beyond Journey's End/i)).not.toBeInTheDocument();

    // Back to All, increment episode on Frieren.
    fireEvent.click(screen.getByRole("button", { name: /^All/i }));
    const frierenRow = (await screen.findByText(/Frieren: Beyond Journey's End/i)).closest(
      "[data-library-row]",
    ) as HTMLElement;
    fireEvent.click(within(frierenRow).getByRole("button", { name: "+1 Ep" }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          tmdb_id: 209867,
          episodes_watched: 13,
        }),
      );
    });

    // Check Calendar & Stats sub-tabs.
    fireEvent.click(screen.getByRole("button", { name: "Calendar" }));
    expect(await screen.findByText(/Upcoming Airings/i)).toBeInTheDocument();
    expect(screen.getByText(/2026-12-10/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Stats" }));
    expect(await screen.findByText(/Estimated Watch Hours/i)).toBeInTheDocument();
  });

  it("serializes +1 Ep double-clicks to +2 and disables row updates while pending (#285)", async () => {
    let releaseFirst: (() => void) | null = null;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const originalUpsert = api.upsertLibraryEntry.bind(api);
    const upsertSpy = vi
      .spyOn(api, "upsertLibraryEntry")
      .mockImplementationOnce(async (req) => {
        await firstGate;
        return originalUpsert(req);
      })
      .mockImplementation((req) => originalUpsert(req));

    render(<LibraryPage />);

    const frierenRow = (await screen.findByText(/Frieren: Beyond Journey's End/i)).closest(
      "[data-library-row]",
    ) as HTMLElement;
    const incrementBtn = within(frierenRow).getByRole("button", { name: "+1 Ep" });
    fireEvent.click(incrementBtn);
    fireEvent.click(incrementBtn);

    expect(within(frierenRow).getByLabelText(/Status for Frieren/i)).toBeDisabled();
    expect(within(frierenRow).getByLabelText(/Rating for Frieren/i)).toBeDisabled();
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledTimes(1);
    });

    (releaseFirst as (() => void) | null)?.();

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledTimes(2);
    });
    expect(upsertSpy.mock.calls.map(([req]) => req.episodes_watched)).toEqual([13, 14]);
    await waitFor(() => {
      expect(within(frierenRow).getByText("Episodes: 14 / 40")).toBeInTheDocument();
      expect(within(frierenRow).getByLabelText(/Status for Frieren/i)).not.toBeDisabled();
    });
  });

  it("creates custom collections, adds entries, and deletes collections", async () => {
    const createColSpy = vi.spyOn(api, "createCustomCollection");
    const addColSpy = vi.spyOn(api, "addEntryToCollection");

    render(<LibraryPage />);

    expect(await screen.findByText(/Dune: Part Two/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Collections" }));
    fireEvent.change(screen.getByLabelText("Collection name"), {
      target: { value: "Sci-Fi Greats" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Create Collection" }));

    await waitFor(() => {
      expect(createColSpy).toHaveBeenCalledWith("Sci-Fi Greats", null);
    });
    expect(await screen.findByText("Sci-Fi Greats")).toBeInTheDocument();

    const card = screen.getByText("Sci-Fi Greats").closest("[data-collection-card]") as HTMLElement;
    const addSelect = within(card).getByLabelText("Add entry to collection");
    fireEvent.change(addSelect, { target: { value: "tmdb:movie:693134" } });

    await waitFor(() => {
      expect(addColSpy).toHaveBeenCalledWith(expect.any(String), "tmdb:movie:693134");
    });

    fireEvent.click(within(card).getByRole("button", { name: "Delete Collection" }));
    await waitFor(() => {
      expect(screen.queryByText("Sci-Fi Greats")).not.toBeInTheDocument();
    });
  });

  it("imports IMDb CSV, Letterboxd CSV, MAL XML and triggers PKCE cloud sync", async () => {
    const importSpy = vi.spyOn(api, "importLibraryFile");
    const oauthSpy = vi.spyOn(api, "startOAuthPkce");
    const syncSpy = vi.spyOn(api, "syncCloudProvider");

    render(<LibraryPage />);

    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));

    fireEvent.change(screen.getByLabelText("Import format"), {
      target: { value: "imdb_csv" },
    });
    fireEvent.change(screen.getByLabelText("Import payload"), {
      target: {
        value:
          "Const,Your Rating,Title,Title Type,Runtime (mins),Genres\n" +
          "tt0816692,10,Interstellar,movie,169,\"Adventure, Drama, Sci-Fi\"\n",
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Import Library" }));

    await waitFor(() => {
      expect(importSpy).toHaveBeenCalledWith("imdb_csv", expect.stringContaining("Interstellar"));
    });
    expect(await screen.findByText(/Imported 1/i)).toBeInTheDocument();

    // Cloud Sync card: enter Client ID + Client Secret, connect PKCE, then Sync Now.
    const anilistCard = screen.getByTestId("sync-card-anilist");
    fireEvent.change(within(anilistCard).getByLabelText("Client ID"), {
      target: { value: "demo-anilist-client" },
    });
    const secretInput = within(anilistCard).getByLabelText("Client Secret");
    expect(secretInput).toHaveAttribute("type", "password");
    expect(secretInput).toHaveAttribute("autocomplete", "off");
    fireEvent.change(secretInput, {
      target: { value: "demo-anilist-secret" },
    });
    fireEvent.click(within(anilistCard).getByRole("button", { name: "Connect PKCE" }));

    await waitFor(() => {
      expect(oauthSpy).toHaveBeenCalledWith(
        "anilist",
        "demo-anilist-client",
        "demo-anilist-secret",
      );
    });
    await waitFor(() => {
      expect(within(anilistCard).getByLabelText("Client Secret")).toHaveValue("");
    });

    const syncBtn = await within(anilistCard).findByRole("button", { name: "Sync Now" });
    fireEvent.click(syncBtn);
    await waitFor(() => {
      expect(syncSpy).toHaveBeenCalledWith("anilist", "demo-anilist-client");
    });
  });

  it("lets the user set and update Library status from DetailPage while preserving existing fields", async () => {
    await api.upsertLibraryEntry({
      id: `tmdb:movie:${DEMO_MOVIES[0].id}`,
      media_kind: "Movie",
      tmdb_id: DEMO_MOVIES[0].id,
      title: DEMO_MOVIES[0].title!,
      status: "watching",
      rating: 9,
      notes: "Rewatching in 4K",
    });
    const upsertSpy = vi.spyOn(api, "upsertLibraryEntry");

    render(
      <DetailPage
        item={DEMO_MOVIES[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const statusSelect = await screen.findByLabelText("Library status");
    await waitFor(() => {
      expect(statusSelect).toHaveValue("watching");
    });
    fireEvent.change(statusSelect, { target: { value: "plan_to_watch" } });

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          tmdb_id: DEMO_MOVIES[0].id,
          status: "plan_to_watch",
          rating: 9,
          notes: "Rewatching in 4K",
        }),
      );
    });
  });

  it("keeps the latest DetailPage library status when an older status request fails (#289)", async () => {
    await api.upsertLibraryEntry({
      id: `tmdb:movie:${DEMO_MOVIES[0].id}`,
      media_kind: "Movie",
      tmdb_id: DEMO_MOVIES[0].id,
      title: DEMO_MOVIES[0].title!,
      status: "watching",
      rating: 9,
      notes: "Rewatching in 4K",
    });
    let rejectFirst: ((err: Error) => void) | null = null;
    const firstRequest = new Promise<never>((_, reject) => {
      rejectFirst = reject;
    });
    const originalUpsert = api.upsertLibraryEntry.bind(api);
    const upsertSpy = vi
      .spyOn(api, "upsertLibraryEntry")
      .mockImplementationOnce(() => firstRequest)
      .mockImplementation((req) => originalUpsert(req));

    render(
      <DetailPage
        item={DEMO_MOVIES[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const statusSelect = await screen.findByLabelText("Library status");
    await waitFor(() => {
      expect(statusSelect).toHaveValue("watching");
    });

    fireEvent.change(statusSelect, { target: { value: "completed" } });
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledTimes(1);
    });
    fireEvent.change(statusSelect, { target: { value: "dropped" } });
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledTimes(2);
    });
    expect(statusSelect).toHaveValue("dropped");

    await act(async () => {
      rejectFirst?.(new Error("older request failed"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(statusSelect).toHaveValue("dropped");
    expect(upsertSpy.mock.calls[1]?.[0]).toEqual(
      expect.objectContaining({ status: "dropped", rating: 9, notes: "Rewatching in 4K" }),
    );
  });

  it("caps +1 Ep at total_episodes and supports manual OAuth code completion fallback", async () => {
    await api.upsertLibraryEntry({
      id: "tmdb:tv:999",
      media_kind: "Tv",
      tmdb_id: 999,
      title: "Short Miniseries",
      status: "watching",
      episodes_watched: 3,
      total_episodes: 3,
    });

    vi.spyOn(api, "startOAuthPkce").mockResolvedValue({
      provider: "trakt",
      authorize_url: "https://oauth.example.invalid/trakt",
      redirect_uri: "http://127.0.0.1:45678/callback",
      state: "st",
    });
    const completeSpy = vi.spyOn(api, "completeOAuthCode");

    render(<LibraryPage />);

    const miniRow = (await screen.findByText("Short Miniseries")).closest(
      "[data-library-row]",
    ) as HTMLElement;
    expect(within(miniRow).getByRole("button", { name: "+1 Ep" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Import & Sync" }));
    const traktCard = screen.getByTestId("sync-card-trakt");
    fireEvent.change(within(traktCard).getByLabelText("Client ID"), {
      target: { value: "trakt-client" },
    });
    fireEvent.click(within(traktCard).getByRole("button", { name: "Connect PKCE" }));

    const codeInput = await within(traktCard).findByLabelText(/manual OAuth code/i);
    fireEvent.change(codeInput, { target: { value: "auth_code_123" } });
    fireEvent.click(within(traktCard).getByRole("button", { name: "Complete" }));

    await waitFor(() => {
      expect(completeSpy).toHaveBeenCalledWith("trakt", "auth_code_123");
    });
    expect(await within(traktCard).findByRole("button", { name: "Sync Now" })).toBeInTheDocument();
  });

  it("subscribes to oauth://completed in Tauri runtime and narrows fallback polling to getSyncStatuses", async () => {
    window.history.replaceState({}, "", "/");
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    let oauthHandler:
      | ((event: { payload: { provider: "anilist" | "trakt"; ok: boolean; error: string | null } }) => void)
      | null = null;
    const unlistenSpy = vi.fn();
    listenMock.mockImplementationOnce(async (_event: string, cb: typeof oauthHandler) => {
      oauthHandler = cb;
      return unlistenSpy;
    });

    const listEntriesSpy = vi.spyOn(api, "listLibraryEntries").mockResolvedValue([]);
    vi.spyOn(api, "listCustomCollections").mockResolvedValue([]);
    vi.spyOn(api, "getAiringCalendar").mockResolvedValue([]);
    vi.spyOn(api, "getLibraryStats").mockResolvedValue({
      total_entries: 0,
      movies_count: 0,
      tv_count: 0,
      status_counts: { watching: 0, plan_to_watch: 0, completed: 0, on_hold: 0, dropped: 0 },
      total_episodes_watched: 0,
      estimated_watch_hours: 0,
      average_rating: null,
      top_genres: [],
    });
    const syncStatusesSpy = vi
      .spyOn(api, "getSyncStatuses")
      .mockResolvedValue([
        { provider: "anilist", connected: false, last_synced_at: null, last_summary: null },
        { provider: "trakt", connected: false, last_synced_at: null, last_summary: null },
      ]);
    const oauthSpy = vi.spyOn(api, "startOAuthPkce").mockResolvedValue({
      provider: "anilist",
      authorize_url: "https://oauth.example.invalid/anilist",
      redirect_uri: "http://127.0.0.1:45678/callback",
      state: "st",
    });

    let capturedPollCallback: (() => void) | null = null;
    const setIntervalSpy = vi
      .spyOn(window, "setInterval")
      .mockImplementation((cb: TimerHandler, ms?: number) => {
        // `waitFor` also schedules short intervals through window.setInterval.
        if (ms === 10_000) {
          capturedPollCallback = cb as () => void;
        }
        return 1 as unknown as number;
      });
    vi.spyOn(window, "clearInterval").mockImplementation(() => {});

    const { unmount } = render(<LibraryPage />);

    expect(await screen.findByRole("heading", { level: 1, name: "Library 2.0" })).toBeInTheDocument();
    expect(listenMock).toHaveBeenCalledWith("oauth://completed", expect.any(Function));

    fireEvent.click(screen.getByRole("button", { name: "Import & Sync" }));
    const anilistCard = screen.getByTestId("sync-card-anilist");
    fireEvent.change(within(anilistCard).getByLabelText("Client ID"), {
      target: { value: "anilist-client" },
    });
    fireEvent.click(within(anilistCard).getByRole("button", { name: "Connect PKCE" }));

    await waitFor(() => {
      expect(oauthSpy).toHaveBeenCalledWith("anilist", "anilist-client");
    });
    await waitFor(() => {
      expect(setIntervalSpy).toHaveBeenCalledWith(expect.any(Function), 10_000);
    });

    const entriesCallsBeforePoll = listEntriesSpy.mock.calls.length;
    const statusCallsBeforePoll = syncStatusesSpy.mock.calls.length;

    // Fallback poll while still disconnected calls getSyncStatuses() only, not loadAll().
    await act(async () => {
      capturedPollCallback?.();
      await Promise.resolve();
    });
    expect(syncStatusesSpy.mock.calls.length).toBe(statusCallsBeforePoll + 1);
    expect(listEntriesSpy.mock.calls.length).toBe(entriesCallsBeforePoll);

    // Pushing oauth://completed triggers loadAll() once and renders Sync Now.
    syncStatusesSpy.mockResolvedValue([
      { provider: "anilist", connected: true, last_synced_at: null, last_summary: null },
      { provider: "trakt", connected: false, last_synced_at: null, last_summary: null },
    ]);
    await act(async () => {
      oauthHandler?.({ payload: { provider: "anilist", ok: true, error: null } });
    });

    expect(await within(anilistCard).findByRole("button", { name: "Sync Now" })).toBeInTheDocument();
    expect(listEntriesSpy.mock.calls.length).toBe(entriesCallsBeforePoll + 1);

    unmount();
    expect(unlistenSpy).toHaveBeenCalledTimes(1);
  });

  it("prefills persisted client_id from sync status and reuses it on Sync Now", async () => {
    vi.spyOn(api, "getSyncStatuses").mockResolvedValue([
      {
        provider: "anilist",
        connected: false,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
      },
      {
        provider: "trakt",
        connected: true,
        last_synced_at: null,
        last_summary: null,
        client_id: "persisted-trakt-123",
      },
    ]);
    const syncSpy = vi.spyOn(api, "syncCloudProvider").mockResolvedValue({
      provider: "trakt",
      imported: 2,
      updated: 0,
      synced_at: 1_700_000_100,
    });

    render(<LibraryPage />);

    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));
    const traktCard = screen.getByTestId("sync-card-trakt");
    const clientInput = within(traktCard).getByLabelText("Client ID");
    expect(clientInput).toHaveValue("persisted-trakt-123");

    fireEvent.click(within(traktCard).getByRole("button", { name: "Sync Now" }));
    await waitFor(() => {
      expect(syncSpy).toHaveBeenCalledWith("trakt", "persisted-trakt-123");
    });
  });

  it("shows validation error instead of falling back to streambert-client when client_id is missing", async () => {
    vi.spyOn(api, "getSyncStatuses").mockResolvedValue([
      {
        provider: "anilist",
        connected: false,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
      },
      {
        provider: "trakt",
        connected: true,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
      },
    ]);
    const syncSpy = vi.spyOn(api, "syncCloudProvider");

    render(<LibraryPage />);

    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));
    const traktCard = screen.getByTestId("sync-card-trakt");
    fireEvent.click(within(traktCard).getByRole("button", { name: "Sync Now" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      /Enter your Trakt OAuth Client ID first/i,
    );
    expect(syncSpy).not.toHaveBeenCalled();
  });

  it("toggles per-provider auto-scrobble, updates threshold, and flushes pending offline scrobbles (#139)", async () => {
    const updateScrobbleSpy = vi.spyOn(api, "updateScrobbleSettings");
    const flushSpy = vi.spyOn(api, "flushScrobbleQueue");

    // Seed an offline scrobble by enabling trakt auto-scrobble while disconnected, then crossing threshold.
    await api.updateScrobbleSettings({
      completion_threshold_pct: 85,
      auto_update_library: true,
      auto_scrobble_anilist: false,
      auto_scrobble_trakt: true,
    });
    await api.saveWatchProgress("Movie", 99123, undefined, undefined, 95, 100, {
      title: "Offline Film",
      imdbId: "tt9912300",
    });

    // Connect Trakt via PKCE in demo mode so the card shows Connected + pending queue + auto-scrobble toggle.
    await api.startOAuthPkce("trakt", "trakt-cid-1");

    render(<LibraryPage />);

    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));

    const traktCard = screen.getByTestId("sync-card-trakt");
    expect(within(traktCard).getByText(/1 pending in offline queue/i)).toBeInTheDocument();

    const toggle = within(traktCard).getByRole("switch", {
      name: /Auto-scrobble watched episodes for Trakt\.tv/i,
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    fireEvent.click(toggle);

    await waitFor(() => {
      expect(updateScrobbleSpy).toHaveBeenCalledWith(
        expect.objectContaining({ auto_scrobble_trakt: false }),
      );
    });

    fireEvent.click(within(traktCard).getByRole("button", { name: "Retry Queued" }));
    await waitFor(() => {
      expect(flushSpy).toHaveBeenCalledWith("trakt");
    });
    expect(await screen.findByText(/Flushed trakt queue: 1 pushed, 0 remaining/i)).toBeInTheDocument();

    // Update completion threshold slider in Import & Sync tab.
    const slider = screen.getByLabelText("Watch completion threshold");
    fireEvent.change(slider, { target: { value: "90" } });
    await waitFor(() => {
      expect(updateScrobbleSpy).toHaveBeenCalledWith(
        expect.objectContaining({ completion_threshold_pct: 90 }),
      );
    });
  });

  it("shows OAuth account names and health badges for active and auto-refresh sessions (#145)", async () => {
    const nowSecs = Math.floor(Date.now() / 1000);
    vi.spyOn(api, "getSyncStatuses").mockResolvedValue([
      {
        provider: "anilist",
        connected: true,
        last_synced_at: nowSecs - 120,
        last_summary: "2 imported, 0 updated",
        client_id: "ani-client",
        account_name: "ani_killy",
        expires_at: nowSecs + 30 * 24 * 60 * 60,
        has_refresh_token: false,
        needs_reauth: false,
      },
      {
        provider: "trakt",
        connected: true,
        last_synced_at: nowSecs - 60,
        last_summary: "1 imported, 0 updated",
        client_id: "trakt-client",
        account_name: "trakt_killy",
        expires_at: nowSecs + 3 * 60 * 60,
        has_refresh_token: true,
        needs_reauth: false,
      },
    ]);

    render(<LibraryPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));

    const anilistCard = screen.getByTestId("sync-card-anilist");
    expect(within(anilistCard).getByText("Active")).toBeInTheDocument();
    expect(within(anilistCard).getByText("Account: ani_killy")).toBeInTheDocument();
    expect(within(anilistCard).getByText(/Expires in 30 days/i)).toBeInTheDocument();
    expect(within(anilistCard).getByText(/Last synced:/i)).toBeInTheDocument();

    const traktCard = screen.getByTestId("sync-card-trakt");
    expect(within(traktCard).getByText("Auto-refresh ready")).toBeInTheDocument();
    expect(within(traktCard).getByText("Account: trakt_killy")).toBeInTheDocument();
    expect(within(traktCard).getByText(/Expires in 3 hours/i)).toBeInTheDocument();
    expect(within(traktCard).queryByRole("alert")).not.toBeInTheDocument();
  });

  it("prompts Reconnect for expired OAuth sessions without a refresh token and reuses stored client id (#145)", async () => {
    const nowSecs = Math.floor(Date.now() / 1000);
    vi.spyOn(api, "getSyncStatuses").mockResolvedValue([
      {
        provider: "anilist",
        connected: false,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
      },
      {
        provider: "trakt",
        connected: false,
        last_synced_at: nowSecs - 86400,
        last_summary: "1 imported, 0 updated",
        client_id: "stored-trakt-client",
        account_name: "trakt_killy",
        expires_at: nowSecs - 60,
        has_refresh_token: false,
        needs_reauth: false,
      },
    ]);
    const oauthSpy = vi.spyOn(api, "startOAuthPkce").mockResolvedValue({
      provider: "trakt",
      authorize_url: "https://oauth.example.invalid/trakt",
      redirect_uri: "http://127.0.0.1:45678/callback",
      state: "st",
    });
    vi.spyOn(window, "open").mockImplementation(() => null);

    render(<LibraryPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));

    const traktCard = screen.getByTestId("sync-card-trakt");
    expect(within(traktCard).getByText("Expired — Reconnect")).toBeInTheDocument();
    expect(within(traktCard).getByText("Account: trakt_killy")).toBeInTheDocument();
    expect(within(traktCard).getByText(/Token expired/i)).toBeInTheDocument();
    expect(within(traktCard).getByText(/Last synced:/i)).toBeInTheDocument();
    expect(within(traktCard).getByRole("alert")).toHaveTextContent(
      /Session expired — Reconnect your Trakt\.tv account/i,
    );
    expect(within(traktCard).queryByRole("button", { name: "Connect PKCE" })).not.toBeInTheDocument();

    fireEvent.click(within(traktCard).getByRole("button", { name: "Reconnect" }));
    await waitFor(() => {
      expect(oauthSpy).toHaveBeenCalledWith("trakt", "stored-trakt-client");
    });
  });

  it("prompts Reconnect when needs_reauth is true even with a future expires_at (#165)", async () => {
    const nowSecs = Math.floor(Date.now() / 1000);
    vi.spyOn(api, "getSyncStatuses").mockResolvedValue([
      {
        provider: "anilist",
        connected: false,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
      },
      {
        provider: "trakt",
        connected: false,
        last_synced_at: nowSecs - 3600,
        last_summary: null,
        client_id: "stored-trakt-client",
        account_name: "trakt_killy",
        expires_at: nowSecs + 86400,
        has_refresh_token: true,
        needs_reauth: true,
      },
    ]);
    const oauthSpy = vi.spyOn(api, "startOAuthPkce").mockResolvedValue({
      provider: "trakt",
      authorize_url: "https://oauth.example.invalid/trakt",
      redirect_uri: "http://127.0.0.1:45678/callback",
      state: "st",
    });
    vi.spyOn(window, "open").mockImplementation(() => null);

    render(<LibraryPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Import & Sync" }));

    const traktCard = screen.getByTestId("sync-card-trakt");
    expect(within(traktCard).getByText("Expired — Reconnect")).toBeInTheDocument();
    expect(within(traktCard).getByRole("alert")).toHaveTextContent(
      /Session expired — Reconnect your Trakt\.tv account/i,
    );
    expect(within(traktCard).queryByRole("button", { name: "Connect PKCE" })).not.toBeInTheDocument();
    expect(within(traktCard).queryByRole("button", { name: "Sync Now" })).not.toBeInTheDocument();

    fireEvent.click(within(traktCard).getByRole("button", { name: "Reconnect" }));
    await waitFor(() => {
      expect(oauthSpy).toHaveBeenCalledWith("trakt", "stored-trakt-client");
    });
  });

  it("combines shelf search, media type, status, and sort with empty-filter reset", async () => {
    render(<LibraryPage />);
    await screen.findByText("Frieren: Beyond Journey's End");

    const rowOrder = () =>
      Array.from(document.querySelectorAll<HTMLElement>("[data-library-row]")).map((row) =>
        row.textContent?.includes("Frieren") ? "Frieren" : "Dune",
      );

    // Default order is Recently Updated (Frieren updated later than Dune).
    expect(rowOrder()).toEqual(["Frieren", "Dune"]);

    const sortSelect = screen.getByLabelText("Sort library");
    fireEvent.change(sortSelect, { target: { value: "rating" } });
    expect(rowOrder()).toEqual(["Frieren", "Dune"]); // 10 vs 9

    fireEvent.change(sortSelect, { target: { value: "progress" } });
    expect(rowOrder()).toEqual(["Frieren", "Dune"]); // 12 vs 1 episodes

    fireEvent.change(sortSelect, { target: { value: "title" } });
    expect(rowOrder()).toEqual(["Dune", "Frieren"]); // A–Z

    const searchInput = screen.getByLabelText("Search library");

    // Search matches genres too (both share Adventure).
    fireEvent.change(searchInput, { target: { value: "adventure" } });
    expect(rowOrder()).toEqual(["Dune", "Frieren"]);
    expect(screen.getByText("Dune: Part Two")).toBeInTheDocument();
    expect(screen.getByText("Frieren: Beyond Journey's End")).toBeInTheDocument();

    // Combine with media type and status filters.
    fireEvent.click(screen.getByRole("button", { name: "Series" }));
    expect(rowOrder()).toEqual(["Frieren"]);

    fireEvent.click(screen.getByRole("button", { name: /^Watching/ }));
    expect(rowOrder()).toEqual(["Frieren"]);

    fireEvent.change(searchInput, { target: { value: "science" } });
    expect(screen.getByText("No matching items")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    await waitFor(() => {
      expect(rowOrder()).toEqual(["Dune", "Frieren"]);
    });
    expect(screen.getByLabelText("Search library")).toHaveValue("");
    expect(screen.getByRole("button", { name: "Media type All" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // Explicit search clear X restores the shelf while keeping sort.
    fireEvent.change(searchInput, { target: { value: "dune" } });
    expect(rowOrder()).toEqual(["Dune"]);
    fireEvent.click(screen.getByRole("button", { name: "Clear library search" }));
    expect(screen.getByLabelText("Search library")).toHaveValue("");
    expect(rowOrder()).toEqual(["Dune", "Frieren"]);
  });

  it("keeps library update errors visible after the action-triggered refresh resolves", async () => {
    vi.spyOn(api, "upsertLibraryEntry").mockRejectedValueOnce(new Error("save failed"));
    render(<LibraryPage />);

    const frierenRow = (await screen.findByText("Frieren: Beyond Journey's End")).closest(
      "[data-library-row]",
    ) as HTMLElement;
    fireEvent.click(within(frierenRow).getByRole("button", { name: /\+1 Ep/i }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent("save failed");
    });

    // Allow the finally-triggered loadAll refresh to settle.
    await new Promise((resolve) => setTimeout(resolve, 25));
    expect(screen.getByRole("alert")).toHaveTextContent("save failed");
    expect(within(frierenRow).getByText(/Episodes: 12 \//)).toBeInTheDocument();
  });
});
