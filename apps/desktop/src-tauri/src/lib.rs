use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tauri::{Emitter, Manager};

pub mod commands;
pub mod logging;
pub mod state;

const AUTO_BACKUP_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Coordinates main-window close confirmation when downloads are active.
#[derive(Default)]
pub struct CloseGuardState {
    allow_immediate_close: AtomicBool,
}

impl CloseGuardState {
    /// Marks the next exit transition as explicitly confirmed by the user.
    pub fn allow_close(&self) {
        self.allow_immediate_close.store(true, Ordering::SeqCst);
    }

    /// Returns whether window close has already been approved.
    pub fn is_close_allowed(&self) -> bool {
        self.allow_immediate_close.load(Ordering::SeqCst)
    }
}

/// Returns `true` when closing the main window should prompt instead of exiting immediately.
pub fn should_intercept_window_close(
    allow_immediate_close: bool,
    active_download_count: usize,
) -> bool {
    !allow_immediate_close && active_download_count > 0
}

/// Builds and runs the Streambert-RS Tauri v2 desktop application.
pub fn run() {
    let mut updater_builder = tauri_plugin_updater::Builder::new();
    if let Some(pubkey) = option_env!("TAURI_UPDATER_PUBKEY") {
        let trimmed = pubkey.trim();
        if !trimmed.is_empty() {
            updater_builder = updater_builder.pubkey(trimmed);
        }
    }

    let app = match tauri::Builder::default()
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(updater_builder.build())
        .manage(CloseGuardState::default())
        .setup(|app| {
            let base_app_data_dir = app.path().app_data_dir()?;
            let app_data_dir = if cfg!(debug_assertions) {
                base_app_data_dir.join("dev")
            } else {
                base_app_data_dir
            };
            logging::init_logging(&app_data_dir.join("logs"));
            let state = state::AppState::for_app_data_dir(&app_data_dir)
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;
            let emit_handle = app.handle().clone();
            state.set_event_emitter(Arc::new(move |event, payload| {
                let _ = emit_handle.emit(event, payload);
            }));
            if state.has_pending_scrobbles() {
                let flush_state = state.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = flush_state.flush_scrobble_queue(None).await;
                });
            }
            state.spawn_auto_backup_ticker(AUTO_BACKUP_CHECK_INTERVAL);
            app.manage(state);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let allow_close = window
                    .try_state::<CloseGuardState>()
                    .map(|guard| guard.is_close_allowed())
                    .unwrap_or(false);
                let active_count = window
                    .try_state::<state::AppState>()
                    .and_then(|state| state.active_download_count().ok())
                    .unwrap_or(0);
                if should_intercept_window_close(allow_close, active_count) {
                    api.prevent_close();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                    let _ = window.emit(
                        "app://close-confirm-requested",
                        serde_json::json!({ "active_count": active_count }),
                    );
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::set_tmdb_token,
            commands::test_tmdb_token,
            commands::clear_tmdb_token,
            commands::set_tmdb_language,
            commands::get_doh_settings,
            commands::set_doh_settings,
            commands::test_doh_connection,
            commands::fetch_home_trending,
            commands::discover_catalog,
            commands::smart_search,
            commands::fetch_media_detail,
            commands::fetch_tv_season,
            commands::fetch_person_credits,
            commands::list_stremio_addons,
            commands::add_stremio_addon,
            commands::remove_stremio_addon,
            commands::toggle_stremio_addon,
            commands::ping_stremio_addon,
            commands::fetch_stremio_streams,
            commands::fetch_skip_segments,
            commands::register_local_media,
            commands::convert_subtitle_text,
            commands::detect_external_players,
            commands::launch_external_player,
            commands::get_watch_progress,
            commands::save_watch_progress,
            commands::list_watch_progress,
            commands::remove_watch_progress,
            commands::clear_watch_progress,
            commands::check_new_episodes,
            commands::get_ffmpeg_status,
            commands::ensure_ffmpeg,
            commands::search_online_subtitles,
            commands::fetch_subtitle_vtt,
            commands::extract_embedded_subtitle,
            commands::start_magnet_stream,
            commands::get_magnet_stream_status,
            commands::stop_magnet_stream,
            commands::get_downloads_snapshot,
            commands::enqueue_download,
            commands::enqueue_batch_downloads,
            commands::pause_download,
            commands::resume_download,
            commands::retry_download,
            commands::cancel_download,
            commands::remove_download,
            commands::clear_completed_downloads,
            commands::pause_all_downloads,
            commands::resume_all_downloads,
            commands::retry_all_failed_downloads,
            commands::move_download_to_top,
            commands::open_download_folder,
            commands::update_download_settings,
            commands::confirm_app_exit,
            commands::list_library_entries,
            commands::get_library_entry,
            commands::upsert_library_entry,
            commands::delete_library_entry,
            commands::list_custom_collections,
            commands::create_custom_collection,
            commands::delete_custom_collection,
            commands::add_entry_to_collection,
            commands::remove_entry_from_collection,
            commands::get_library_stats,
            commands::get_airing_calendar,
            commands::import_library_file,
            commands::get_sync_statuses,
            commands::start_oauth_pkce,
            commands::complete_oauth_code,
            commands::sync_cloud_provider,
            commands::disconnect_cloud_provider,
            commands::get_scrobble_settings,
            commands::update_scrobble_settings,
            commands::flush_scrobble_queue,
            commands::get_privacy_stats,
            commands::set_privacy_settings,
            commands::reset_privacy_stats,
            commands::check_privacy_url,
            commands::get_discord_rpc_status,
            commands::set_discord_rpc_settings,
            commands::update_discord_activity,
            commands::clear_discord_activity,
            commands::export_app_backup,
            commands::preview_app_backup,
            commands::restore_app_backup,
            commands::list_local_backups,
            commands::restore_local_backup,
            commands::preview_local_backup,
            commands::delete_local_backup,
            commands::get_auto_backup_settings,
            commands::set_auto_backup_settings,
            commands::export_diagnostic_logs,
        ])
        .build(tauri::generate_context!())
    {
        Ok(app) => app,
        Err(err) => {
            tracing::error!(error = %err, "error while building tauri application");
            return;
        }
    };

    let shutdown_started = Arc::new(AtomicBool::new(false));
    let shutdown_completed = Arc::new(AtomicBool::new(false));
    app.run(move |app_handle, event| match event {
        tauri::RunEvent::ExitRequested { api, .. } => {
            if shutdown_completed.load(Ordering::SeqCst) {
                return;
            }
            api.prevent_exit();
            if shutdown_started.swap(true, Ordering::SeqCst) {
                return;
            }
            let Some(state) = app_handle.try_state::<state::AppState>() else {
                shutdown_completed.store(true, Ordering::SeqCst);
                app_handle.exit(0);
                return;
            };
            let state = state.inner().clone();
            let app_handle = app_handle.clone();
            let completed = Arc::clone(&shutdown_completed);
            tauri::async_runtime::spawn(async move {
                state.shutdown().await;
                completed.store(true, Ordering::SeqCst);
                app_handle.exit(0);
            });
        }
        tauri::RunEvent::Exit if !shutdown_started.swap(true, Ordering::SeqCst) => {
            if let Some(state) = app_handle.try_state::<state::AppState>() {
                tauri::async_runtime::block_on(state.shutdown());
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::{should_intercept_window_close, CloseGuardState};

    #[test]
    fn close_guard_intercepts_only_when_active_and_unconfirmed() {
        assert!(!should_intercept_window_close(false, 0));
        assert!(should_intercept_window_close(false, 1));
        assert!(should_intercept_window_close(false, 3));
        assert!(!should_intercept_window_close(true, 1));
        assert!(!should_intercept_window_close(true, 0));

        let guard = CloseGuardState::default();
        assert!(!guard.is_close_allowed());
        guard.allow_close();
        assert!(guard.is_close_allowed());
    }
}
