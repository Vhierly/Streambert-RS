use streambert_core::discover::{
    build_discover_path, filter_search_results, has_custom_explore_filters, is_anime_content,
    pick_random_item, resolve_year_bounds, DiscoverMode, DiscoverSort, ExploreFilters, MediaKind,
    SearchResultItem, SearchTab, POPULAR_PROVIDERS,
};

#[test]
fn test_year_bounds_and_custom_filters_detection() {
    let default_f = ExploreFilters::default();
    assert_eq!(default_f.mode, DiscoverMode::Movie);
    assert!(default_f.genres.is_empty());
    assert!(default_f.year_preset.is_empty());
    assert_eq!(default_f.min_rating, 0.0);
    assert_eq!(default_f.provider_id, None);
    assert!(default_f.orig_lang.is_empty());
    assert_eq!(default_f.sort_by, DiscoverSort::PopularityDesc);

    assert!(!has_custom_explore_filters(&default_f));
    assert!(!has_custom_explore_filters(&ExploreFilters {
        mode: DiscoverMode::AnimeTv,
        genres: vec![0],
        year_preset: "   ".into(),
        orig_lang: "  ".into(),
        ..Default::default()
    }));
    assert!(has_custom_explore_filters(&ExploreFilters {
        min_rating: 7.5,
        ..Default::default()
    }));
    assert!(has_custom_explore_filters(&ExploreFilters {
        genres: vec![28],
        ..Default::default()
    }));
    assert!(has_custom_explore_filters(&ExploreFilters {
        year_preset: "2020s".into(),
        ..Default::default()
    }));
    assert!(has_custom_explore_filters(&ExploreFilters {
        provider_id: Some(8),
        ..Default::default()
    }));
    assert!(has_custom_explore_filters(&ExploreFilters {
        orig_lang: "ja".into(),
        ..Default::default()
    }));
    assert!(has_custom_explore_filters(&ExploreFilters {
        sort_by: DiscoverSort::VoteCountDesc,
        ..Default::default()
    }));

    assert_eq!(resolve_year_bounds("").gte, None);
    assert_eq!(resolve_year_bounds("").lte, None);
    assert_eq!(
        resolve_year_bounds("2025").gte.as_deref(),
        Some("2025-01-01")
    );
    assert_eq!(
        resolve_year_bounds("2025").lte.as_deref(),
        Some("2025-12-31")
    );
    assert_eq!(
        resolve_year_bounds("2010s").gte.as_deref(),
        Some("2010-01-01")
    );
    assert_eq!(
        resolve_year_bounds("2010s").lte.as_deref(),
        Some("2019-12-31")
    );
    assert_eq!(resolve_year_bounds("classic").gte, None);
    assert_eq!(
        resolve_year_bounds("classic").lte.as_deref(),
        Some("1989-12-31")
    );
    assert_eq!(resolve_year_bounds("invalid").gte, None);
    assert_eq!(resolve_year_bounds("invalid").lte, None);

    assert_eq!(POPULAR_PROVIDERS.len(), 8);
    assert_eq!(POPULAR_PROVIDERS[0].id, 8);
    assert_eq!(POPULAR_PROVIDERS[0].label, "Netflix");
    assert!(POPULAR_PROVIDERS
        .iter()
        .any(|p| p.id == 283 && p.label == "Crunchyroll"));
    assert!(POPULAR_PROVIDERS
        .iter()
        .any(|p| p.id == 531 && p.label == "Paramount+"));
}

