use chrono::Utc;
use serde_json::Value;
use streambert_core::discover::{ExploreFilters, MediaKind, SearchTab};
use streambert_core::doh::DohSettings;
use tauri::State;

use crate::state::{
    AppState, BootstrapStatus, DiscoverResponse, DohApplyResult, DohProbeDto, HomeTrendingResponse,
    SmartSearchResponse,
};

/// Returns bootstrap status without exposing stored secrets.
#[tauri::command]
pub fn bootstrap(state: State<'_, AppState>) -> Result<BootstrapStatus, String> {
    state.bootstrap().map_err(|e| e.to_string())
}

/// Validates and saves the TMDB read access token in the OS secret store.
#[tauri::command]
pub fn set_tmdb_token(
    state: State<'_, AppState>,
    token: String,
) -> Result<BootstrapStatus, String> {
    state.set_tmdb_token(&token).map_err(|e| e.to_string())
}

/// Clears the stored TMDB token and resets the cached TMDB client.
#[tauri::command]
pub fn clear_tmdb_token(state: State<'_, AppState>) -> Result<BootstrapStatus, String> {
    state.clear_tmdb_token().map_err(|e| e.to_string())
}

/// Persists and applies the preferred TMDB response language.
#[tauri::command]
pub fn set_tmdb_language(state: State<'_, AppState>, language: String) -> Result<String, String> {
    state
        .set_tmdb_language(&language)
        .map_err(|e| e.to_string())
}

/// Loads persisted DNS-over-HTTPS settings.
#[tauri::command]
pub fn get_doh_settings(state: State<'_, AppState>) -> Result<DohSettings, String> {
    state.get_doh_settings().map_err(|e| e.to_string())
}

/// Validates, persists, and immediately applies DNS-over-HTTPS settings.
#[tauri::command]
pub fn set_doh_settings(
    state: State<'_, AppState>,
    settings: DohSettings,
) -> Result<DohApplyResult, String> {
    state.set_doh_settings(settings).map_err(|e| e.to_string())
}

/// Runs a live connectivity probe using the active HTTP client and DoH settings.
#[tauri::command]
pub async fn test_doh_connection(state: State<'_, AppState>) -> Result<DohProbeDto, String> {
    Ok(state.test_doh_connection().await)
}

/// Fetches daily trending feeds and hero selection for the Home view.
#[tauri::command]
pub async fn fetch_home_trending(
    state: State<'_, AppState>,
) -> Result<HomeTrendingResponse, String> {
    state.fetch_home_trending().await.map_err(|e| e.to_string())
}

/// Executes a filtered TMDB Discover query.
#[tauri::command]
pub async fn discover_catalog(
    state: State<'_, AppState>,
    filters: ExploreFilters,
    page: u32,
    watch_region: String,
    today_ymd: Option<String>,
) -> Result<DiscoverResponse, String> {
    let today = today_ymd.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    state
        .discover_catalog(&filters, page, &watch_region, &today)
        .await
        .map_err(|e| e.to_string())
}

/// Executes a tab-filtered TMDB multi-search query.
#[tauri::command]
pub async fn smart_search(
    state: State<'_, AppState>,
    query: String,
    page: u32,
    tab: SearchTab,
) -> Result<SmartSearchResponse, String> {
    state
        .smart_search(&query, page, tab)
        .await
        .map_err(|e| e.to_string())
}

/// Fetches media details and enriches Japanese animation entries with AniList seasons.
#[tauri::command]
pub async fn fetch_media_detail(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    id: u64,
) -> Result<Value, String> {
    state
        .fetch_media_detail(media_kind, id, Utc::now().timestamp())
        .await
        .map_err(|e| e.to_string())
}

/// Fetches TMDB episode metadata for a TV season.
#[tauri::command]
pub async fn fetch_tv_season(
    state: State<'_, AppState>,
    tv_id: u64,
    season_number: u32,
) -> Result<Value, String> {
    state
        .fetch_tv_season(tv_id, season_number)
        .await
        .map_err(|e| e.to_string())
}

/// Fetches a person's profile and combined filmography credits.
#[tauri::command]
pub async fn fetch_person_credits(
    state: State<'_, AppState>,
    person_id: u64,
) -> Result<Value, String> {
    state
        .fetch_person_credits(person_id)
        .await
        .map_err(|e| e.to_string())
}
