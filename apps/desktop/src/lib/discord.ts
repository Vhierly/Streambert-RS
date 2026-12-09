import { resolveMediaImageUrl, type MediaKind } from "@/types/catalog";
import type { DiscordActivity } from "@/types/privacy";

export const DISCORD_APP_ICON_URL =
  "https://raw.githubusercontent.com/Vhierly/Streambert-RS/main/apps/desktop/src-tauri/icons/icon.png";

export interface BuildPlaybackDiscordActivityParams {
  title: string;
  subtitleLabel?: string | null;
  mediaKind: MediaKind;
  season?: number | null;
  episode?: number | null;
  episodeName?: string | null;
  posterPath?: string | null;
  externalPlayerName?: string | null;
}

export function buildPlaybackDiscordActivity(
  params: BuildPlaybackDiscordActivityParams,
): DiscordActivity {
  const details = params.title.trim() || "Streambert-RS";
  const episodeName = params.episodeName?.trim();
  const subtitle = params.subtitleLabel?.trim();
  const hasEpisodeNumbers = params.season != null && params.episode != null;

  let baseState: string;
  if (hasEpisodeNumbers && episodeName) {
    baseState = `S${params.season} E${params.episode} - ${episodeName}`;
  } else if (subtitle) {
    baseState = subtitle;
  } else if (hasEpisodeNumbers) {
    baseState = `S${params.season} E${params.episode}`;
  } else {
    baseState = params.mediaKind === "Movie" ? "Watching Movie" : "Watching Series";
  }

  const externalPlayerName = params.externalPlayerName?.trim();
  const state = externalPlayerName ? `${baseState} • ${externalPlayerName}` : baseState;
  const posterUrl = params.posterPath ? resolveMediaImageUrl(params.posterPath, "w500") : null;
  const hasHttpsPoster = Boolean(posterUrl && posterUrl.startsWith("https://"));

  return {
    details,
    state,
    large_text: details,
    large_image: hasHttpsPoster ? posterUrl : DISCORD_APP_ICON_URL,
    small_image: hasHttpsPoster ? DISCORD_APP_ICON_URL : null,
    small_text: hasHttpsPoster ? "Streambert-RS" : null,
    start_timestamp: Math.floor(Date.now() / 1000),
    end_timestamp: null,
  };
}
