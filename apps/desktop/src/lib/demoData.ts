import type { AniListSeason, MediaItem, TvSeasonDetail } from "../types/catalog";

interface PosterSpec {
  title: string;
  subtitle: string;
  badge: string;
  accent: string;
  bgTop: string;
  bgBottom: string;
}

interface BackdropSpec {
  title: string;
  subtitle: string;
  badge: string;
  accent: string;
  bgLeft: string;
  bgRight: string;
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

function toSvgDataUri(svg: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

export function makeCinemaPosterSvg(spec: PosterSpec): string {
  const title = escapeXml(spec.title);
  const subtitle = escapeXml(spec.subtitle);
  const badge = escapeXml(spec.badge);
  const accent = escapeXml(spec.accent);
  const bgTop = escapeXml(spec.bgTop);
  const bgBottom = escapeXml(spec.bgBottom);

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 600" width="400" height="600">
  <defs>
    <linearGradient id="pg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${bgTop}"/>
      <stop offset="100%" stop-color="${bgBottom}"/>
    </linearGradient>
    <radialGradient id="glow" cx="72%" cy="24%" r="55%">
      <stop offset="0%" stop-color="${accent}" stop-opacity="0.45"/>
      <stop offset="100%" stop-color="${accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="400" height="600" fill="url(#pg)"/>
  <rect width="400" height="600" fill="url(#glow)"/>
  <circle cx="300" cy="140" r="110" fill="none" stroke="${accent}" stroke-opacity="0.28" stroke-width="2"/>
  <circle cx="300" cy="140" r="68" fill="${accent}" fill-opacity="0.14"/>
  <path d="M0 440 L400 380 L400 600 L0 600 Z" fill="#0a0c10" fill-opacity="0.78"/>
  <rect x="28" y="28" rx="14" ry="14" width="136" height="30" fill="#0a0c10" fill-opacity="0.72" stroke="${accent}" stroke-opacity="0.6"/>
  <text x="42" y="48" fill="#f4f6fb" font-family="Segoe UI, Arial, sans-serif" font-size="13" font-weight="700">${badge}</text>
  <rect x="28" y="458" width="52" height="4" rx="2" fill="${accent}"/>
  <text x="28" y="498" fill="#f4f6fb" font-family="Segoe UI, Arial, sans-serif" font-size="25" font-weight="800">${title}</text>
  <text x="28" y="532" fill="#98a2b3" font-family="Segoe UI, Arial, sans-serif" font-size="15" font-weight="500">${subtitle}</text>
</svg>`;
  return toSvgDataUri(svg);
}

export function makeCinemaBackdropSvg(spec: BackdropSpec): string {
  const title = escapeXml(spec.title);
  const subtitle = escapeXml(spec.subtitle);
  const badge = escapeXml(spec.badge);
  const accent = escapeXml(spec.accent);
  const bgLeft = escapeXml(spec.bgLeft);
  const bgRight = escapeXml(spec.bgRight);

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 720" width="1280" height="720">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${bgLeft}"/>
      <stop offset="100%" stop-color="${bgRight}"/>
    </linearGradient>
    <radialGradient id="spot" cx="76%" cy="32%" r="52%">
      <stop offset="0%" stop-color="${accent}" stop-opacity="0.48"/>
      <stop offset="100%" stop-color="${accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="1280" height="720" fill="url(#bg)"/>
  <rect width="1280" height="720" fill="url(#spot)"/>
  <polygon points="860,0 1280,0 1280,720 620,720" fill="${accent}" fill-opacity="0.08"/>
  <circle cx="960" cy="240" r="190" fill="none" stroke="${accent}" stroke-opacity="0.25" stroke-width="2"/>
  <circle cx="960" cy="240" r="120" fill="${accent}" fill-opacity="0.14"/>
  <rect x="64" y="64" rx="16" ry="16" width="210" height="34" fill="#0a0c10" fill-opacity="0.72" stroke="${accent}" stroke-opacity="0.6"/>
  <text x="82" y="86" fill="#f4f6fb" font-family="Segoe UI, Arial, sans-serif" font-size="14" font-weight="700">${badge}</text>
  <text x="64" y="540" fill="#f4f6fb" font-family="Segoe UI, Arial, sans-serif" font-size="52" font-weight="800">${title}</text>
  <text x="64" y="586" fill="#cbd5e1" font-family="Segoe UI, Arial, sans-serif" font-size="22" font-weight="500">${subtitle}</text>
</svg>`;
  return toSvgDataUri(svg);
}

export type DemoCatalogItem = MediaItem & {
  demo_provider_ids?: number[];
};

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

const AOT_ANILIST_SEASONS: AniListSeason[] = [
  {
    season_num: 1,
    id: 16498,
    title: "Attack on Titan",
    episodes: 25,
    year: 2013,
    month: 4,
  },
  {
    season_num: 2,
    id: 20958,
    title: "Attack on Titan Season 2",
    episodes: 12,
    year: 2017,
    month: 4,
  },
];

const SOLO_LEVELING_ANILIST_SEASONS: AniListSeason[] = [
  {
    season_num: 1,
    id: 151807,
    title: "Solo Leveling",
    episodes: 12,
    year: 2024,
    month: 1,
  },
  {
    season_num: 2,
    id: 176496,
    title: "Solo Leveling Season 2 -Arise from the Shadow-",
    episodes: 13,
    year: 2025,
    month: 1,
  },
];

export const DEMO_MOVIES: DemoCatalogItem[] = [
  {
    id: 693134,
    media_type: "movie",
    title: "Dune: Part Two",
    overview:
      "Follow the mythic journey of Paul Atreides as he unites with Chani and the Fremen while on a path of revenge against the conspirators who destroyed his family.",
    poster_path: makeCinemaPosterSvg({
      title: "Dune: Part Two",
      subtitle: "2024 · Sci-Fi · 8.3",
      badge: "MOVIE · IMAX",
      accent: "#f59e0b",
      bgTop: "#2c1b0e",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Dune: Part Two",
      subtitle: "Arrakis calls. Directed by Denis Villeneuve.",
      badge: "FEATURED PREMIERE",
      accent: "#f59e0b",
      bgLeft: "#1e130b",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.3,
    vote_count: 5420,
    popularity: 920.4,
    release_date: "2024-02-27",
    genre_ids: [878, 12],
    genres: [
      { id: 878, name: "Science Fiction" },
      { id: 12, name: "Adventure" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [1899, 9],
  },
  {
    id: 872585,
    media_type: "movie",
    title: "Oppenheimer",
    overview:
      "The story of J. Robert Oppenheimer's role in the development of the atomic bomb during World War II.",
    poster_path: makeCinemaPosterSvg({
      title: "Oppenheimer",
      subtitle: "2023 · Drama · 8.1",
      badge: "MOVIE · 70MM",
      accent: "#ef4444",
      bgTop: "#2b1010",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Oppenheimer",
      subtitle: "The world forever changes. Directed by Christopher Nolan.",
      badge: "ACADEMY WINNER",
      accent: "#ef4444",
      bgLeft: "#26110e",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.1,
    vote_count: 9120,
    popularity: 640.2,
    release_date: "2023-07-19",
    genre_ids: [18, 36],
    genres: [
      { id: 18, name: "Drama" },
      { id: 36, name: "History" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [8, 9],
  },
  {
    id: 335984,
    media_type: "movie",
    title: "Blade Runner 2049",
    overview:
      "Young Blade Runner K's discovery of a long-buried secret leads him to track down former Blade Runner Rick Deckard, who has been missing for thirty years.",
    poster_path: makeCinemaPosterSvg({
      title: "Blade Runner 2049",
      subtitle: "2017 · Sci-Fi · 7.6",
      badge: "MOVIE · NOIR",
      accent: "#06b6d4",
      bgTop: "#112531",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Blade Runner 2049",
      subtitle: "More human than human. Directed by Denis Villeneuve.",
      badge: "MODERN CLASSIC",
      accent: "#06b6d4",
      bgLeft: "#0e1d26",
      bgRight: "#1a120b",
    }),
    vote_average: 7.6,
    vote_count: 13540,
    popularity: 485.0,
    release_date: "2017-10-04",
    genre_ids: [878, 9648],
    genres: [
      { id: 878, name: "Science Fiction" },
      { id: 9648, name: "Mystery" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [8, 15],
  },
  {
    id: 414906,
    media_type: "movie",
    title: "The Batman",
    overview:
      "In his second year of fighting crime, Batman uncovers corruption in Gotham City that connects to his own family while facing the serial killer known as the Riddler.",
    poster_path: makeCinemaPosterSvg({
      title: "The Batman",
      subtitle: "2022 · Crime · 7.7",
      badge: "MOVIE · GOTHAM",
      accent: "#e50914",
      bgTop: "#240c11",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "The Batman",
      subtitle: "Vengeance in the rain-soaked streets of Gotham.",
      badge: "DETECTIVE NOIR",
      accent: "#e50914",
      bgLeft: "#200b0f",
      bgRight: "#0a0c10",
    }),
    vote_average: 7.7,
    vote_count: 10200,
    popularity: 512.8,
    release_date: "2022-03-01",
    genre_ids: [80, 9648, 28],
    genres: [
      { id: 80, name: "Crime" },
      { id: 9648, name: "Mystery" },
      { id: 28, name: "Action" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [1899],
  },
];

export const DEMO_TV_SERIES: DemoCatalogItem[] = [
  {
    id: 95396,
    media_type: "tv",
    name: "Severance",
    overview:
      "Mark leads a team of office workers whose memories have been surgically divided between their work and personal lives.",
    poster_path: makeCinemaPosterSvg({
      title: "Severance",
      subtitle: "2022 · Sci-Fi Mystery · 8.4",
      badge: "SERIES · LUMON",
      accent: "#38bdf8",
      bgTop: "#0e2230",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Severance",
      subtitle: "Your outie enjoys mysterious corridors and cold fluorescence.",
      badge: "TRENDING SERIES",
      accent: "#38bdf8",
      bgLeft: "#0c1d28",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.4,
    vote_count: 1850,
    popularity: 815.6,
    first_air_date: "2022-02-17",
    genre_ids: [18, 9648, 10765],
    genres: [
      { id: 18, name: "Drama" },
      { id: 9648, name: "Mystery" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [350],
    seasons: [
      {
        id: 140342,
        name: "Season 1",
        season_number: 1,
        episode_count: 9,
        air_date: "2022-02-17",
      },
      {
        id: 392811,
        name: "Season 2",
        season_number: 2,
        episode_count: 10,
        air_date: "2025-01-17",
      },
    ],
  },
  {
    id: 126308,
    media_type: "tv",
    name: "Shogun",
    overview:
      "In Japan in the year 1600, at the dawn of a century-defining civil war, Lord Yoshii Toranaga fights for his life as his enemies unite against him.",
    poster_path: makeCinemaPosterSvg({
      title: "Shogun",
      subtitle: "2024 · Historical Drama · 8.6",
      badge: "SERIES · EPIC",
      accent: "#eab308",
      bgTop: "#27200d",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Shogun",
      subtitle: "Feudal intrigue, honor, and shifting alliances in 1600 Japan.",
      badge: "EMMY WINNER",
      accent: "#eab308",
      bgLeft: "#211b0c",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.6,
    vote_count: 1420,
    popularity: 730.2,
    first_air_date: "2024-02-27",
    genre_ids: [18, 10768],
    genres: [
      { id: 18, name: "Drama" },
      { id: 10768, name: "War & Politics" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [15, 337],
    seasons: [
      {
        id: 196682,
        name: "Limited Series",
        season_number: 1,
        episode_count: 10,
        air_date: "2024-02-27",
      },
    ],
  },
  {
    id: 94605,
    media_type: "tv",
    name: "Arcane",
    overview:
      "Amid the stark discord of twin cities Piltover and Zaun, two sisters fight on rival sides of a war between magic technologies and clashing convictions.",
    poster_path: makeCinemaPosterSvg({
      title: "Arcane",
      subtitle: "2021 · Animation · 8.7",
      badge: "SERIES · PILTOVER",
      accent: "#ec4899",
      bgTop: "#281129",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Arcane",
      subtitle: "Every legend has a spark between Piltover and the Undercity.",
      badge: "CRITICS CHOICE",
      accent: "#ec4899",
      bgLeft: "#231026",
      bgRight: "#0d1b2a",
    }),
    vote_average: 8.7,
    vote_count: 4650,
    popularity: 690.5,
    first_air_date: "2021-11-06",
    genre_ids: [16, 10765, 10759],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
      { id: 10759, name: "Action & Adventure" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [8],
    seasons: [
      {
        id: 134187,
        name: "Season 1",
        season_number: 1,
        episode_count: 9,
        air_date: "2021-11-06",
      },
    ],
  },
  {
    id: 100088,
    media_type: "tv",
    name: "The Last of Us",
    overview:
      "Twenty years after modern civilization has been destroyed, Joel is hired to smuggle Ellie, a 14-year-old girl, out of an oppressive quarantine zone.",
    poster_path: makeCinemaPosterSvg({
      title: "The Last of Us",
      subtitle: "2023 · Drama · 8.6",
      badge: "SERIES · HBO",
      accent: "#22c55e",
      bgTop: "#112419",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "The Last of Us",
      subtitle: "When you are lost in the darkness, look for the light.",
      badge: "DRAMA SERIES",
      accent: "#22c55e",
      bgLeft: "#0e1f15",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.6,
    vote_count: 5210,
    popularity: 615.4,
    first_air_date: "2023-01-15",
    genre_ids: [18, 10765],
    genres: [
      { id: 18, name: "Drama" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
    ],
    original_language: "en",
    origin_country: ["US"],
    demo_provider_ids: [1899],
    seasons: [
      {
        id: 144593,
        name: "Season 1",
        season_number: 1,
        episode_count: 9,
        air_date: "2023-01-15",
      },
    ],
  },
];

export const DEMO_ANIME: DemoCatalogItem[] = [
  {
    id: 209867,
    media_type: "tv",
    name: "Frieren: Beyond Journey's End",
    overview:
      "After her party of heroes defeated the Demon King, the elven mage Frieren embarks on a new journey to understand humanity and the passage of time.",
    poster_path: makeCinemaPosterSvg({
      title: "Frieren",
      subtitle: "2023 · Anime · 8.9",
      badge: "ANIME · ANILIST",
      accent: "#34d399",
      bgTop: "#0e2923",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Frieren: Beyond Journey's End",
      subtitle: "An immortal mage retraces a ten-year adventure.",
      badge: "TOP RATED ANIME",
      accent: "#34d399",
      bgLeft: "#0d241f",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.9,
    vote_count: 980,
    popularity: 880.1,
    first_air_date: "2023-09-29",
    genre_ids: [16, 10759, 10765, 18],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10759, name: "Action & Adventure" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
      { id: 18, name: "Drama" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    anilist_seasons: FRIEREN_ANILIST_SEASONS,
    demo_provider_ids: [283, 8],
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
  },
  {
    id: 1429,
    media_type: "tv",
    name: "Attack on Titan",
    overview:
      "After his hometown is destroyed and his mother is killed, young Eren Jaeger vows to cleanse the earth of the giant humanoid Titans that have brought humanity to the brink of extinction.",
    poster_path: makeCinemaPosterSvg({
      title: "Attack on Titan",
      subtitle: "2013 · Anime · 8.7",
      badge: "ANIME · ACTION",
      accent: "#f97316",
      bgTop: "#2b160d",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Attack on Titan",
      subtitle: "Humanity fights back beyond the walls.",
      badge: "ANIME SERIES",
      accent: "#f97316",
      bgLeft: "#24130b",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.7,
    vote_count: 6400,
    popularity: 760.0,
    first_air_date: "2013-04-07",
    genre_ids: [16, 10765, 10759],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
      { id: 10759, name: "Action & Adventure" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    anilist_seasons: AOT_ANILIST_SEASONS,
    demo_provider_ids: [283, 15],
    seasons: [
      {
        id: 3788,
        name: "Season 1",
        season_number: 1,
        episode_count: 25,
        air_date: "2013-04-07",
      },
    ],
  },
  {
    id: 127532,
    media_type: "tv",
    name: "Solo Leveling",
    overview:
      "In a world where hunters must battle deadly monsters to protect humanity, notoriously weak hunter Sung Jinwoo finds himself in a seemingly endless struggle for survival.",
    poster_path: makeCinemaPosterSvg({
      title: "Solo Leveling",
      subtitle: "2024 · Anime · 8.5",
      badge: "ANIME · FANTASY",
      accent: "#8b5cf6",
      bgTop: "#1d1233",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Solo Leveling",
      subtitle: "Arise from the shadows and level up alone.",
      badge: "POPULAR ANIME",
      accent: "#8b5cf6",
      bgLeft: "#170e29",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.5,
    vote_count: 890,
    popularity: 845.3,
    first_air_date: "2024-01-07",
    genre_ids: [16, 10759, 10765],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10759, name: "Action & Adventure" },
      { id: 10765, name: "Sci-Fi & Fantasy" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    anilist_seasons: SOLO_LEVELING_ANILIST_SEASONS,
    demo_provider_ids: [283],
    seasons: [
      {
        id: 199180,
        name: "Season 1",
        season_number: 1,
        episode_count: 12,
        air_date: "2024-01-07",
      },
    ],
  },
  {
    id: 129,
    media_type: "movie",
    title: "Spirited Away",
    overview:
      "A young girl, Chihiro, becomes trapped in a strange new world of spirits. When her parents undergo a mysterious transformation, she must call upon her courage to free herself.",
    poster_path: makeCinemaPosterSvg({
      title: "Spirited Away",
      subtitle: "2001 · Anime Film · 8.5",
      badge: "ANIME FILM",
      accent: "#f43f5e",
      bgTop: "#2c111e",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Spirited Away",
      subtitle: "Studio Ghibli masterpiece by Hayao Miyazaki.",
      badge: "ANIME CLASSIC",
      accent: "#f43f5e",
      bgLeft: "#240f19",
      bgRight: "#0a0c10",
    }),
    vote_average: 8.5,
    vote_count: 16400,
    popularity: 540.7,
    release_date: "2001-07-20",
    genre_ids: [16, 10751, 14],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10751, name: "Family" },
      { id: 14, name: "Fantasy" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    anilist_seasons: [
      {
        season_num: 1,
        id: 199,
        title: "Spirited Away",
        episodes: 1,
        year: 2001,
        month: 7,
      },
    ],
    demo_provider_ids: [1899, 8],
  },
  {
    id: 372058,
    media_type: "movie",
    title: "Your Name.",
    overview:
      "High schoolers Mitsuha and Taki are complete strangers living separate lives until they suddenly switch places.",
    poster_path: makeCinemaPosterSvg({
      title: "Your Name.",
      subtitle: "2016 · Anime Film · 8.5",
      badge: "ANIME FILM",
      accent: "#60a5fa",
      bgTop: "#101e36",
      bgBottom: "#0a0c10",
    }),
    backdrop_path: makeCinemaBackdropSvg({
      title: "Your Name.",
      subtitle: "Directed by Makoto Shinkai.",
      badge: "ANIME FILM",
      accent: "#60a5fa",
      bgLeft: "#0d182b",
      bgRight: "#1b1024",
    }),
    vote_average: 8.5,
    vote_count: 11300,
    popularity: 495.2,
    release_date: "2016-08-26",
    genre_ids: [16, 10749, 18],
    genres: [
      { id: 16, name: "Animation" },
      { id: 10749, name: "Romance" },
      { id: 18, name: "Drama" },
    ],
    original_language: "ja",
    origin_country: ["JP"],
    is_anime: true,
    anilist_seasons: [
      {
        season_num: 1,
        id: 21519,
        title: "Your Name.",
        episodes: 1,
        year: 2016,
        month: 8,
      },
    ],
    demo_provider_ids: [283],
  },
];

export const DEMO_PEOPLE: DemoCatalogItem[] = [
  {
    id: 137427,
    media_type: "person",
    name: "Denis Villeneuve",
    known_for_department: "Directing",
    overview:
      "Canadian filmmaker renowned for Dune, Dune: Part Two, Blade Runner 2049, Arrival, and Sicario.",
    profile_path: makeCinemaPosterSvg({
      title: "Denis Villeneuve",
      subtitle: "Director · Sci-Fi Auteur",
      badge: "PERSON · DIRECTING",
      accent: "#f5c518",
      bgTop: "#1f1d12",
      bgBottom: "#0a0c10",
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
    profile_path: makeCinemaPosterSvg({
      title: "Atsumi Tanezaki",
      subtitle: "Voice Actor · Anime",
      badge: "PERSON · ACTING",
      accent: "#34d399",
      bgTop: "#11241d",
      bgBottom: "#0a0c10",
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

export const DEMO_TV_SEASONS: Record<string, TvSeasonDetail> = {
  "209867:1": {
    id: 308011,
    name: "Season 1",
    season_number: 1,
    overview:
      "Frieren sets out on a journey to Aureole, the resting place of souls, accompanied by Fern and Stark.",
    air_date: "2023-09-29",
    episodes: [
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
        still_path: makeCinemaBackdropSvg({
          title: "Ep 1 · The Journey's End",
          subtitle: "Frieren: Beyond Journey's End",
          badge: "SEASON 1 · EPISODE 1",
          accent: "#34d399",
          bgLeft: "#0e2923",
          bgRight: "#0a0c10",
        }),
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
        still_path: makeCinemaBackdropSvg({
          title: "Ep 2 · Not Magic",
          subtitle: "Frieren: Beyond Journey's End",
          badge: "SEASON 1 · EPISODE 2",
          accent: "#34d399",
          bgLeft: "#112e26",
          bgRight: "#0a0c10",
        }),
      },
    ],
  },
  "209867:2": {
    id: 398122,
    name: "Season 2",
    season_number: 2,
    overview: "Frieren's party continues northward into the perilous Northern Plateau.",
    air_date: "2026-01-16",
    episodes: [
      {
        id: 4101,
        name: "Northern Plateau",
        overview: "First-class mage Fern guides the party across the wintry pass.",
        episode_number: 1,
        season_number: 2,
        air_date: "2026-01-16",
        runtime: 24,
        vote_average: 9.1,
        still_path: makeCinemaBackdropSvg({
          title: "Ep 1 · Northern Plateau",
          subtitle: "Frieren Season 2",
          badge: "SEASON 2 · EPISODE 1",
          accent: "#34d399",
          bgLeft: "#102432",
          bgRight: "#0a0c10",
        }),
      },
    ],
  },
  "95396:1": {
    id: 140342,
    name: "Season 1",
    season_number: 1,
    overview: "Macrodata Refinement welcomes a new employee, Helly R.",
    air_date: "2022-02-17",
    episodes: [
      {
        id: 5001,
        name: "Good News About Hell",
        overview: "Mark is promoted to head of Macrodata Refinement while Helly wakes up on a conference table.",
        episode_number: 1,
        season_number: 1,
        air_date: "2022-02-17",
        runtime: 57,
        vote_average: 8.5,
        still_path: makeCinemaBackdropSvg({
          title: "Ep 1 · Good News About Hell",
          subtitle: "Severance",
          badge: "SEASON 1 · EPISODE 1",
          accent: "#38bdf8",
          bgLeft: "#0e2230",
          bgRight: "#0a0c10",
        }),
      },
    ],
  },
};