#[test]
fn test_build_discover_path_movie_and_tv_release_sort() {
    let tv = ExploreFilters {
        mode: DiscoverMode::Tv,
        sort_by: DiscoverSort::ReleaseDateDesc,
        min_rating: 7.0,
        provider_id: Some(8),
        orig_lang: "ko".into(),
        ..Default::default()
    };
    let q = build_discover_path(&tv, 0, "ID", "2026-12-06");
    assert_eq!(q.media_kind, MediaKind::Tv);
    assert!(q.path.starts_with("/discover/tv?"));
    assert!(q.path.contains("include_adult=false"));
    assert!(q.path.contains("page=1"));
    assert!(q.path.contains("sort_by=first_air_date.desc"));
    assert!(q.path.contains("first_air_date.lte=2026-12-06"));
    assert!(q.path.contains("vote_average.gte=7"));
    assert!(q.path.contains("vote_count.gte=30"));
    assert!(q.path.contains("with_original_language=ko"));
    assert!(q.path.contains("with_watch_providers=8"));
    assert!(q.path.contains("watch_region=ID"));

    let movie = ExploreFilters {
        mode: DiscoverMode::Movie,
        genres: vec![0, 28, 12, 28],
        year_preset: "2020s".into(),
        sort_by: DiscoverSort::VoteAverageDesc,
        provider_id: Some(337),
        ..Default::default()
    };
    let mq = build_discover_path(&movie, 3, "  ", "2026-12-06");
    assert_eq!(mq.media_kind, MediaKind::Movie);
    assert!(mq.path.starts_with("/discover/movie?"));
    assert!(mq.path.contains("page=3"));
    assert!(mq.path.contains("sort_by=vote_average.desc"));
    assert!(mq.path.contains("vote_count.gte=150"));
    assert!(mq.path.contains("with_genres=28%2C12") || mq.path.contains("with_genres=28,12"));
    assert!(mq.path.contains("primary_release_date.gte=2020-01-01"));
    assert!(mq.path.contains("primary_release_date.lte=2029-12-31"));
    assert!(mq.path.contains("watch_region=US"));
    assert!(!mq.path.contains("with_original_language"));

    let movie_release = ExploreFilters {
        mode: DiscoverMode::Movie,
        sort_by: DiscoverSort::ReleaseDateDesc,
        ..Default::default()
    };
    let mrq = build_discover_path(&movie_release, 1, "US", "2026-12-06");
    assert!(mrq.path.contains("sort_by=primary_release_date.desc"));
    assert!(mrq.path.contains("primary_release_date.lte=2026-12-06"));
}

#[test]
fn test_anime_mode_and_random_pick_bounds() {
    let anime = ExploreFilters {
        mode: DiscoverMode::AnimeTv,
        genres: vec![28, 16],
        orig_lang: "en".into(),
        sort_by: DiscoverSort::VoteAverageDesc,
        ..Default::default()
    };
    let q = build_discover_path(&anime, 2, "US", "2026-12-06");
    assert_eq!(q.media_kind, MediaKind::Tv);
    assert!(q.path.starts_with("/discover/tv?"));
    assert!(q.path.contains("with_genres=28%2C16") || q.path.contains("with_genres=28,16"));
    assert!(q.path.contains("with_origin_country=JP"));
    assert!(!q.path.contains("with_original_language"));
    assert!(q.path.contains("vote_count.gte=80"));

    let anime_movie = ExploreFilters {
        mode: DiscoverMode::AnimeMovie,
        sort_by: DiscoverSort::VoteCountDesc,
        ..Default::default()
    };
    let amq = build_discover_path(&anime_movie, 1, "US", "2026-12-06");
    assert_eq!(amq.media_kind, MediaKind::Movie);
    assert!(amq.path.starts_with("/discover/movie?"));
    assert!(amq.path.contains("with_genres=16"));
    assert!(amq.path.contains("with_origin_country=JP"));
    assert!(amq.path.contains("sort_by=vote_count.desc"));

    assert_eq!(pick_random_item::<i32>(&[], 0.5), None);
    assert_eq!(pick_random_item(&[10, 20, 30], 0.0), Some(&10));
    assert_eq!(pick_random_item(&[10, 20, 30], 0.5), Some(&20));
    assert_eq!(pick_random_item(&[10, 20, 30], 1.0), Some(&30));
    assert_eq!(pick_random_item(&[10, 20, 30], -0.5), Some(&10));
    assert_eq!(pick_random_item(&[10, 20, 30], 2.0), Some(&30));
    assert_eq!(pick_random_item(&[10, 20, 30], f64::NAN), Some(&10));
}

