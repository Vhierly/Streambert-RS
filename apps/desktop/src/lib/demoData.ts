import type { AniListSeason, MediaItem, TvEpisode, TvSeasonDetail } from "../types/catalog";

interface ArtSpec {
  accent: string;
  bgTop: string;
  bgBottom: string;
  kind?: "poster" | "backdrop" | "portrait" | "fortress" | "cathedral" | "comet" | "overgrowth";
}

function toSvgDataUri(svg: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

/** Pure geometric editorial art with zero embedded text or badges. */
export function makeAbstractArtSvg(spec: ArtSpec): string {
  const { accent, bgTop, bgBottom, kind = "poster" } = spec;
  if (kind === "backdrop") {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 720" width="1280" height="720">
  <defs>
    <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${bgTop}"/>
      <stop offset="100%" stop-color="${bgBottom}"/>
    </linearGradient>
    <radialGradient id="r" cx="74%" cy="34%" r="54%">
      <stop offset="0%" stop-color="${accent}" stop-opacity="0.34"/>
      <stop offset="100%" stop-color="${accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="1280" height="720" fill="url(#g)"/>
  <rect width="1280" height="720" fill="url(#r)"/>
  <circle cx="940" cy="250" r="190" fill="none" stroke="${accent}" stroke-opacity="0.22" stroke-width="1.5"/>
  <path d="M0 540 Q420 450 840 520 T1280 470 L1280 720 L0 720 Z" fill="#060709" fill-opacity="0.68"/>
</svg>`;
    return toSvgDataUri(svg);
  }

  if (kind === "portrait") {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="pg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="${bgTop}"/>
      <stop offset="100%" stop-color="${bgBottom}"/>
    </linearGradient>
    <radialGradient id="halo" cx="50%" cy="32%" r="48%">
      <stop offset="0%" stop-color="${accent}" stop-opacity="0.32"/>
      <stop offset="100%" stop-color="${accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="400" height="600" fill="url(#pg)"/>
  <rect width="400" height="600" fill="url(#halo)"/>
  <circle cx="200" cy="215" r="72" fill="#f5f5f2" fill-opacity="0.16"/>
  <path d="M72 560 C84 410 132 340 200 340 C268 340 316 410 328 560 Z" fill="#f5f5f2" fill-opacity="0.12"/>
</svg>`;
    return toSvgDataUri(svg);
  }

  if (kind === "fortress") {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="sky" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#19131a"/>
      <stop offset="55%" stop-color="#4e1e1c"/>
      <stop offset="100%" stop-color="#0b090d"/>
    </linearGradient>
    <radialGradient id="flare" cx="50%" cy="38%" r="48%">
      <stop offset="0%" stop-color="#f09a64" stop-opacity="0.65"/>
      <stop offset="100%" stop-color="#f09a64" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="400" height="600" fill="url(#sky)"/>
  <rect width="400" height="600" fill="url(#flare)"/>
  <path d="M0 240 L70 215 L140 248 L220 198 L310 232 L400 205 L400 600 L0 600 Z" fill="#1b1214" fill-opacity="0.55"/>
  <rect x="0" y="340" width="400" height="260" fill="#0d0b0e"/>
  <path d="M0 340 L48 340 L48 318 L92 318 L92 340 L144 340 L144 318 L188 318 L188 340 L240 340 L240 318 L284 318 L284 340 L336 340 L336 318 L380 318 L380 340 L400 340 L400 600 L0 600 Z" fill="#131015"/>
  <path d="M188 318 C176 286 196 266 206 254 C216 270 214 294 205 318 Z" fill="#090709"/>
  <path d="M196 286 C168 272 150 282 142 308 C164 304 182 302 198 308 Z" fill="#a8322d" fill-opacity="0.88"/>
  <path d="M0 440 L400 410 L400 600 L0 600 Z" fill="#060709" fill-opacity="0.85"/>
</svg>`;
    return toSvgDataUri(svg);
  }

  if (kind === "cathedral") {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="hall" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#080c16"/>
      <stop offset="60%" stop-color="#0d172b"/>
      <stop offset="100%" stop-color="#05070b"/>
    </linearGradient>
    <radialGradient id="aura" cx="50%" cy="46%" r="50%">
      <stop offset="0%" stop-color="#60a5fa" stop-opacity="0.65"/>
      <stop offset="45%" stop-color="#2563eb" stop-opacity="0.22"/>
      <stop offset="100%" stop-color="#080c16" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="400" height="600" fill="url(#hall)"/>
  <rect width="400" height="600" fill="url(#aura)"/>
  <path d="M60 600 L60 190 Q200 70 340 190 L340 600 Z" fill="#090e1a" stroke="#60a5fa" stroke-opacity="0.25" stroke-width="2"/>
  <path d="M120 600 L120 240 Q200 155 280 240 L280 600 Z" fill="#060a12" stroke="#93c5fd" stroke-opacity="0.22" stroke-width="1.5"/>
  <ellipse cx="200" cy="485" rx="95" ry="22" fill="#3b82f6" fill-opacity="0.22"/>
  <path d="M186 485 L191 340 Q200 322 209 340 L214 485 Z" fill="#05070b"/>
  <circle cx="196" cy="316" r="2.6" fill="#93c5fd"/>
  <circle cx="204" cy="316" r="2.6" fill="#93c5fd"/>
  <circle cx="132" cy="276" r="3" fill="#93c5fd" fill-opacity="0.75"/>
  <circle cx="268" cy="245" r="2.5" fill="#60a5fa" fill-opacity="0.8"/>
  <circle cx="155" cy="390" r="2" fill="#bfdbfe" fill-opacity="0.7"/>
  <circle cx="250" cy="365" r="3.2" fill="#60a5fa" fill-opacity="0.65"/>
</svg>`;
    return toSvgDataUri(svg);
  }

  if (kind === "comet") {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="twilight" x1="0" y1="0" x2="0.4" y2="1">
      <stop offset="0%" stop-color="#0d1226"/>
      <stop offset="48%" stop-color="#312047"/>
      <stop offset="76%" stop-color="#b46968"/>
      <stop offset="100%" stop-color="#090c14"/>
    </linearGradient>
    <linearGradient id="tail" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#fef3c7" stop-opacity="0.95"/>
      <stop offset="50%" stop-color="#93c5fd" stop-opacity="0.55"/>
      <stop offset="100%" stop-color="#a855f7" stop-opacity="0"/>
    </linearGradient>
  </defs>
  <rect width="400" height="600" fill="url(#twilight)"/>
  <path d="M55 110 Q180 185 335 285 L312 302 Q165 202 55 110 Z" fill="url(#tail)"/>
  <circle cx="322" cy="294" r="6" fill="#fef3c7"/>
  <path d="M0 445 Q90 395 170 432 Q260 390 400 438 L400 600 L0 600 Z" fill="#0d101c"/>
  <ellipse cx="200" cy="525" rx="185" ry="44" fill="#1b2238" fill-opacity="0.75"/>
  <path d="M120 520 Q205 510 290 524" stroke="#f0b27a" stroke-opacity="0.45" stroke-width="2" fill="none"/>
</svg>`;
    return toSvgDataUri(svg);
  }

  if (kind === "overgrowth") {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="sun" x1="0.8" y1="0" x2="0.2" y2="1">
      <stop offset="0%" stop-color="#2c3a2b"/>
      <stop offset="55%" stop-color="#172219"/>
      <stop offset="100%" stop-color="#070a08"/>
    </linearGradient>
    <linearGradient id="beam" x1="0.8" y1="0" x2="0.2" y2="0.9">
      <stop offset="0%" stop-color="#e9d8a6" stop-opacity="0.34"/>
      <stop offset="100%" stop-color="#e9d8a6" stop-opacity="0"/>
    </linearGradient>
  </defs>
  <rect width="400" height="600" fill="url(#sun)"/>
  <polygon points="240,0 400,0 260,520 80,520" fill="url(#beam)"/>
  <rect x="35" y="180" width="90" height="420" fill="#0d130e"/>
  <rect x="275" y="210" width="95" height="390" fill="#0b110c"/>
  <path d="M0 450 Q120 420 220 458 T400 440 L400 600 L0 600 Z" fill="#060807"/>
</svg>`;
    return toSvgDataUri(svg);
  }

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="pg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${bgTop}"/>
      <stop offset="100%" stop-color="${bgBottom}"/>
    </linearGradient>
    <radialGradient id="glow" cx="68%" cy="28%" r="58%">
      <stop offset="0%" stop-color="${accent}" stop-opacity="0.42"/>
      <stop offset="100%" stop-color="${accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="400" height="600" fill="url(#pg)"/>
  <rect width="400" height="600" fill="url(#glow)"/>
  <circle cx="268" cy="180" r="108" fill="none" stroke="${accent}" stroke-opacity="0.3" stroke-width="1.5"/>
  <path d="M0 430 L400 350 L400 600 L0 600 Z" fill="#060709" fill-opacity="0.72"/>
</svg>`;
  return toSvgDataUri(svg);
}

export interface DemoCatalogItem extends MediaItem {
  popularity: number;
  demo_provider_ids?: number[];
  runtime?: number;
  number_of_seasons?: number;
  combined_credits?: {
    cast: MediaItem[];
    crew: MediaItem[];
  };
}

const FRIEREN_ANILIST_SEASONS: AniListSeason[] = [
  {
    season_num: 1,
    id: 154587,
    title: "Frieren: Beyond Journey's End",
    episodes: 28,
    year: 2023,
    month: 9,
  },
  {
    season_num: 2,
    id: 182255,
    title: "Frieren: Beyond Journey's End Season 2",
    episodes: 12,
    year: 2026,
    month: 1,
  },
];

export const DEMO_MOVIES: DemoCatalogItem[] = [
  {
    id: 693134,
    media_type: "movie",
    title: "Dune: Part Two",
    overview:
      "Paul Atreides unites with the Fremen on a warpath across Arrakis to avenge his family and alter the fate of the known universe.",
    poster_path: "/demo-art/poster-dune.jpg",
    backdrop_path: "/demo-art/backdrop-dune.jpg",
    vote_average: 8.3,
    vote_count: 5400,
    release_date: "2024-02-27",
    runtime: 166,
    genre_ids: [878, 12],
    genres: [
      { id: 878, name: "Science Fiction" },
      { id: 12, name: "Adventure" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 920.5,
    demo_provider_ids: [1899, 9],
    external_ids: { imdb_id: "tt15239678" },
    videos: {
      results: [{ key: "Way9Dexny3w", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 872585,
    media_type: "movie",
    title: "Oppenheimer",
    overview:
      "Theoretical physicist J. Robert Oppenheimer leads the Manhattan Project at Los Alamos as the world enters the atomic age.",
    poster_path: "/demo-art/poster-oppenheimer.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#e1b866",
      bgTop: "#24160e",
      bgBottom: "#060709",
    }),
    vote_average: 8.1,
    vote_count: 9100,
    release_date: "2023-07-19",
    runtime: 181,
    genre_ids: [18, 36],
    genres: [
      { id: 18, name: "Drama" },
      { id: 36, name: "History" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 640.2,
    demo_provider_ids: [9, 350],
    external_ids: { imdb_id: "tt15398776" },
    videos: {
      results: [{ key: "uYPbbksJxIg", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 335984,
    media_type: "movie",
    title: "Blade Runner 2049",
    overview:
      "Thirty years after the events of the first film, a new blade runner unearths a long-buried secret with the power to plunge society into chaos.",
    poster_path: "/demo-art/poster-bladerunner.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#e59858",
      bgTop: "#231a15",
      bgBottom: "#060709",
    }),
    vote_average: 7.6,
    vote_count: 13400,
    release_date: "2017-10-04",
    runtime: 164,
    genre_ids: [878, 18],
    genres: [
      { id: 878, name: "Science Fiction" },
      { id: 18, name: "Drama" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 410.4,
    demo_provider_ids: [8, 9],
    external_ids: { imdb_id: "tt1856101" },
    videos: {
      results: [{ key: "gCcx85zbxz4", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 414906,
    media_type: "movie",
    title: "The Batman",
    overview:
      "In his second year of fighting crime, Batman uncovers corruption in Gotham City that connects to his own family while pursuing the Riddler.",
    poster_path: "/demo-art/poster-batman.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#b55d4c",
      bgTop: "#1f1210",
      bgBottom: "#060709",
    }),
    vote_average: 7.7,
    vote_count: 10200,
    release_date: "2022-03-01",
    runtime: 176,
    genre_ids: [80, 9648, 53],
    genres: [
      { id: 80, name: "Crime" },
      { id: 9648, name: "Mystery" },
      { id: 53, name: "Thriller" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 505.0,
    demo_provider_ids: [1899, 8],
    external_ids: { imdb_id: "tt1877830" },
    videos: {
      results: [{ key: "mqqft2x_Aa4", site: "YouTube", type: "Trailer", official: true }],
    },
  },
];

export const DEMO_TV_SERIES: DemoCatalogItem[] = [
  {
    id: 95396,
    media_type: "tv",
    name: "Severance",
    overview:
      "Mark leads a team of office workers whose memories have been surgically divided between their work and personal lives.",
    poster_path: "/demo-art/poster-severance.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#60a5fa",
      bgTop: "#101a29",
      bgBottom: "#060709",
    }),
    vote_average: 8.4,
    vote_count: 2100,
    first_air_date: "2022-02-17",
    number_of_seasons: 2,
    seasons: [
      {
        id: 180901,
        name: "Season 1",
        season_number: 1,
        episode_count: 9,
        air_date: "2022-02-17",
      },
      {
        id: 180902,
        name: "Season 2",
        season_number: 2,
        episode_count: 10,
        air_date: "2025-01-17",
      },
    ],
    genre_ids: [18, 9648, 878],
    genres: [
      { id: 18, name: "Drama" },
      { id: 9648, name: "Mystery" },
      { id: 878, name: "Sci-Fi & Fantasy" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 790.0,
    demo_provider_ids: [350],
    external_ids: { imdb_id: "tt11280740" },
    videos: {
      results: [{ key: "xEQP4VVuyrY", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 126308,
    media_type: "tv",
    name: "Shogun",
    overview:
      "In Japan in the year 1600, Lord Yoshii Toranaga fights for his life as his enemies on the Council of Regents unite against him.",
    poster_path: "/demo-art/poster-shogun.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#d9a05b",
      bgTop: "#1d1610",
      bgBottom: "#060709",
    }),
    vote_average: 8.5,
    vote_count: 1850,
    first_air_date: "2024-02-27",
    number_of_seasons: 1,
    seasons: [
      {
        id: 290101,
        name: "Season 1",
        season_number: 1,
        episode_count: 10,
        air_date: "2024-02-27",
      },
    ],
    genre_ids: [18, 10768],
    genres: [
      { id: 18, name: "Drama" },
      { id: 10768, name: "War & Politics" },
    ],
    original_language: "ja",
    origin_country: ["US", "JP"],
    popularity: 680.1,
    demo_provider_ids: [337, 15],
    external_ids: { imdb_id: "tt2788316" },
    videos: {
      results: [{ key: "yAN5B_iQ7jI", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 94605,
    media_type: "tv",
    name: "Arcane",
    overview:
      "Amid the stark discord of twin cities Piltover and Zaun, two sisters fight on rival sides of a war between magic technologies and clashing convictions.",
    poster_path: "/demo-art/poster-arcane.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#e1b866",
      bgTop: "#122126",
      bgBottom: "#060709",
    }),
    vote_average: 8.7,
    vote_count: 4600,
    first_air_date: "2021-11-06",
    number_of_seasons: 2,
    seasons: [
      {
        id: 134187,
        name: "Season 1",
        season_number: 1,
        episode_count: 9,
        air_date: "2021-11-06",
      },
      {
        id: 390112,
        name: "Season 2",
        season_number: 2,
        episode_count: 9,
        air_date: "2024-11-09",
      },
    ],
    genre_ids: [16, 10765, 18],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
      { id: 18, name: "Drama" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 730.8,
    demo_provider_ids: [8],
    external_ids: { imdb_id: "tt11126994" },
    videos: {
      results: [{ key: "fXmAurh012s", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 100088,
    media_type: "tv",
    name: "The Last of Us",
    overview:
      "Twenty years after modern civilization has been destroyed, Joel is hired to smuggle fourteen-year-old Ellie out of an oppressive quarantine zone.",
    poster_path: makeAbstractArtSvg({
      kind: "overgrowth",
      accent: "#84a98c",
      bgTop: "#142018",
      bgBottom: "#060709",
    }),
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#84a98c",
      bgTop: "#142018",
      bgBottom: "#060709",
    }),
    vote_average: 8.6,
    vote_count: 5200,
    first_air_date: "2023-01-15",
    number_of_seasons: 2,
    seasons: [
      {
        id: 144593,
        name: "Season 1",
        season_number: 1,
        episode_count: 9,
        air_date: "2023-01-15",
      },
    ],
    genre_ids: [18, 10759],
    genres: [
      { id: 18, name: "Drama" },
      { id: 10759, name: "Action & Adventure" },
    ],
    original_language: "en",
    origin_country: ["US"],
    popularity: 615.3,
    demo_provider_ids: [1899],
    external_ids: { imdb_id: "tt3581920" },
    videos: {
      results: [{ key: "uLtkt8BonwM", site: "YouTube", type: "Trailer", official: true }],
    },
  },
];

export const DEMO_ANIME: DemoCatalogItem[] = [
  {
    id: 209867,
    media_type: "tv",
    name: "Frieren: Beyond Journey's End",
    overview:
      "After her party of heroes defeated the Demon King, the elven mage Frieren embarks on a quiet journey to understand humanity and time.",
    poster_path: "/demo-art/poster-frieren.jpg",
    backdrop_path: "/demo-art/backdrop-frieren.jpg",
    vote_average: 8.9,
    vote_count: 1420,
    first_air_date: "2023-09-29",
    number_of_seasons: 2,
    seasons: [
      {
        id: 308011,
        name: "Season 1",
        season_number: 1,
        episode_count: 28,
        air_date: "2023-09-29",
      },
      {
        id: 398122,
        name: "Season 2",
        season_number: 2,
        episode_count: 12,
        air_date: "2026-01-16",
      },
    ],
    genre_ids: [16, 10759, 10765, 18],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
      { id: 18, name: "Drama" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    anilist_seasons: FRIEREN_ANILIST_SEASONS,
    popularity: 880.4,
    demo_provider_ids: [283, 8],
    external_ids: { imdb_id: "tt22248376" },
    videos: {
      results: [{ key: "ZEkwCGJ3o7M", site: "YouTube", type: "Trailer", official: true }],
    },
    number_of_episodes: 40,
    next_episode_to_air: { air_date: "2026-12-10" },
  },
  {
    id: 1429,
    media_type: "tv",
    name: "Attack on Titan",
    overview:
      "After his hometown is destroyed, young Eren Jaeger vows to cleanse the earth of the giant humanoid Titans that brought humanity to the brink of extinction.",
    poster_path: makeAbstractArtSvg({
      kind: "fortress",
      accent: "#c97a63",
      bgTop: "#241311",
      bgBottom: "#060709",
    }),
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#c97a63",
      bgTop: "#241311",
      bgBottom: "#060709",
    }),
    vote_average: 8.7,
    vote_count: 6400,
    first_air_date: "2013-04-07",
    number_of_seasons: 4,
    seasons: [
      {
        id: 3788,
        name: "Season 1",
        season_number: 1,
        episode_count: 25,
        air_date: "2013-04-07",
      },
    ],
    genre_ids: [16, 10759, 10765],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10759, name: "Action & Adventure" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    popularity: 775.2,
    demo_provider_ids: [283, 15],
    external_ids: { imdb_id: "tt2560140" },
    videos: {
      results: [{ key: "MGRm4IzK1SQ", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 127532,
    media_type: "tv",
    name: "Solo Leveling",
    overview:
      "In a world where hunters battle deadly monsters from dimensional gates, weak hunter Sung Jinwoo gains a mysterious power to level up alone.",
    poster_path: makeAbstractArtSvg({
      kind: "cathedral",
      accent: "#60a5fa",
      bgTop: "#11192d",
      bgBottom: "#060709",
    }),
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#60a5fa",
      bgTop: "#11192d",
      bgBottom: "#060709",
    }),
    vote_average: 8.5,
    vote_count: 1120,
    first_air_date: "2024-01-07",
    number_of_seasons: 2,
    seasons: [
      {
        id: 205910,
        name: "Season 1",
        season_number: 1,
        episode_count: 12,
        air_date: "2024-01-07",
      },
    ],
    genre_ids: [16, 10759, 10765],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10759, name: "Action & Adventure" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    popularity: 740.9,
    demo_provider_ids: [283, 8],
    external_ids: { imdb_id: "tt21209876" },
    videos: {
      results: [{ key: "bssSj4cKsrI", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 129,
    media_type: "movie",
    title: "Spirited Away",
    overview:
      "A sullen young girl wanders into a world ruled by gods, witches, and spirits where humans are transformed into beasts.",
    poster_path: "/demo-art/poster-spirited.jpg",
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#e1b866",
      bgTop: "#241914",
      bgBottom: "#060709",
    }),
    vote_average: 8.5,
    vote_count: 16500,
    release_date: "2001-07-20",
    runtime: 125,
    genre_ids: [16, 14, 10751],
    genres: [
      { id: 16, name: "Animation" },
      { id: 14, name: "Fantasy" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    popularity: 590.0,
    demo_provider_ids: [8, 1899],
    external_ids: { imdb_id: "tt0245429" },
    videos: {
      results: [{ key: "ByXuk9QqQkk", site: "YouTube", type: "Trailer", official: true }],
    },
  },
  {
    id: 372058,
    media_type: "movie",
    title: "Your Name.",
    overview:
      "Two teenagers share a profound, magical connection upon discovering they are swapping bodies across distance and time.",
    poster_path: makeAbstractArtSvg({
      kind: "comet",
      accent: "#f0b27a",
      bgTop: "#221629",
      bgBottom: "#060709",
    }),
    backdrop_path: makeAbstractArtSvg({
      kind: "backdrop",
      accent: "#f0b27a",
      bgTop: "#221629",
      bgBottom: "#060709",
    }),
    vote_average: 8.5,
    vote_count: 11400,
    release_date: "2016-08-26",
    runtime: 106,
    genre_ids: [16, 10749, 18],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10749, name: "Romance" },
      { id: 18, name: "Drama" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    popularity: 470.5,
    demo_provider_ids: [283, 9],
    external_ids: { imdb_id: "tt5311514" },
    videos: {
      results: [{ key: "xU47nhruN-Q", site: "YouTube", type: "Trailer", official: true }],
    },
  },
];

export const DEMO_PEOPLE: DemoCatalogItem[] = [
  {
    id: 137427,
    media_type: "person",
    name: "Denis Villeneuve",
    known_for_department: "Directing",
    overview:
      "Canadian filmmaker acclaimed for Dune, Dune: Part Two, Blade Runner 2049, Arrival, and Sicario.",
    profile_path: makeAbstractArtSvg({
      kind: "portrait",
      accent: "#e1b866",
      bgTop: "#1f1b14",
      bgBottom: "#060709",
    }),
    popularity: 184.2,
    combined_credits: {
      cast: [],
      crew: [DEMO_MOVIES[0], DEMO_MOVIES[2]],
    },
  },
  {
    id: 1492578,
    media_type: "person",
    name: "Atsumi Tanezaki",
    known_for_department: "Acting",
    overview:
      "Japanese voice actress known for Frieren in Frieren: Beyond Journey's End and Anya Forger in Spy x Family.",
    profile_path: makeAbstractArtSvg({
      kind: "portrait",
      accent: "#34d399",
      bgTop: "#12211c",
      bgBottom: "#060709",
    }),
    popularity: 142.0,
    combined_credits: {
      cast: [DEMO_ANIME[0]],
      crew: [],
    },
  },
];

export const DEMO_ALL_MEDIA: DemoCatalogItem[] = [
  ...DEMO_MOVIES,
  ...DEMO_TV_SERIES,
  ...DEMO_ANIME,
];

function padDemoEpisodes(
  showTitle: string,
  seasonNumber: number,
  episodeCount: number,
  airDate: string,
  seeds: TvEpisode[],
): TvEpisode[] {
  const firstSeed = seeds[0];
  const idBase = firstSeed.id - firstSeed.episode_number;
  const episodes = [...seeds];
  for (let episodeNumber = episodes.length + 1; episodeNumber <= episodeCount; episodeNumber += 1) {
    episodes.push({
      id: idBase + episodeNumber,
      name: `Episode ${episodeNumber}`,
      overview: `Episode ${episodeNumber} of ${showTitle} Season ${seasonNumber}.`,
      episode_number: episodeNumber,
      season_number: seasonNumber,
      air_date: airDate,
      runtime: 24,
      vote_average: 8.5,
      still_path: `/demo-art/still-frieren-${((episodeNumber - 1) % 2) + 1}.jpg`,
    });
  }
  return episodes;
}

export const DEMO_TV_SEASONS: Record<string, TvSeasonDetail> = {
  "209867:1": {
    id: 308011,
    name: "Season 1",
    season_number: 1,
    overview:
      "Frieren sets out on a journey to Aureole, the resting place of souls, accompanied by Fern and Stark.",
    air_date: "2023-09-29",
    episodes: padDemoEpisodes("Frieren: Beyond Journey's End", 1, 28, "2023-09-29", [
      {
        id: 4001,
        name: "The Journey's End",
        overview:
          "After a ten-year quest to defeat the Demon King, Frieren watches her companions grow old and resolves to learn about humans.",
        episode_number: 1,
        season_number: 1,
        air_date: "2023-09-29",
        runtime: 24,
        vote_average: 9.0,
        still_path: "/demo-art/still-frieren-1.jpg",
      },
      {
        id: 4002,
        name: "It Didn't Have to Be Magic...",
        overview:
          "Frieren takes on Fern as an apprentice while deciphering Heiter's grimoire in the forest.",
        episode_number: 2,
        season_number: 1,
        air_date: "2023-09-29",
        runtime: 24,
        vote_average: 8.8,
        still_path: "/demo-art/still-frieren-2.jpg",
      },
    ]),
  },
  "209867:2": {
    id: 398122,
    name: "Season 2",
    season_number: 2,
    overview: "Frieren's party continues northward into the perilous Northern Plateau.",
    air_date: "2026-01-16",
    episodes: padDemoEpisodes("Frieren: Beyond Journey's End", 2, 12, "2026-01-16", [
      {
        id: 4101,
        name: "Northern Plateau",
        overview: "First-class mage Fern guides the party across the wintry pass.",
        episode_number: 1,
        season_number: 2,
        air_date: "2026-01-16",
        runtime: 24,
        vote_average: 9.1,
        still_path: "/demo-art/still-frieren-3.jpg",
      },
    ]),
  },
  "95396:1": {
    id: 180901,
    name: "Season 1",
    season_number: 1,
    overview: "Mark Scout leads Macrodata Refinement inside Lumon Industries.",
    air_date: "2022-02-17",
    episodes: [
      {
        id: 5001,
        name: "Good News About Hell",
        overview: "Mark receives a promotion after Petey leaves Lumon under mysterious circumstances.",
        episode_number: 1,
        season_number: 1,
        air_date: "2022-02-17",
        runtime: 57,
        vote_average: 8.7,
        still_path: makeAbstractArtSvg({
          kind: "backdrop",
          accent: "#60a5fa",
          bgTop: "#111b2a",
          bgBottom: "#060709",
        }),
      },
    ],
  },
};
