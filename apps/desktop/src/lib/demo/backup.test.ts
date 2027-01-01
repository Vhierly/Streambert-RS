import { beforeEach, describe, expect, it } from "vitest";
import { demoApi, resetDemoRuntimeState } from "./runtime";

function canonicalize(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonicalize);
  }
  if (value && typeof value === "object") {
    const record = value as Record<string, unknown>;
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(record).sort()) {
      if (record[key] !== undefined) {
        out[key] = canonicalize(record[key]);
      }
    }
    return out;
  }
  return value;
}

async function sha256Canonical(value: unknown): Promise<string> {
  const text = JSON.stringify(canonicalize(value));
  const digest = await globalThis.crypto.subtle.digest(
    "SHA-256",
    new TextEncoder().encode(text),
  );
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

const NATIVE_DATA = {
  settings: {
    tmdb_language: "ja-JP",
    doh_settings: {
      enabled: true,
      provider: "custom",
      custom_url: "https://dns.example/dns-query",
    },
    privacy_filter_settings: {
      enabled: false,
      custom_blocked_domains: ["ads.example"],
    },
    privacy_block_stats: {
      blocked_total: 7,
      recent_blocked: [
        { domain: "ads.example", reason: "Custom blocklist", blocked_at: 1700000000 },
      ],
    },
    discord_rpc_settings: {
      enabled: true,
      client_id: "123456789",
      show_timestamps: false,
    },
    stremio_addons: [
      {
        id: "addon-1",
        name: "Test Addon",
        version: "1.0.0",
        description: "Native fixture addon",
        logo: null,
        manifest_url: "https://addon.example/manifest.json",
        base_url: "https://addon.example",
        types: ["movie", "series"],
        enabled: true,
      },
    ],
    watch_progress_v1: [
      {
        key: "movie:10",
        media_kind: "Movie",
        tmdb_id: 10,
        season: null,
        episode: null,
        position_secs: 120,
        duration_secs: 6000,
        updated_at: 1700000001,
        title: "Arrival",
        poster_path: null,
        backdrop_path: null,
        episode_name: null,
      },
    ],
  },
  library: {
    entries: [
      {
        id: "tmdb:movie:10",
        media_kind: "Movie",
        tmdb_id: 10,
        external_id: null,
        title: "Arrival",
        poster_path: null,
        backdrop_path: null,
        status: "completed",
        rating: 9,
        episodes_watched: 1,
        total_episodes: null,
        runtime_mins: 116,
        genres: ["Science Fiction"],
        next_air_date: null,
        notes: "Native fixture entry",
        source: "manual",
        created_at: 1700000000,
        updated_at: 1700000002,
      },
    ],
    collections: [
      {
        id: "col-1",
        name: "Sci-Fi",
        description: "Native fixture collection",
        entry_ids: ["tmdb:movie:10"],
        created_at: 1700000000,
        updated_at: 1700000002,
      },
    ],
    sync_states: [],
    scrobble_settings: {
      completion_threshold_pct: 90,
      auto_update_library: false,
      auto_scrobble_anilist: true,
      auto_scrobble_trakt: false,
    },
  },
  download_settings: {
    download_dir: "C:\\Users\\Demo\\Downloads\\Streambert",
    max_concurrent: 3,
    disk_quota_mb: 1024,
    speed_limit_kbps: 512,
    auto_resume_on_startup: true,
  },
};

async function nativeEnvelope(data: unknown): Promise<string> {
  return JSON.stringify(
    {
      version: 2,
      exportedAt: "2026-12-09T00:00:00Z",
      sha256: await sha256Canonical(data),
      data,
    },
    null,
    2,
  );
}

describe("demo backup v2 compatibility (#290)", () => {
  beforeEach(() => {
    resetDemoRuntimeState(1);
  });

  it("exports native v2 envelope with watch progress and canonical checksum, then restores it", async () => {
    await demoApi.setTmdbLanguage("fr-FR");
    await demoApi.addStremioAddon("https://addon.example/manifest.json");
    await demoApi.saveWatchProgress("Movie", 10, undefined, undefined, 120, 6000, {
      title: "Arrival",
    });

    const exported = await demoApi.exportAppBackup();
    const parsed = JSON.parse(exported.backup_json) as Record<string, unknown>;
    expect(parsed.version).toBe(2);
    expect(typeof parsed.exportedAt).toBe("string");
    expect(parsed.exported_at).toBeUndefined();
    expect(parsed.sha256).toBe(exported.sha256);
    const data = parsed.data as typeof NATIVE_DATA;
    expect(Object.keys(data).sort()).toEqual(["download_settings", "library", "settings"]);
    expect(data.settings.tmdb_language).toBe("fr-FR");
    expect(data.settings.watch_progress_v1).toHaveLength(1);
    expect(data.settings.watch_progress_v1[0].title).toBe("Arrival");
    expect(data.library.entries.length).toBeGreaterThanOrEqual(0);
    expect(await sha256Canonical(data)).toBe(exported.sha256);

    const preview = await demoApi.previewAppBackup(exported.backup_json);
    expect(preview.version).toBe(2);
    expect(preview.sha256_verified).toBe(true);
    expect(preview.watch_progress_count).toBe(1);
    expect(preview.settings_count).toBe(Object.keys(data.settings).length);
    expect(preview.has_download_settings).toBe(true);

    await demoApi.clearWatchProgress();
    expect(await demoApi.listWatchProgress()).toHaveLength(0);

    const restored = await demoApi.restoreAppBackup(exported.backup_json, true);
    expect(restored.settings_restored).toBeGreaterThan(0);
    const progress = await demoApi.listWatchProgress();
    expect(progress).toHaveLength(1);
    expect(progress[0].key).toBe("movie:10");
    expect(progress[0].position_secs).toBe(120);
    const addons = await demoApi.listStremioAddons();
    expect(addons).toHaveLength(1);
    expect(addons[0].manifest_url).toBe("https://addon.example/manifest.json");
  });

  it("previews and restores a native v2 backup including watch progress and addons", async () => {
    const fixture = await nativeEnvelope(NATIVE_DATA);

    const preview = await demoApi.previewAppBackup(fixture);
    expect(preview).toEqual(
      expect.objectContaining({
        version: 2,
        exported_at: "2026-12-09T00:00:00Z",
        sha256_verified: true,
        settings_count: Object.keys(NATIVE_DATA.settings).length,
        library_entries_count: 1,
        collections_count: 1,
        watch_progress_count: 1,
        has_download_settings: true,
        download_dir_available: true,
      }),
    );

    await demoApi.restoreAppBackup(fixture, true);

    const boot = await demoApi.bootstrap();
    expect(boot.tmdb_language).toBe("ja-JP");
    expect(boot.doh).toEqual(NATIVE_DATA.settings.doh_settings);
    const privacy = await demoApi.getPrivacyStats();
    expect(privacy.enabled).toBe(false);
    expect(privacy.custom_domains).toEqual(["ads.example"]);
    expect(privacy.blocked_total).toBe(7);
    expect(privacy.recent_blocked).toEqual(NATIVE_DATA.settings.privacy_block_stats.recent_blocked);
    const discord = await demoApi.getDiscordRpcStatus();
    expect(discord.enabled).toBe(true);
    expect(discord.client_id).toBe("123456789");
    expect(discord.show_timestamps).toBe(false);
    const addons = await demoApi.listStremioAddons();
    expect(addons).toHaveLength(1);
    expect(addons[0].id).toBe("addon-1");
    const progress = await demoApi.listWatchProgress();
    expect(progress).toHaveLength(1);
    expect(progress[0].key).toBe("movie:10");
    const entries = await demoApi.listLibraryEntries();
    expect(entries).toHaveLength(1);
    expect(entries[0].notes).toBe("Native fixture entry");
    const collections = await demoApi.listCustomCollections();
    expect(collections).toHaveLength(1);
    expect(collections[0].entry_ids).toEqual(["tmdb:movie:10"]);
    const scrobble = await demoApi.getScrobbleSettings();
    expect(scrobble.completion_threshold_pct).toBe(90);
    expect(scrobble.auto_scrobble_anilist).toBe(true);
    const snapshot = await demoApi.getDownloadsSnapshot();
    expect(snapshot.settings.max_concurrent).toBe(3);
    expect(snapshot.settings.speed_limit_kbps).toBe(512);
  });

  it("rejects a native v2 backup whose canonical checksum does not match", async () => {
    const tampered = JSON.parse(await nativeEnvelope(NATIVE_DATA)) as Record<string, unknown>;
    tampered.sha256 = "0".repeat(64);
    await expect(
      demoApi.restoreAppBackup(JSON.stringify(tampered), true),
    ).rejects.toThrow(/checksum/i);
  });

  it("rejects malformed nested backup data before previewing or mutating state", async () => {
    await demoApi.setTmdbLanguage("de-DE");
    const backupsBefore = await demoApi.listLocalBackups();
    const malformedEntries = {
      ...NATIVE_DATA,
      library: {
        ...NATIVE_DATA.library,
        entries: [null],
      },
    };
    const entriesFixture = await nativeEnvelope(malformedEntries);
    await expect(demoApi.previewAppBackup(entriesFixture)).rejects.toThrow(/entries/i);
    await expect(demoApi.restoreAppBackup(entriesFixture, true)).rejects.toThrow(/entries/i);
    expect((await demoApi.bootstrap()).tmdb_language).toBe("de-DE");
    expect(await demoApi.listLibraryEntries()).toHaveLength(0);
    expect(await demoApi.listLocalBackups()).toEqual(backupsBefore);

    const malformedCollections = {
      ...NATIVE_DATA,
      library: {
        ...NATIVE_DATA.library,
        collections: [
          {
            ...NATIVE_DATA.library.collections[0],
            entry_ids: "tmdb:movie:10",
          },
        ],
      },
    };
    const collectionsFixture = await nativeEnvelope(malformedCollections);
    await expect(demoApi.restoreAppBackup(collectionsFixture, true)).rejects.toThrow(
      /entry_ids/i,
    );
    expect(await demoApi.listCustomCollections()).toHaveLength(0);

    const malformedAddons = {
      ...NATIVE_DATA,
      settings: {
        ...NATIVE_DATA.settings,
        stremio_addons: [{ id: "broken" }],
      },
    };
    await expect(
      demoApi.restoreAppBackup(await nativeEnvelope(malformedAddons), true),
    ).rejects.toThrow(/stremio_addons/i);
    expect(await demoApi.listStremioAddons()).toHaveLength(0);

    const malformedProgress = {
      ...NATIVE_DATA,
      settings: {
        ...NATIVE_DATA.settings,
        watch_progress_v1: [{ key: "movie:10", position_secs: "bad" }],
      },
    };
    await expect(
      demoApi.restoreAppBackup(await nativeEnvelope(malformedProgress), true),
    ).rejects.toThrow(/watch_progress_v1/i);
    expect(await demoApi.listWatchProgress()).toHaveLength(0);
    expect((await demoApi.bootstrap()).tmdb_language).toBe("de-DE");
    expect(await demoApi.listLocalBackups()).toEqual(backupsBefore);
  });

  it("reports backup size_bytes as UTF-8 byte length for non-ASCII content", async () => {
    await demoApi.upsertLibraryEntry({
      id: "custom:movie:unicode-title",
      media_kind: "Movie",
      tmdb_id: null,
      external_id: null,
      title: "Amélie 🎬",
      status: "watching",
      episodes_watched: 1,
      total_episodes: 1,
      genres: [],
    });
    const exported = await demoApi.exportAppBackup();
    const backups = await demoApi.listLocalBackups();
    const expectedBytes = new TextEncoder().encode(exported.backup_json).length;
    expect(backups[0].size_bytes).toBe(expectedBytes);
    expect(backups[0].size_bytes).toBeGreaterThan(exported.backup_json.length);
  });
});