#[test]
fn test_filter_search_results_tabs() {
    let items = vec![
        SearchResultItem {
            id: 1,
            media_type: "movie".into(),
            genre_ids: vec![28],
            original_language: Some("en".into()),
            origin_country: vec![],
        },
        SearchResultItem {
            id: 2,
            media_type: "tv".into(),
            genre_ids: vec![16, 10759],
            original_language: Some("ja".into()),
            origin_country: vec!["JP".into()],
        },
        SearchResultItem {
            id: 3,
            media_type: "person".into(),
            genre_ids: vec![],
            original_language: None,
            origin_country: vec![],
        },
        SearchResultItem {
            id: 4,
            media_type: "collection".into(),
            genre_ids: vec![],
            original_language: None,
            origin_country: vec![],
        },
        SearchResultItem {
            id: 5,
            media_type: "movie".into(),
            genre_ids: vec![16],
            original_language: Some("en".into()),
            origin_country: vec!["US".into()],
        },
    ];

    assert_eq!(filter_search_results(&items, SearchTab::All).len(), 4);
    assert_eq!(
        filter_search_results(&items, SearchTab::Movie)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![1, 5]
    );
    assert_eq!(
        filter_search_results(&items, SearchTab::Tv)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(
        filter_search_results(&items, SearchTab::Anime)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(
        filter_search_results(&items, SearchTab::Person)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![3]
    );

    assert!(is_anime_content(&[16], Some("ja"), &[]));
    assert!(is_anime_content(&[16], None, &["JP".to_string()]));
    assert!(!is_anime_content(&[16], Some("en"), &["US".to_string()]));
    assert!(!is_anime_content(&[28], Some("ja"), &["JP".to_string()]));
}

#[test]
fn test_release_date_desc_clamps_year_and_decade_presets_to_today() {
    // Current year preset + ReleaseDateDesc must cap at today instead of YYYY-12-31.
    let current_year = ExploreFilters {
        mode: DiscoverMode::Movie,
        year_preset: "2026".into(),
        sort_by: DiscoverSort::ReleaseDateDesc,
        ..Default::default()
    };
    let cy_q = build_discover_path(&current_year, 1, "US", "2026-06-15");
    assert!(cy_q.path.contains("primary_release_date.gte=2026-01-01"));
    assert!(cy_q.path.contains("primary_release_date.lte=2026-06-15"));
    assert!(!cy_q.path.contains("primary_release_date.lte=2026-12-31"));

    // Ongoing decade preset (2020s) + ReleaseDateDesc must cap at today instead of 2029-12-31.
    let decade_tv = ExploreFilters {
        mode: DiscoverMode::Tv,
        year_preset: "2020s".into(),
        sort_by: DiscoverSort::ReleaseDateDesc,
        ..Default::default()
    };
    let dt_q = build_discover_path(&decade_tv, 1, "US", "2026-12-06");
    assert!(dt_q.path.contains("first_air_date.gte=2020-01-01"));
    assert!(dt_q.path.contains("first_air_date.lte=2026-12-06"));
    assert!(!dt_q.path.contains("first_air_date.lte=2029-12-31"));

    // Past decade/classic presets remain clamped at their upper end when < today.
    let past_decade = ExploreFilters {
        mode: DiscoverMode::Movie,
        year_preset: "2010s".into(),
        sort_by: DiscoverSort::ReleaseDateDesc,
        ..Default::default()
    };
    let pd_q = build_discover_path(&past_decade, 1, "US", "2026-12-06");
    assert!(pd_q.path.contains("primary_release_date.lte=2019-12-31"));

    let classic = ExploreFilters {
        mode: DiscoverMode::Movie,
        year_preset: "classic".into(),
        sort_by: DiscoverSort::ReleaseDateDesc,
        ..Default::default()
    };
    let cl_q = build_discover_path(&classic, 1, "US", "2026-12-06");
    assert!(cl_q.path.contains("primary_release_date.lte=1989-12-31"));

    // Other sorts preserve the full preset upper bound.
    let popularity = ExploreFilters {
        mode: DiscoverMode::Movie,
        year_preset: "2020s".into(),
        sort_by: DiscoverSort::PopularityDesc,
        ..Default::default()
    };
    let pop_q = build_discover_path(&popularity, 1, "US", "2026-12-06");
    assert!(pop_q.path.contains("primary_release_date.lte=2029-12-31"));
}
