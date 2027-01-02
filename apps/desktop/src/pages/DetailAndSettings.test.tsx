import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
// Preload the lazy nav routes at module-eval time. First-time Vite transform
// under parallel Vitest workers can outlast Testing Library's 1s findBy timeout.
import "@/pages/ExplorePage";
import "@/pages/LibraryPage";
import "@/pages/DownloadsPage";
import App from "../App";
import { TokenSetupModal } from "../components/TokenSetupModal";
import { DEMO_ANIME, DEMO_MOVIES, DEMO_PEOPLE } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { isGamepadEnabled, setGamepadEnabled } from "../lib/gamepad";
import * as updaterModule from "../lib/updater";
import type { BootstrapStatus } from "../types/catalog";
import { DetailPage } from "./DetailPage";
import { SettingsPage } from "./SettingsPage";

describe("DetailPage, SettingsPage & Shell Polish", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    setGamepadEnabled(true);
    resetDemoState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders movie detail, roadmap actions, and recommendations in DetailPage", async () => {
    const detailSpy = vi.spyOn(api, "fetchMediaDetail");
    const onBack = vi.fn();
    const onSelectMedia = vi.fn();

    render(
      <DetailPage
        item={DEMO_MOVIES[0]}
        onBack={onBack}
        onSelectMedia={onSelectMedia}
      />,
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith("Movie", DEMO_MOVIES[0].id);
    });

    expect(
      await screen.findByRole("heading", { level: 1, name: "Dune: Part Two" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/Science Fiction/i)).toBeInTheDocument();

    // Recommendations shelf
    expect(await screen.findByText(/More like this/i)).toBeInTheDocument();
    const recButton = screen.getByRole("button", { name: /Oppenheimer/i });
    fireEvent.click(recButton);
    expect(onSelectMedia).toHaveBeenCalledWith(
      expect.objectContaining({ id: 872585 }),
    );
  });

  it("renders anime detail, AniList season guide, switches TV seasons, and opens cast filmography drawer", async () => {
    const fetchSeasonSpy = vi.spyOn(api, "fetchTvSeason");
    const fetchPersonSpy = vi.spyOn(api, "fetchPersonCredits");
    const onBack = vi.fn();
    const onSelectMedia = vi.fn();

    render(
      <DetailPage
        item={DEMO_ANIME[0]}
        onBack={onBack}
        onSelectMedia={onSelectMedia}
      />,
    );

    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "Frieren: Beyond Journey's End",
      }),
    ).toBeInTheDocument();

    // AniList season guide
    expect(screen.getByText("AniList Season Guide")).toBeInTheDocument();
    const seasonGuide = screen.getByRole("region", { name: /AniList season guide/i });
    expect(within(seasonGuide).getByText(/28 episodes/i)).toBeInTheDocument();
    expect(within(seasonGuide).getByText(/12 episodes/i)).toBeInTheDocument();

    // Loads TV Season 1 episodes initially
    await waitFor(() => {
      expect(fetchSeasonSpy).toHaveBeenCalledWith(209867, 1);
    });
    expect(await screen.findByText(/The Journey's End/i)).toBeInTheDocument();
    expect(await screen.findByText(/Season 1\s*•\s*28 episodes/i)).toBeInTheDocument();

    // Switch to Season 2 via Netflix-style season dropdown
    const seasonSelect = screen.getByLabelText(/Select season/i);
    fireEvent.change(seasonSelect, { target: { value: "2" } });

    await waitFor(() => {
      expect(fetchSeasonSpy).toHaveBeenCalledWith(209867, 2);
    });
    expect(await screen.findByText(/Northern Plateau/i)).toBeInTheDocument();
    expect(await screen.findByText(/Season 2\s*•\s*12 episodes/i)).toBeInTheDocument();

    // Click a cast member to open Filmography drawer
    const castButton = screen.getByRole("button", {
      name: /Denis Villeneuve/i,
    });
    fireEvent.click(castButton);

    await waitFor(() => {
      expect(fetchPersonSpy).toHaveBeenCalledWith(137427);
    });

    const personDialog = await screen.findByRole("dialog");
    expect(within(personDialog).getByText("Denis Villeneuve")).toBeInTheDocument();
    const creditCard = await within(personDialog).findByRole("button", {
      name: /Blade Runner 2049/i,
    });
    fireEvent.click(creditCard);

    expect(onSelectMedia).toHaveBeenCalledWith(
      expect.objectContaining({ id: 335984 }),
    );
  });

  it("renders person profile and combined filmography when DetailPage opens a person item", async () => {
    const fetchPersonSpy = vi.spyOn(api, "fetchPersonCredits");
    const onSelectMedia = vi.fn();

    render(
      <DetailPage
        item={DEMO_PEOPLE[0]}
        onBack={vi.fn()}
        onSelectMedia={onSelectMedia}
      />,
    );

    await waitFor(() => {
      expect(fetchPersonSpy).toHaveBeenCalledWith(137427);
    });

    expect(
      await screen.findByRole("heading", { level: 1, name: "Denis Villeneuve" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/Directing/i)).toBeInTheDocument();

    const movieBtn = await screen.findByRole("button", {
      name: /Dune: Part Two/i,
    });
    fireEvent.click(movieBtn);
    expect(onSelectMedia).toHaveBeenCalledWith(
      expect.objectContaining({ id: 693134 }),
    );
  });

  it("displays unreleased hero countdown and unreleased episode badge in DetailPage", async () => {
    const futureMovieDate = new Date(Date.now() + 12 * 86_400_000).toISOString().slice(0, 10);
    const futureEpDate = new Date(Date.now() + 6 * 86_400_000).toISOString().slice(0, 10);

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue({
      id: 777001,
      media_type: "tv",
      name: "Future Chronicle",
      first_air_date: futureMovieDate,
      seasons: [{ id: 1, name: "Season 1", season_number: 1, episode_count: 1 }],
    });
    vi.spyOn(api, "fetchTvSeason").mockResolvedValue({
      id: 1,
      name: "Season 1",
      season_number: 1,
      episodes: [
        {
          id: 90001,
          name: "Premiere Episode",
          episode_number: 1,
          season_number: 1,
          air_date: futureEpDate,
        },
      ],
    });

    render(
      <DetailPage
        item={{
          id: 777001,
          media_type: "tv",
          name: "Future Chronicle",
          first_air_date: futureMovieDate,
        }}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    expect(await screen.findByText(/Not released yet/i)).toBeInTheDocument();
    expect(screen.getAllByText(/Unreleased/i).length).toBeGreaterThanOrEqual(2);
    expect(screen.getByText(/Airs in/i)).toBeInTheDocument();
    expect(await screen.findByText(/Unreleased • In \d+d/i)).toBeInTheDocument();
  });

  it("clears false unreleased badges for aired anime episodes via AniList next_airing_episode", async () => {
    const laggedTmdbEp11Date = new Date(Date.now() + 4 * 86_400_000).toISOString().slice(0, 10);
    const laggedTmdbEp12Date = new Date(Date.now() + 11 * 86_400_000).toISOString().slice(0, 10);
    const nextAiringAt = Math.floor((Date.now() + 6 * 86_400_000) / 1000);

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue({
      id: 777002,
      media_type: "tv",
      name: "Overgeared",
      first_air_date: "2026-10-01",
      is_anime: true,
      anilist_seasons: [
        {
          season_num: 1,
          id: 212888,
          mal_id: 64340,
          status: "RELEASING",
          next_airing_episode: 12,
          next_airing_at: nextAiringAt,
          title: "Overgeared",
          episodes: 12,
          year: 2026,
          month: 10,
        },
      ],
      seasons: [{ id: 1, name: "Season 1", season_number: 1, episode_count: 12 }],
    });
    vi.spyOn(api, "fetchTvSeason").mockResolvedValue({
      id: 1,
      name: "Season 1",
      season_number: 1,
      episodes: [
        {
          id: 91011,
          name: "Episode Eleven",
          episode_number: 11,
          season_number: 1,
          air_date: laggedTmdbEp11Date,
          runtime: 24,
        },
        {
          id: 91012,
          name: "Episode Twelve",
          episode_number: 12,
          season_number: 1,
          air_date: laggedTmdbEp12Date,
          runtime: 24,
        },
      ],
    });

    render(
      <DetailPage
        item={{
          id: 777002,
          media_type: "tv",
          name: "Overgeared",
          first_air_date: "2026-10-01",
        }}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    expect(await screen.findByText("Episode Eleven")).toBeInTheDocument();
    expect(screen.getByText("Episode Twelve")).toBeInTheDocument();
    const badges = screen.getAllByText(/Unreleased • In \d+d/i);
    expect(badges).toHaveLength(1);
    const ep11Row = screen.getByRole("button", { name: /Play episode 11: Episode Eleven/i });
    const ep12Row = screen.getByRole("button", { name: /Play episode 12: Episode Twelve/i });
    expect(ep11Row.textContent).not.toMatch(/Unreleased/i);
    expect(ep12Row.textContent).toMatch(/Unreleased • In \d+d/i);
  });

  it("configures DoH live, probes latency, rejects invalid http:// custom URL, updates language, clears token, and shows credits in SettingsPage", async () => {
    const setDohSpy = vi.spyOn(api, "setDohSettings");
    const probeSpy = vi.spyOn(api, "testDohConnection");
    const setLangSpy = vi.spyOn(api, "setTmdbLanguage");
    const clearTokenSpy = vi.spyOn(api, "clearTmdbToken");

    const initialBootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: {
        enabled: false,
        provider: "cloudflare",
        custom_url: "",
      },
      app_version: "0.1.0-test",
    };

    const onBootstrapUpdated = vi.fn();
    const onDohUpdated = vi.fn();
    const onOpenTokenModal = vi.fn();

    render(
      <SettingsPage
        bootstrap={initialBootstrap}
        onBootstrapUpdated={onBootstrapUpdated}
        onDohUpdated={onDohUpdated}
        onOpenTokenModal={onOpenTokenModal}
      />,
    );

    // Enable DoH toggle
    const dohToggle = screen.getByLabelText(
      "Enable Anti-ISP Encrypted DNS (DoH)",
    );
    fireEvent.click(dohToggle);

    await waitFor(() => {
      expect(setDohSpy).toHaveBeenCalledWith({
        enabled: true,
        provider: "cloudflare",
        custom_url: "",
      });
      expect(onDohUpdated).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: true, provider: "cloudflare" }),
      );
    });

    // Switch provider to quad9
    const providerSelect = screen.getByLabelText("DoH provider");
    fireEvent.change(providerSelect, { target: { value: "quad9" } });

    await waitFor(() => {
      expect(setDohSpy).toHaveBeenCalledWith({
        enabled: true,
        provider: "quad9",
        custom_url: "",
      });
      expect(onDohUpdated).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: true, provider: "quad9" }),
      );
    });

    // Test Latency probe
    const testBtn = screen.getByRole("button", { name: /Test Latency/i });
    fireEvent.click(testBtn);

    await waitFor(() => {
      expect(probeSpy).toHaveBeenCalled();
    });
    expect(await screen.findByText(/Connected\s+\d+ ms/i)).toBeInTheDocument();

    // Reject invalid http:// custom URL without clobbering saved state
    const callCountBeforeInvalid = onDohUpdated.mock.calls.length;
    fireEvent.change(providerSelect, { target: { value: "custom" } });
    const customInput = screen.getByPlaceholderText(
      "https://dns.example/dns-query",
    );
    fireEvent.change(customInput, {
      target: { value: "http://insecure.example/dns-query" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Save Custom URL/i }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/https:\/\//i);
    });
    expect(onDohUpdated.mock.calls.length).toBe(callCountBeforeInvalid);

    // Change TMDB language to id-ID
    const langSelect = screen.getByLabelText("Metadata language");
    fireEvent.change(langSelect, { target: { value: "id-ID" } });

    await waitFor(() => {
      expect(setLangSpy).toHaveBeenCalledWith("id-ID");
      expect(onBootstrapUpdated).toHaveBeenCalledWith(
        expect.objectContaining({ tmdb_language: "id-ID" }),
      );
    });

    // Clear TMDB token
    fireEvent.click(screen.getByRole("button", { name: /Clear Token/i }));
    await waitFor(() => {
      expect(clearTokenSpy).toHaveBeenCalled();
      expect(onBootstrapUpdated).toHaveBeenCalledWith(
        expect.objectContaining({ has_tmdb_token: false }),
      );
    });

    // Credits links
    const truelockLink = screen.getByRole("link", {
      name: /truelockmc\/streambert/i,
    });
    expect(truelockLink).toHaveAttribute(
      "href",
      "https://github.com/truelockmc/streambert",
    );
    const vhierlyLink = screen.getByRole("link", {
      name: /Vhierly\/streambert/i,
    });
    expect(vhierlyLink).toHaveAttribute(
      "href",
      "https://github.com/Vhierly/streambert",
    );
  });

  it("tests saved TMDB tokens in Settings and validates modal tokens before saving (#145)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const testTokenSpy = vi
      .spyOn(api, "testTmdbToken")
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("TMDB token is malformed; paste a v4 Read Access Token (JWT)"));

    const { unmount } = render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Test Token" }));
    await waitFor(() => {
      expect(testTokenSpy).toHaveBeenCalledWith();
    });
    expect(await screen.findByRole("status")).toHaveTextContent(
      /TMDB token is valid and authenticated/i,
    );

    fireEvent.click(screen.getByRole("button", { name: "Test Token" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/malformed.*v4/i);
    unmount();

    const onSaveToken = vi.fn().mockResolvedValue(undefined);
    const v3Token = "0123456789abcdef0123456789abcdef";
    testTokenSpy.mockRejectedValueOnce(
      new Error("TMDB v3 API keys are not supported; paste a v4 Read Access Token (JWT)"),
    );

    render(
      <TokenSetupModal
        open={true}
        onSaveToken={onSaveToken}
        onEnableDemoPreview={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    fireEvent.change(screen.getByLabelText("TMDB Read Access Token"), {
      target: { value: v3Token },
    });
    fireEvent.click(screen.getByRole("button", { name: /Save Token/i }));

    await waitFor(() => {
      expect(testTokenSpy).toHaveBeenLastCalledWith(v3Token);
    });
    const modalAlert = await screen.findByRole("alert");
    expect(modalAlert).toHaveTextContent(/v3.*v4/i);
    expect(modalAlert.textContent).not.toContain(v3Token);
    expect(onSaveToken).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /Save Token/i })).toBeEnabled();
  });

  it("returns to Explore when DetailPage is opened from Explore, and updates topbar DoH badge from Settings", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();

    render(<App />);
    await screen.findByText("Trending today");

    // Navigate to Explore via header nav
    const nav = screen.getByRole("navigation", { name: "Main navigation" });
    fireEvent.click(within(nav).getByRole("button", { name: /Explore/i }));
    const duneCard = await screen.findByRole("button", {
      name: /Dune: Part Two/i,
    });
    fireEvent.click(duneCard);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Dune: Part Two" }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Back/i }));

    // Should return to Explore page, not Home
    expect(
      await screen.findByRole("tablist", { name: "Catalog mode" }),
    ).toBeInTheDocument();

    // Navigate to Settings and enable DoH
    fireEvent.click(screen.getByRole("button", { name: /Settings/i }));
    expect(screen.queryByLabelText("Encrypted DNS active")).not.toBeInTheDocument();

    const dohToggle = await screen.findByLabelText(
      "Enable Anti-ISP Encrypted DNS (DoH)",
    );
    fireEvent.click(dohToggle);

    expect(await screen.findByLabelText("Encrypted DNS active")).toBeInTheDocument();
  });

  it("handles bootstrap failure without hanging homeLoading, and clears TokenSetupModal input on Escape", async () => {
    vi.spyOn(api, "bootstrap").mockRejectedValueOnce(
      new Error("Keychain locked"),
    );

    render(<App />);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Keychain locked");
    expect(
      screen.queryByText(/Loading curated catalog/i),
    ).not.toBeInTheDocument();

    cleanup();

    // Verify TokenSetupModal clears partial token + error when closed via Escape
    const { rerender } = render(
      <TokenSetupModal
        open={true}
        onSaveToken={vi.fn()}
        onEnableDemoPreview={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const input = screen.getByLabelText("TMDB Read Access Token");
    fireEvent.change(input, { target: { value: "partial_secret" } });
    fireEvent.click(screen.getByRole("button", { name: /Save Token/i }));

    // Re-render closed (as Escape handler in App sets open=false) and then re-open
    rerender(
      <TokenSetupModal
        open={false}
        onSaveToken={vi.fn()}
        onEnableDemoPreview={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    rerender(
      <TokenSetupModal
        open={true}
        onSaveToken={vi.fn()}
        onEnableDemoPreview={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByLabelText("TMDB Read Access Token")).toHaveValue("");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    cleanup();

    // Verify handleSaveToken separates setTmdbToken from loadHome rejection after modal closes
    vi.restoreAllMocks();
    window.history.replaceState({}, "", "/");
    resetDemoState();
    vi.spyOn(api, "fetchHomeTrending")
      .mockResolvedValueOnce({
        hero: null,
        trending_all: [],
        trending_movies: [],
        trending_tv: [],
      })
      .mockRejectedValueOnce(new Error("Trending feed unavailable"));

    render(<App />);
    const modal = await screen.findByRole("dialog");
    fireEvent.change(within(modal).getByLabelText("TMDB Read Access Token"), {
      target: { value: "valid_token_abc" },
    });
    fireEvent.click(within(modal).getByRole("button", { name: /Save Token/i }));

    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Trending feed unavailable",
    );
  });

  it("uses a compact single-row range picker and jump control for long-running seasons with 1553 episodes", async () => {
    const longShow = {
      id: 999001,
      media_type: "tv",
      name: "Doraemon",
      overview: "Gadget adventures.",
      seasons: [{ id: 7001, season_number: 1, name: "Season 1", episode_count: 1553 }],
    };
    const manyEpisodes = Array.from({ length: 1553 }, (_, idx) => ({
      id: 500000 + idx,
      episode_number: idx + 1,
      season_number: 1,
      name: `Gadget Episode ${idx + 1}`,
      overview: "",
      still_path: null,
      air_date: "2005-04-22",
      runtime: 24,
    }));

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue(longShow);
    vi.spyOn(api, "fetchTvSeason").mockResolvedValue({
      id: 7001,
      season_number: 1,
      name: "Season 1",
      episodes: manyEpisodes,
    });

    render(
      <DetailPage
        item={longShow}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    expect(await screen.findByText("Gadget Episode 1")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "13-24" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "All" })).not.toBeInTheDocument();

    const rangeSelect = screen.getByLabelText(/Select episode range/i);
    expect(rangeSelect).toHaveValue("0");
    expect(screen.getByText("Gadget Episode 50")).toBeInTheDocument();
    expect(screen.queryByText("Gadget Episode 51")).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText(/Next episode range/i));
    expect(await screen.findByText("Gadget Episode 51")).toBeInTheDocument();
    expect(screen.queryByText("Gadget Episode 1")).not.toBeInTheDocument();

    fireEvent.change(screen.getByLabelText(/Jump to episode number/i), {
      target: { value: "842" },
    });
    fireEvent.click(screen.getByRole("button", { name: /^Go$/i }));

    expect(await screen.findByText("Gadget Episode 842")).toBeInTheDocument();
    expect(screen.getByLabelText(/Select episode range/i)).toHaveValue("16");

    fireEvent.change(screen.getByLabelText(/Filter episodes/i), {
      target: { value: "1" },
    });
    expect(await screen.findByText(/Showing first 50 of/i)).toBeInTheDocument();
  });

  it("configures Ad & Tracker Filter, Discord Rich Presence, and Gamepad Navigation in SettingsPage", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.1.0-test",
    };
    const setPrivacySpy = vi.spyOn(api, "setPrivacySettings");
    const setDiscordSpy = vi.spyOn(api, "setDiscordRpcSettings");
    const clearHistorySpy = vi.spyOn(api, "clearWatchProgress");
    const onWatchHistoryCleared = vi.fn();

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
        watchHistoryCount={2}
        onWatchHistoryCleared={onWatchHistoryCleared}
      />,
    );

    expect(
      await screen.findByRole("heading", { level: 2, name: /Privacy & Experience/i }),
    ).toBeInTheDocument();

    const domainInput = screen.getByLabelText(/Custom blocked domain/i);
    fireEvent.change(domainInput, { target: { value: "tracker.example.org" } });
    fireEvent.click(screen.getByRole("button", { name: /Add domain/i }));

    await waitFor(() => {
      expect(setPrivacySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          custom_blocked_domains: ["tracker.example.org"],
        }),
      );
    });
    expect(await screen.findByText("tracker.example.org")).toBeInTheDocument();

    const discordToggle = screen.getByLabelText(/Enable Discord Rich Presence/i);
    fireEvent.click(discordToggle);

    await waitFor(() => {
      expect(setDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: true }),
      );
    });

    const gamepadToggle = screen.getByLabelText(/Enable Gamepad Navigation/i);
    expect(gamepadToggle).toHaveAttribute("aria-checked", "true");
    fireEvent.click(gamepadToggle);
    expect(gamepadToggle).toHaveAttribute("aria-checked", "false");
    expect(isGamepadEnabled()).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: /Clear watch history/i }));
    await waitFor(() => {
      expect(clearHistorySpy).toHaveBeenCalledTimes(1);
      expect(onWatchHistoryCleared).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText(/Watch history cleared\./i)).toBeInTheDocument();
  });

  it("tests URLs against the privacy filter, displays recent_blocked, and preserves Discord disabled state during Test Discord", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.2.0",
    };

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const testUrlInput = await screen.findByLabelText(/Test URL against privacy filter/i);
    fireEvent.change(testUrlInput, {
      target: { value: "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Test URL filter/i }));

    expect(await screen.findByText(/Blocked by filter/i)).toBeInTheDocument();
    expect(screen.getByText("Recent blocked domains")).toBeInTheDocument();
    expect(screen.getByText("pagead2.googlesyndication.com")).toBeInTheDocument();

    const discordToggle = screen.getByLabelText(/Enable Discord Rich Presence/i);
    expect(discordToggle).toHaveAttribute("aria-checked", "false");

    fireEvent.click(screen.getByRole("button", { name: /Test Discord/i }));
    await waitFor(() => {
      expect(screen.getByText(/Discord desktop client not detected/i)).toBeInTheDocument();
    });
    expect(discordToggle).toHaveAttribute("aria-checked", "false");
  });

  it("restores disabled Discord RPC state when Test Discord activity IPC rejects (#200)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const setDiscordSpy = vi.spyOn(api, "setDiscordRpcSettings");
    const updateSpy = vi
      .spyOn(api, "updateDiscordActivity")
      .mockRejectedValueOnce(new Error("activity IPC failed"));

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const discordToggle = await screen.findByLabelText(/Enable Discord Rich Presence/i);
    expect(discordToggle).toHaveAttribute("aria-checked", "false");

    fireEvent.click(screen.getByRole("button", { name: /Test Discord/i }));

    expect(await screen.findByText("activity IPC failed")).toBeInTheDocument();
    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledTimes(1);
      expect(setDiscordSpy).toHaveBeenCalledTimes(2);
    });
    expect(setDiscordSpy).toHaveBeenNthCalledWith(
      1,
      expect.objectContaining({ enabled: true }),
    );
    expect(setDiscordSpy).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({ enabled: false }),
    );
    expect(discordToggle).toHaveAttribute("aria-checked", "false");
  });

  it("keeps unsaved custom DoH URL draft across bootstrap refreshes and focused resyncs (#291)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "custom", custom_url: "https://saved.example/dns-query" },
      app_version: "0.6.6",
    };
    const { rerender } = render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const input = await screen.findByLabelText(/Custom HTTPS DoH URL/i);
    expect(input).toHaveValue("https://saved.example/dns-query");

    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "https://draft.example/dns-query" } });

    rerender(
      <SettingsPage
        bootstrap={{
          ...bootstrap,
          has_tmdb_token: false,
          tmdb_language: "fr-FR",
          doh: { ...bootstrap.doh },
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );
    expect(input).toHaveValue("https://draft.example/dns-query");

    rerender(
      <SettingsPage
        bootstrap={{
          ...bootstrap,
          doh: {
            enabled: true,
            provider: "custom",
            custom_url: "https://remote.example/dns-query",
          },
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );
    expect(input).toHaveValue("https://draft.example/dns-query");
  });

  it("applies saved custom DoH URL on first load and normalized value after successful save (#291)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "custom", custom_url: "https://saved.example/dns-query" },
      app_version: "0.6.6",
    };
    const applySpy = vi.spyOn(api, "setDohSettings").mockResolvedValue({
      ok: true,
      active_server: "https://normalized.example/dns-query",
      settings: {
        enabled: true,
        provider: "custom",
        custom_url: "https://normalized.example/dns-query",
      },
    });
    const onDohUpdated = vi.fn();

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={onDohUpdated}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const input = await screen.findByLabelText(/Custom HTTPS DoH URL/i);
    expect(input).toHaveValue("https://saved.example/dns-query");
    fireEvent.change(input, {
      target: { value: "  https://normalized.example/dns-query  " },
    });
    fireEvent.click(screen.getByRole("button", { name: /Save Custom URL/i }));

    await waitFor(() => {
      expect(applySpy).toHaveBeenCalledWith({
        enabled: true,
        provider: "custom",
        custom_url: "https://normalized.example/dns-query",
      });
      expect(onDohUpdated).toHaveBeenCalledWith(
        expect.objectContaining({ custom_url: "https://normalized.example/dns-query" }),
      );
      expect(input).toHaveValue("https://normalized.example/dns-query");
    });
  });

  it("keeps typed Discord Application ID when deferred status load resolves and saves typed ID (#291)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    let resolveStatus:
      | ((status: Awaited<ReturnType<typeof api.getDiscordRpcStatus>>) => void)
      | undefined;
    const statusPromise = new Promise<Awaited<ReturnType<typeof api.getDiscordRpcStatus>>>(
      (resolve) => {
        resolveStatus = resolve;
      },
    );
    const getStatusSpy = vi
      .spyOn(api, "getDiscordRpcStatus")
      .mockReturnValue(statusPromise);
    const setDiscordSpy = vi.spyOn(api, "setDiscordRpcSettings");

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const input = await screen.findByLabelText(/Discord Application ID/i);
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "123456789012345678" } });

    (resolveStatus as (status: Awaited<ReturnType<typeof api.getDiscordRpcStatus>>) => void)({
      enabled: false,
      connected: false,
      client_id: "999999999999999999",
      show_timestamps: false,
      current_activity: null,
      last_error: null,
    });

    await waitFor(() => {
      expect(getStatusSpy).toHaveBeenCalled();
      expect(screen.getByLabelText(/Show Discord elapsed timestamps/i)).toHaveAttribute(
        "aria-checked",
        "false",
      );
    });
    expect(input).toHaveValue("123456789012345678");

    fireEvent.click(screen.getByRole("button", { name: /Save Client ID/i }));
    await waitFor(() => {
      expect(setDiscordSpy).toHaveBeenCalledWith(expect.objectContaining({ client_id: "123456789012345678" }));
    });
  });

  it("shows saved Discord Application ID when status load completes without a dirty draft (#291)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    vi.spyOn(api, "getDiscordRpcStatus").mockResolvedValue({
      enabled: false,
      connected: false,
      client_id: "555555555555555555",
      show_timestamps: true,
      current_activity: null,
      last_error: null,
    });

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const input = await screen.findByLabelText(/Discord Application ID/i);
    await waitFor(() => {
      expect(input).toHaveValue("555555555555555555");
    });
  });

  it("renders DNS-over-HTTPS Scope transparency panel and supports Backup & Restore flow", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.2.0",
    };

    const exportSpy = vi.spyOn(api, "exportAppBackup");
    const previewSpy = vi.spyOn(api, "previewAppBackup");
    const restoreSpy = vi.spyOn(api, "restoreAppBackup");

    const prevCreate = URL.createObjectURL;
    const prevRevoke = URL.revokeObjectURL;
    const revokeMock = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: vi.fn().mockReturnValue("blob:http://localhost/backup"),
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      writable: true,
      value: revokeMock,
    });

    try {
      render(
        <SettingsPage
          bootstrap={bootstrap}
          onBootstrapUpdated={vi.fn()}
          onDohUpdated={vi.fn()}
          onOpenTokenModal={vi.fn()}
        />,
      );

      // Verify DoH Scope panel
      const scopePanel = await screen.findByLabelText("DNS-over-HTTPS Scope");
      expect(within(scopePanel).getByText("Protected by Rust DoH")).toBeInTheDocument();
      expect(within(scopePanel).getByText(/Outside Rust DoH/i)).toBeInTheDocument();

      // Export Backup JSON
      fireEvent.click(screen.getByRole("button", { name: /Export Backup JSON/i }));
      await waitFor(() => {
        expect(exportSpy).toHaveBeenCalledTimes(1);
      });
      const exported = await exportSpy.mock.results[0].value;
      expect(await screen.findByText(/SHA-256:/i)).toBeInTheDocument();
      expect(revokeMock).not.toHaveBeenCalled();
      await waitFor(
        () => {
          expect(revokeMock).toHaveBeenCalledWith("blob:http://localhost/backup");
        },
        { timeout: 1500 },
      );

      // Upload JSON file for preview
      const fileInput = screen.getByLabelText(/Choose backup JSON file/i);
      const backupFile = new File([exported.backup_json], exported.file_name, {
        type: "application/json",
      });
      if (typeof backupFile.text !== "function") {
        Object.defineProperty(backupFile, "text", {
          value: async () => exported.backup_json,
        });
      }
      fireEvent.change(fileInput, { target: { files: [backupFile] } });

      await waitFor(() => {
        expect(previewSpy).toHaveBeenCalledWith(exported.backup_json);
      });
      expect(await screen.findByText("Checksum verified")).toBeInTheDocument();

      // Switch to Full Replace mode and confirm restore
      fireEvent.click(screen.getByRole("radio", { name: "Full Replace" }));
      expect(screen.getByText(/Full Replace removes existing library entries/i)).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Restore Backup" }));
      fireEvent.click(screen.getByRole("button", { name: /Confirm Restore \(Full Replace\)/i }));

      await waitFor(() => {
        expect(restoreSpy).toHaveBeenCalledWith(exported.backup_json, true);
      });
      expect(await screen.findByText(/Safety backup saved:/i)).toBeInTheDocument();
    } finally {
      if (prevCreate) {
        Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: prevCreate });
      } else {
        delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
      }
      if (prevRevoke) {
        Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: prevRevoke });
      } else {
        delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
      }
    }
  });

  it("flags unavailable backup download_dir in preview and reports restore failure (#206)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const previewSpy = vi.spyOn(api, "previewAppBackup").mockResolvedValueOnce({
      version: 2,
      exported_at: "2026-12-09T00:00:00Z",
      sha256_verified: true,
      settings_count: 1,
      library_entries_count: 0,
      collections_count: 0,
      watch_progress_count: 0,
      has_download_settings: true,
      download_dir_available: false,
    });
    const restoreSpy = vi.spyOn(api, "restoreAppBackup").mockRejectedValueOnce(
      new Error(
        "download settings restore failed for 'Z:\\\\missing' (state rolled back): download directory does not exist",
      ),
    );

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const fileInput = await screen.findByLabelText(/Choose backup JSON file/i);
    const backupFile = new File(['{"version":2}'], "backup.json", {
      type: "application/json",
    });
    if (typeof backupFile.text !== "function") {
      Object.defineProperty(backupFile, "text", {
        value: async () => '{"version":2}',
      });
    }
    fireEvent.change(fileInput, { target: { files: [backupFile] } });

    await waitFor(() => {
      expect(previewSpy).toHaveBeenCalledWith('{"version":2}');
    });
    expect(
      await screen.findByText(
        /download folder in this backup is unavailable on this machine/i,
      ),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Restore Backup" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Restore \(Merge\)/i }));
    await waitFor(() => {
      expect(restoreSpy).toHaveBeenCalledWith('{"version":2}', false);
    });
    expect(
      await screen.findByText(/download settings restore failed/i),
    ).toBeInTheDocument();
  });

  it("inspects, deletes local backups and saves auto-backup schedule settings (#141)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const exported = await api.exportAppBackup();
    const previewLocalSpy = vi.spyOn(api, "previewLocalBackup");
    const deleteLocalSpy = vi.spyOn(api, "deleteLocalBackup");
    const setAutoSpy = vi.spyOn(api, "setAutoBackupSettings");

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText(exported.file_name)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /Inspect \/ Restore/i }));
    await waitFor(() => {
      expect(previewLocalSpy).toHaveBeenCalledWith(exported.file_name);
    });
    expect(await screen.findByText("Checksum verified")).toBeInTheDocument();
    expect(screen.getByText(/watch progress/i)).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: `Delete ${exported.file_name}` }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Confirm Delete" }));
    await waitFor(() => {
      expect(deleteLocalSpy).toHaveBeenCalledWith(exported.file_name);
    });
    await waitFor(() => {
      expect(screen.queryByText(exported.file_name)).not.toBeInTheDocument();
    });

    const autoToggle = screen.getByLabelText(/Enable automatic local backups/i);
    expect(autoToggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(autoToggle);
    expect(autoToggle).toHaveAttribute("aria-checked", "true");
    fireEvent.change(screen.getByLabelText(/Auto-backup interval/i), {
      target: { value: "168" },
    });
    fireEvent.change(screen.getByLabelText(/Auto-backup retention count/i), {
      target: { value: "3" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Save Schedule/i }));
    await waitFor(() => {
      expect(setAutoSpy).toHaveBeenCalledWith({
        enabled: true,
        interval_hours: 168,
        max_retained: 3,
      });
    });
    expect(
      await screen.findByText(/Automatic backups enabled every week/i),
    ).toBeInTheDocument();
  });

  it("shows error and retry for rejected getAutoBackupSettings instead of editable defaults (#166)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    vi.spyOn(api, "getAutoBackupSettings")
      .mockRejectedValueOnce(new Error("auto backup store unavailable"))
      .mockResolvedValueOnce({ enabled: true, interval_hours: 168, max_retained: 12 });

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const autoBackupAlert = (
      await screen.findByText(/Could not load automatic backup settings: auto backup store unavailable/i)
    ).closest('[role="alert"]');
    expect(autoBackupAlert).not.toBeNull();
    expect(screen.queryByLabelText(/Enable automatic local backups/i)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Save Schedule/i })).not.toBeInTheDocument();

    fireEvent.click(within(autoBackupAlert as HTMLElement).getByRole("button", { name: "Retry" }));

    await waitFor(() => {
      expect(screen.getByLabelText(/Enable automatic local backups/i)).toHaveAttribute(
        "aria-checked",
        "true",
      );
    });
    expect(screen.getByLabelText(/Auto-backup interval/i)).toHaveValue("168");
    expect(screen.getByLabelText(/Auto-backup retention count/i)).toHaveValue(12);
    expect(screen.queryByText(/Could not load automatic backup settings/i)).not.toBeInTheDocument();
  });

  it("shows error and retry for rejected listLocalBackups instead of empty state (#166)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const listBackupsSpy = vi
      .spyOn(api, "listLocalBackups")
      .mockRejectedValueOnce(new Error("backup directory unreadable"))
      .mockResolvedValueOnce([]);

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const localBackupsAlert = (
      await screen.findByText(/Could not load local backups: backup directory unreadable/i)
    ).closest('[role="alert"]');
    expect(localBackupsAlert).not.toBeNull();
    expect(screen.queryByText("No local backups saved yet.")).not.toBeInTheDocument();

    fireEvent.click(within(localBackupsAlert as HTMLElement).getByRole("button", { name: "Retry" }));

    expect(await screen.findByText("No local backups saved yet.")).toBeInTheDocument();
    expect(listBackupsSpy).toHaveBeenCalledTimes(2);
    expect(screen.queryByText(/Could not load local backups/i)).not.toBeInTheDocument();
  });

  it("preserves the local backup list and surfaces an error when post-export refresh fails (#166)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const exported = await api.exportAppBackup();
    const entry = {
      file_name: exported.file_name,
      size_bytes: 2048,
      modified_at: "2026-12-29 10:00",
    };
    const listBackupsSpy = vi
      .spyOn(api, "listLocalBackups")
      .mockResolvedValueOnce([entry])
      .mockRejectedValueOnce(new Error("refresh failed after export"));
    const prevCreate = URL.createObjectURL;
    const prevRevoke = URL.revokeObjectURL;
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: vi.fn().mockReturnValue("blob:http://localhost/backup"),
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      writable: true,
      value: vi.fn(),
    });

    try {
      render(
        <SettingsPage
          bootstrap={bootstrap}
          onBootstrapUpdated={vi.fn()}
          onDohUpdated={vi.fn()}
          onOpenTokenModal={vi.fn()}
        />,
      );

      expect(await screen.findByText(exported.file_name)).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: /Export Backup JSON/i }));

      expect(
        await screen.findByText(/Could not load local backups: refresh failed after export/i),
      ).toBeInTheDocument();
      expect(screen.getByText(exported.file_name)).toBeInTheDocument();
      expect(screen.queryByText("No local backups saved yet.")).not.toBeInTheDocument();
      expect(listBackupsSpy).toHaveBeenCalledTimes(2);
    } finally {
      if (prevCreate) {
        Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: prevCreate });
      } else {
        delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
      }
      if (prevRevoke) {
        Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: prevRevoke });
      } else {
        delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
      }
    }
  });

  it("preserves the local backup list and surfaces an error when post-delete refresh fails (#166)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const exported = await api.exportAppBackup();
    const entry = {
      file_name: exported.file_name,
      size_bytes: 2048,
      modified_at: "2026-12-29 10:00",
    };
    const listBackupsSpy = vi
      .spyOn(api, "listLocalBackups")
      .mockResolvedValueOnce([entry])
      .mockRejectedValueOnce(new Error("refresh failed after delete"));

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(await screen.findByText(exported.file_name)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: `Delete ${exported.file_name}` }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Delete" }));

    expect(
      await screen.findByText(/Could not load local backups: refresh failed after delete/i),
    ).toBeInTheDocument();
    expect(screen.getByText(exported.file_name)).toBeInTheDocument();
    expect(screen.queryByText("No local backups saved yet.")).not.toBeInTheDocument();
    expect(listBackupsSpy).toHaveBeenCalledTimes(2);
  });

  it("preserves the local backup list and surfaces an error when post-restore refresh fails (#166)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    const exported = await api.exportAppBackup();
    const entry = {
      file_name: exported.file_name,
      size_bytes: 2048,
      modified_at: "2026-12-29 10:00",
    };
    const listBackupsSpy = vi
      .spyOn(api, "listLocalBackups")
      .mockResolvedValueOnce([entry])
      .mockRejectedValueOnce(new Error("refresh failed after restore"));

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(await screen.findByText(exported.file_name)).toBeInTheDocument();
    const fileInput = screen.getByLabelText(/Choose backup JSON file/i);
    const backupFile = new File([exported.backup_json], exported.file_name, {
      type: "application/json",
    });
    if (typeof backupFile.text !== "function") {
      Object.defineProperty(backupFile, "text", {
        value: async () => exported.backup_json,
      });
    }
    fireEvent.change(fileInput, { target: { files: [backupFile] } });
    expect(await screen.findByText("Checksum verified")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Restore Backup" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Restore \(Merge\)/i }));

    expect(
      await screen.findByText(/Could not load local backups: refresh failed after restore/i),
    ).toBeInTheDocument();
    expect(screen.getByText(exported.file_name)).toBeInTheDocument();
    expect(screen.queryByText("No local backups saved yet.")).not.toBeInTheDocument();
    expect(listBackupsSpy).toHaveBeenCalledTimes(2);
  });

  it("renders the normal empty state when listLocalBackups resolves to no backups (#166)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: true, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    vi.spyOn(api, "listLocalBackups").mockResolvedValue([]);

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(await screen.findByText("No local backups saved yet.")).toBeInTheDocument();
    expect(screen.queryByText(/Could not load local backups/i)).not.toBeInTheDocument();
  });

  it("navigates cleanly between Person and Movie/TV in DetailPage without Rules-of-Hooks crash (#3)", async () => {
    const onBack = vi.fn();
    const onSelectMedia = vi.fn();

    const { rerender } = render(
      <DetailPage item={DEMO_PEOPLE[0]} onBack={onBack} onSelectMedia={onSelectMedia} />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Denis Villeneuve" }),
    ).toBeInTheDocument();

    // Same-instance rerender from Person -> Movie triggers the pre-fix Rules-of-Hooks crash.
    rerender(
      <DetailPage item={DEMO_MOVIES[0]} onBack={onBack} onSelectMedia={onSelectMedia} />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Dune: Part Two" }),
    ).toBeInTheDocument();

    // Reverse transition Movie -> TV -> Person -> Movie on the same instance.
    rerender(
      <DetailPage item={DEMO_ANIME[0]} onBack={onBack} onSelectMedia={onSelectMedia} />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Frieren: Beyond Journey's End" }),
    ).toBeInTheDocument();

    rerender(
      <DetailPage item={DEMO_PEOPLE[0]} onBack={onBack} onSelectMedia={onSelectMedia} />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Denis Villeneuve" }),
    ).toBeInTheDocument();

    rerender(
      <DetailPage item={DEMO_MOVIES[0]} onBack={onBack} onSelectMedia={onSelectMedia} />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Dune: Part Two" }),
    ).toBeInTheDocument();
  });

  it("syncs selectedSeason and advances to S2 E4 rather than S1 E4 when resuming from Season 2 (#25)", async () => {
    const multiSeasonShow = {
      id: 888001,
      media_type: "tv" as const,
      name: "Multi-Season Saga",
      overview: "Two seasons of testing.",
      seasons: [
        { id: 1, season_number: 1, name: "Season 1", episode_count: 4 },
        { id: 2, season_number: 2, name: "Season 2", episode_count: 4 },
      ],
    };

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue(multiSeasonShow);
    const fetchSeasonSpy = vi
      .spyOn(api, "fetchTvSeason")
      .mockImplementation(async (_id, seasonNumber) => ({
        id: seasonNumber,
        season_number: seasonNumber,
        name: `Season ${seasonNumber}`,
        episodes: [1, 2, 3, 4].map((epNum) => ({
          id: seasonNumber * 100 + epNum,
          season_number: seasonNumber,
          episode_number: epNum,
          name: `S${seasonNumber} Episode ${epNum}`,
          overview: "",
          still_path: null,
          air_date: "2024-01-01",
          runtime: 24,
        })),
      }));
    vi.spyOn(api, "listWatchProgress").mockResolvedValue([
      {
        key: "tv:888001:s2e3",
        media_kind: "Tv",
        tmdb_id: 888001,
        season: 2,
        episode: 3,
        position_secs: 600,
        duration_secs: 1440,
        updated_at: 1_700_000_500,
        title: "Multi-Season Saga",
        episode_name: "S2 Episode 3",
      },
    ]);

    render(
      <DetailPage
        item={multiSeasonShow}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    // Initially loads Season 1 while hero CTA advertises resuming S2 E3.
    await waitFor(() => {
      expect(fetchSeasonSpy).toHaveBeenCalledWith(888001, 1);
    });
    const resumeBtn = await screen.findByRole("button", { name: /Resume S2 E3/i });
    fireEvent.click(resumeBtn);

    // Resuming from S2 E3 switches selectedSeason to 2 and loads Season 2 episodes.
    await waitFor(() => {
      expect(fetchSeasonSpy).toHaveBeenCalledWith(888001, 2);
    });
    expect(await screen.findByText("S2 Episode 4")).toBeInTheDocument();

    // Play S2 E3 via Direct URL.
    const sourceDialog = await screen.findByRole("dialog");
    expect(within(sourceDialog).getByText(/S2 E3/i)).toBeInTheDocument();
    const directTab = within(sourceDialog).getByRole("tab", { name: /Direct URL/i });
    fireEvent.mouseDown(directTab);
    fireEvent.click(directTab);
    const urlInput = await within(sourceDialog).findByLabelText(/Direct stream URL/i);
    fireEvent.change(urlInput, {
      target: { value: "https://cdn.example.invalid/s2e3.mp4" },
    });
    fireEvent.submit(urlInput.closest("form")!);

    const playerDialog = await screen.findByRole("dialog", { name: /Playing Multi-Season Saga/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;

    // Finishing S2 E3 shows a cancellable Up Next card for S2 E4 (NOT S1 E4).
    fireEvent.ended(videoEl);

    const upNext = await screen.findByRole("region", { name: "Up next" });
    expect(within(upNext).getByText(/S2 Episode 4/i)).toBeInTheDocument();
    expect(within(upNext).queryByText(/S1 E4/i)).not.toBeInTheDocument();

    fireEvent.click(within(upNext).getByRole("button", { name: "Play Now" }));

    const nextSourceDialog = await screen.findByRole("dialog");
    expect(within(nextSourceDialog).getByText(/S2 E4 — S2 Episode 4/i)).toBeInTheDocument();
    expect(within(nextSourceDialog).queryByText(/S1 E4/i)).not.toBeInTheDocument();
  });

  it("reloads Stremio addons and triggers onBackupRestored immediately after backup restore (#49)", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };

    const listAddonsSpy = vi
      .spyOn(api, "listStremioAddons")
      .mockResolvedValueOnce([])
      .mockResolvedValue([
        {
          id: "org.restored.addon",
          name: "Restored Addon",
          version: "1.0.0",
          description: "Restored from backup",
          logo: null,
          manifest_url: "https://addon.example.invalid/manifest.json",
          base_url: "https://addon.example.invalid",
          types: ["movie"],
          enabled: true,
        },
      ]);
    const onBackupRestored = vi.fn();

    const exported = await api.exportAppBackup();
    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
        onBackupRestored={onBackupRestored}
      />,
    );

    expect(await screen.findByText("No Stremio addons configured yet.")).toBeInTheDocument();

    const fileInput = screen.getByLabelText(/Choose backup JSON file/i);
    const backupFile = new File([exported.backup_json], exported.file_name, {
      type: "application/json",
    });
    if (typeof backupFile.text !== "function") {
      Object.defineProperty(backupFile, "text", {
        value: async () => exported.backup_json,
      });
    }
    fireEvent.change(fileInput, { target: { files: [backupFile] } });
    expect(await screen.findByText("Checksum verified")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Restore Backup" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Restore \(Merge\)/i }));

    expect(await screen.findByText("Restored Addon")).toBeInTheDocument();
    expect(listAddonsSpy).toHaveBeenCalledTimes(2);
    expect(onBackupRestored).toHaveBeenCalledTimes(1);
  });

  it("checks, downloads, and installs GitHub updates from SettingsPage Software Updates card", async () => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };

    const fakeHandle = {
      version: "0.7.0",
      currentVersion: "0.6.6",
      close: vi.fn().mockResolvedValue(undefined),
    };

    vi.spyOn(updaterModule, "checkForAppUpdate").mockResolvedValueOnce({
      supported: true,
      update: fakeHandle as never,
      info: {
        version: "0.7.0",
        currentVersion: "0.6.6",
        date: "2026-12-08",
        body: "- In-app GitHub Releases updater\n- Faster playback startup",
      },
    });
    const downloadSpy = vi
      .spyOn(updaterModule, "downloadAndInstallUpdate")
      .mockImplementationOnce(async (_update, onProgress) => {
        onProgress?.({ downloadedBytes: 512, totalBytes: 1024, percent: 50 }, "downloading");
        onProgress?.({ downloadedBytes: 1024, totalBytes: 1024, percent: 100 }, "installing");
      });
    const relaunchSpy = vi
      .spyOn(updaterModule, "relaunchApplication")
      .mockResolvedValueOnce(undefined);

    render(
      <SettingsPage
        bootstrap={bootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(screen.getByText(/Current version v0\.6\.6/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Check for Updates/i }));

    expect(await screen.findByText("Update available: v0.7.0")).toBeInTheDocument();
    expect(screen.getByText(/In-app GitHub Releases updater/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Download & Install/i }));

    await waitFor(() => {
      expect(downloadSpy).toHaveBeenCalledTimes(1);
      expect(relaunchSpy).toHaveBeenCalledTimes(1);
    });
    expect(
      await screen.findByText(/Update v0\.7\.0 installed\. Restart to apply\./i),
    ).toBeInTheDocument();
  });

  it("shows subtle startup update banner in App when an update is found and allows dismissing", async () => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    vi.spyOn(api, "bootstrap").mockResolvedValue({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    vi.spyOn(api, "fetchHomeTrending").mockResolvedValue({
      hero: null,
      trending_all: [],
      trending_movies: [],
      trending_tv: [],
    });
    vi.spyOn(api, "listWatchProgress").mockResolvedValue([]);
    vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue({
      jobs: [],
      settings: {
        download_dir: "/tmp",
        max_concurrent: 2,
        disk_quota_mb: 0,
        speed_limit_kbps: 0,
        auto_resume_on_startup: false,
      },
      disk_used_bytes: 0,
      disk_quota_bytes: null,
      tools: {
        ffmpeg_available: true,
        ffmpeg_path: "/usr/bin/ffmpeg",
        yt_dlp_available: true,
        yt_dlp_path: "/usr/bin/yt-dlp",
      },
    });
    vi.spyOn(api, "checkNewEpisodes").mockResolvedValue([]);

    const fakeHandle = {
      version: "0.7.0",
      currentVersion: "0.6.6",
      close: vi.fn().mockResolvedValue(undefined),
    };
    const checkSpy = vi.spyOn(updaterModule, "checkForAppUpdate").mockResolvedValue({
      supported: true,
      update: fakeHandle as never,
      info: {
        version: "0.7.0",
        currentVersion: "0.6.6",
        date: "2026-12-08",
        body: "Release notes",
      },
    });

    render(<App />);

    await waitFor(
      () => {
        expect(checkSpy).toHaveBeenCalledTimes(1);
        expect(screen.getByText(/Update available: Streambert-RS v0\.7\.0/i)).toBeInTheDocument();
      },
      { timeout: 3500 },
    );

    expect(screen.getByLabelText("App update available")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Dismiss update notification" }));
    expect(screen.queryByText(/Update available: Streambert-RS v0\.7\.0/i)).not.toBeInTheDocument();
  });

  it("exports redacted diagnostic logs from SettingsPage", async () => {
    const bootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };

    const exportLogsSpy = vi.spyOn(api, "exportDiagnosticLogs");
    const prevCreate = URL.createObjectURL;
    const prevRevoke = URL.revokeObjectURL;
    const revokeMock = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: vi.fn().mockReturnValue("blob:http://localhost/diag-logs"),
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      writable: true,
      value: revokeMock,
    });

    try {
      render(
        <SettingsPage
          bootstrap={bootstrap}
          onBootstrapUpdated={vi.fn()}
          onDohUpdated={vi.fn()}
          onOpenTokenModal={vi.fn()}
        />,
      );

      const exportBtn = screen.getByRole("button", { name: /Export Diagnostic Logs/i });
      fireEvent.click(exportBtn);

      await waitFor(() => {
        expect(exportLogsSpy).toHaveBeenCalledTimes(1);
      });

      expect(await screen.findByText(/Logs folder:/i)).toBeInTheDocument();
      expect(screen.getByText(/Streambert-RS Diagnostic Logs/i)).toBeInTheDocument();
      expect(revokeMock).not.toHaveBeenCalled();
      await waitFor(
        () => {
          expect(revokeMock).toHaveBeenCalledWith("blob:http://localhost/diag-logs");
        },
        { timeout: 1500 },
      );
    } finally {
      if (prevCreate) {
        Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: prevCreate });
      } else {
        delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
      }
      if (prevRevoke) {
        Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: prevRevoke });
      } else {
        delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
      }
    }
  });

  it("shows fallback storage warning only when encrypted_file_fallback is active", async () => {
    const fallbackBootstrap: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
      secret_storage_backend: "encrypted_file_fallback",
    };

    const { rerender } = render(
      <SettingsPage
        bootstrap={fallbackBootstrap}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(
      await screen.findByText(/OS keychain is unavailable\. Saved credentials are stored/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/Stored in local encrypted fallback file \(OS keychain unavailable\)/i),
    ).toBeInTheDocument();

    rerender(
      <SettingsPage
        bootstrap={{ ...fallbackBootstrap, secret_storage_backend: "os_keyring" }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(
      screen.queryByText(/OS keychain is unavailable\. Saved credentials are stored/i),
    ).not.toBeInTheDocument();
    expect(screen.getByText(/Stored securely in your OS keychain/i)).toBeInTheDocument();
  });

  it("updates Library auto-update toggle and completion threshold from Settings -> Player & Addons (#139)", async () => {
    const updateScrobbleSpy = vi.spyOn(api, "updateScrobbleSettings");

    render(
      <SettingsPage
        bootstrap={{
          has_tmdb_token: true,
          tmdb_language: "en-US",
          doh: { enabled: false, provider: "cloudflare", custom_url: "" },
          app_version: "0.6.6",
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const autoToggle = await screen.findByRole("switch", {
      name: /Auto-update Library 2\.0 when finishing titles/i,
    });
    await waitFor(() => expect(autoToggle).not.toBeDisabled());
    expect(autoToggle).toHaveAttribute("aria-checked", "true");
    fireEvent.click(autoToggle);

    await waitFor(() => {
      expect(updateScrobbleSpy).toHaveBeenCalledWith(
        expect.objectContaining({ auto_update_library: false }),
      );
    });

    const thresholdSlider = screen.getByLabelText("Completion threshold percentage");
    fireEvent.change(thresholdSlider, { target: { value: "92" } });
    await waitFor(() => {
      expect(updateScrobbleSpy).toHaveBeenCalledWith(
        expect.objectContaining({ completion_threshold_pct: 92 }),
      );
    });
  });

  it("keeps the completion threshold slider enabled during in-flight updates and persists the latest value", async () => {
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const originalUpdate = api.updateScrobbleSettings.bind(api);
    let gatedThreshold = false;
    const updateSpy = vi
      .spyOn(api, "updateScrobbleSettings")
      .mockImplementation(async (settings) => {
        if (!gatedThreshold && settings.completion_threshold_pct === 80) {
          gatedThreshold = true;
          await firstGate;
        }
        return originalUpdate(settings);
      });

    render(
      <SettingsPage
        bootstrap={{
          has_tmdb_token: true,
          tmdb_language: "en-US",
          doh: { enabled: false, provider: "cloudflare", custom_url: "" },
          app_version: "0.6.6",
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const autoToggle = await screen.findByRole("switch", {
      name: /Auto-update Library 2\.0 when finishing titles/i,
    });
    await waitFor(() => expect(autoToggle).not.toBeDisabled());
    expect(autoToggle).toHaveAttribute("aria-checked", "true");
    fireEvent.click(autoToggle);
    await waitFor(async () => {
      expect((await api.getScrobbleSettings()).auto_update_library).toBe(false);
    });

    const slider = screen.getByLabelText("Completion threshold percentage");
    await waitFor(() => expect(slider).not.toBeDisabled());
    await waitFor(() => expect(slider).toHaveValue("85"));

    fireEvent.change(slider, { target: { value: "80" } });
    expect(slider).not.toBeDisabled();
    expect(slider).toHaveValue("80");
    expect(screen.getByText("Completion threshold (80%)")).toBeInTheDocument();

    fireEvent.change(slider, { target: { value: "95" } });
    expect(slider).toHaveValue("95");
    expect(screen.getByText("Completion threshold (95%)")).toBeInTheDocument();
    expect(updateSpy).not.toHaveBeenCalledWith(
      expect.objectContaining({ completion_threshold_pct: 95 }),
    );

    releaseFirst();
    await waitFor(() => {
      expect(updateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ completion_threshold_pct: 95 }),
      );
    });
    await waitFor(() => expect(slider).not.toBeDisabled());
    expect(slider).toHaveValue("95");
    expect(screen.getByText("Completion threshold (95%)")).toBeInTheDocument();
    const persisted = await api.getScrobbleSettings();
    expect(persisted.completion_threshold_pct).toBe(95);
    expect(persisted.auto_update_library).toBe(false);
  });

  it("requeues a failed scrobble patch with a newer threshold update instead of dropping it", async () => {
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const originalUpdate = api.updateScrobbleSettings.bind(api);
    let calls = 0;
    const updateSpy = vi
      .spyOn(api, "updateScrobbleSettings")
      .mockImplementation(async (settings) => {
        calls += 1;
        if (calls === 1) {
          await firstGate;
          throw new Error("transient scrobble failure");
        }
        return originalUpdate(settings);
      });

    render(
      <SettingsPage
        bootstrap={{
          has_tmdb_token: true,
          tmdb_language: "en-US",
          doh: { enabled: false, provider: "cloudflare", custom_url: "" },
          app_version: "0.6.6",
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const autoToggle = await screen.findByRole("switch", {
      name: /Auto-update Library 2\.0 when finishing titles/i,
    });
    await waitFor(() => expect(autoToggle).not.toBeDisabled());
    fireEvent.click(autoToggle);
    await waitFor(() => expect(updateSpy).toHaveBeenCalledTimes(1));

    const slider = screen.getByLabelText("Completion threshold percentage");
    await waitFor(() => expect(slider).not.toBeDisabled());
    fireEvent.change(slider, { target: { value: "90" } });
    expect(slider).toHaveValue("90");

    releaseFirst();
    await waitFor(async () => {
      const persisted = await api.getScrobbleSettings();
      expect(persisted.auto_update_library).toBe(false);
      expect(persisted.completion_threshold_pct).toBe(90);
    });
    expect(updateSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        auto_update_library: false,
        completion_threshold_pct: 90,
      }),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("surfaces Rescan players failures and preserves the detected players list", async () => {
    const detectSpy = vi
      .spyOn(api, "detectExternalPlayers")
      .mockResolvedValueOnce([
        { kind: "mpv", name: "MPV", executable_path: "C:\\Players\\mpv.exe" },
      ])
      .mockRejectedValueOnce(new Error("player scan failed"));

    render(
      <SettingsPage
        bootstrap={{
          has_tmdb_token: true,
          tmdb_language: "en-US",
          doh: { enabled: false, provider: "cloudflare", custom_url: "" },
          app_version: "0.6.6",
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    expect(await screen.findByText("MPV")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Rescan players/i }));

    await waitFor(() => {
      expect(detectSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByRole("alert")).toHaveTextContent("player scan failed");
    });
    expect(screen.getByText("MPV")).toBeInTheDocument();
    expect(screen.queryByText(/No MPV or VLC binary detected/i)).not.toBeInTheDocument();
  });

  it("supports arrow-key navigation and roving tabIndex in the Restore mode radiogroup", async () => {
    render(
      <SettingsPage
        bootstrap={{
          has_tmdb_token: true,
          tmdb_language: "en-US",
          doh: { enabled: false, provider: "cloudflare", custom_url: "" },
          app_version: "0.6.6",
        }}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const merge = await screen.findByRole("radio", { name: "Merge (keep existing)" });
    const replace = screen.getByRole("radio", { name: "Full Replace" });
    expect(merge).toHaveAttribute("aria-checked", "true");
    expect(merge).toHaveAttribute("tabindex", "0");
    expect(replace).toHaveAttribute("tabindex", "-1");

    merge.focus();
    fireEvent.keyDown(merge, { key: "ArrowRight" });
    expect(replace).toHaveAttribute("aria-checked", "true");
    expect(replace).toHaveAttribute("tabindex", "0");
    expect(merge).toHaveAttribute("tabindex", "-1");
    expect(replace).toHaveFocus();

    fireEvent.keyDown(replace, { key: "ArrowLeft" });
    expect(merge).toHaveAttribute("aria-checked", "true");
    expect(merge).toHaveAttribute("tabindex", "0");
    expect(replace).toHaveAttribute("tabindex", "-1");
    expect(merge).toHaveFocus();
  });

  it("formats long single-block actor biographies into collapsible paragraphs inside the filmography modal", async () => {
    const longBio =
      "Robert John Downey Jr. (born April 4, 1965) is an American actor. " +
      "His films as a leading actor have grossed over $14.3 billion worldwide, making him one of the highest-grossing actors of all time. " +
      "Downey was the highest-paid actor in the world annually from 2013 to 2015. " +
      "Known for his versatility across roles, he is the recipient of various accolades, including an Academy Award and three Golden Globe Awards. " +
      "At the age of five, Downey made his acting debut in his father, Robert Downey Sr.'s, film Pound (1970). " +
      "He rose to prominence by working with the Brat Pack for Weird Science (1985) and Less than Zero (1987). " +
      "His portrayal of Charlie Chaplin in Chaplin (1992) earned him the BAFTA Award for Best Actor. " +
      "He gained global recognition for starring as Iron Man in ten Marvel Cinematic Universe films.";

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue({
      id: 872585,
      media_type: "movie",
      title: "Oppenheimer",
      overview: "Short summary.",
      credits: {
        cast: [{ id: 3223, name: "Robert Downey Jr.", character: "Lewis Strauss" }],
      },
    });
    vi.spyOn(api, "fetchPersonCredits").mockResolvedValue({
      id: 3223,
      name: "Robert Downey Jr.",
      known_for_department: "Acting",
      birthday: "1965-04-04",
      place_of_birth: "New York City, New York, USA",
      biography: longBio,
      combined_credits: {
        cast: [
          {
            id: 1726,
            media_type: "movie",
            title: "Iron Man",
            release_date: "2008-04-30",
            character: "Tony Stark / Iron Man",
            vote_average: 7.6,
            popularity: 120,
          },
        ],
        crew: [],
      },
    });

    const onSelectMedia = vi.fn();
    render(
      <DetailPage
        item={{ id: 872585, media_type: "movie", title: "Oppenheimer" }}
        onBack={vi.fn()}
        onSelectMedia={onSelectMedia}
      />,
    );

    const castBtn = await screen.findByRole("button", { name: /Robert Downey Jr\./i });
    fireEvent.click(castBtn);

    const dialog = await screen.findByRole("dialog", { name: "Robert Downey Jr." });
    expect(await within(dialog).findByText("Biography")).toBeInTheDocument();
    expect(within(dialog).getByText("Filmography")).toBeInTheDocument();
    expect(within(dialog).getByText("Born Apr 4, 1965")).toBeInTheDocument();

    const expandBtn = within(dialog).getByRole("button", { name: /Read full biography/i });
    expect(expandBtn).toHaveAttribute("aria-expanded", "false");

    const creditBtn = within(dialog).getByRole("button", { name: /Iron Man/i });
    expect(creditBtn).toBeInTheDocument();

    fireEvent.click(expandBtn);
    const collapseBtn = within(dialog).getByRole("button", { name: /Show less/i });
    expect(collapseBtn).toHaveAttribute("aria-expanded", "true");
    const bioSection = within(dialog).getByRole("region", { name: "Biography" });
    expect(bioSection.querySelectorAll("p").length).toBeGreaterThanOrEqual(2);
  });

  it("collapses long biographies on the full Person detail page and long hero overviews", async () => {
    const longText =
      "First sentence introduces the subject with rich detail and background context. " +
      "Second sentence expands on early acclaim and major artistic breakthroughs over two decades. " +
      "Third sentence highlights international recognition, festival honors, and industry influence. " +
      "Fourth sentence covers recent collaborations and landmark productions across global cinema. " +
      "Fifth sentence concludes with ongoing projects and legacy across contemporary filmmaking.";

    vi.spyOn(api, "fetchPersonCredits").mockResolvedValue({
      id: 9901,
      media_type: "person",
      name: "Person Long Bio",
      known_for_department: "Directing",
      birthday: "1967-10-03",
      biography: longText,
      combined_credits: { cast: [], crew: [] },
    });

    const { unmount } = render(
      <DetailPage
        item={{ id: 9901, media_type: "person", name: "Person Long Bio" }}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const bioToggle = await screen.findByRole("button", { name: /Read full biography/i });
    fireEvent.click(bioToggle);
    expect(screen.getByRole("button", { name: /Show less/i })).toBeInTheDocument();
    unmount();

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValueOnce({
      id: 9902,
      media_type: "movie",
      title: "Long Overview Film",
      overview: longText,
    });
    const { rerender } = render(
      <DetailPage
        item={{ id: 9902, media_type: "movie", title: "Long Overview Film" }}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );
    expect(await screen.findByRole("button", { name: /Read more/i })).toBeInTheDocument();

    vi.spyOn(api, "fetchMediaDetail").mockResolvedValueOnce({
      id: 9903,
      media_type: "movie",
      title: "Short Overview Film",
      overview: "Brief summary under threshold.",
    });
    rerender(
      <DetailPage
        item={{ id: 9903, media_type: "movie", title: "Short Overview Film" }}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );
    await screen.findByText("Brief summary under threshold.");
    expect(screen.queryByRole("button", { name: /Read more/i })).not.toBeInTheDocument();
  });
});

