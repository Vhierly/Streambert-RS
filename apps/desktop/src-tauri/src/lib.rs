use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tauri::{Emitter, Manager};

pub mod commands;
pub mod logging;
pub mod state;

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
        .plugin(updater_builder.build())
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
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::set_tmdb_token,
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

    let shutdown_once = Arc::new(AtomicBool::new(false));
    app.run(move |app_handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) && !shutdown_once.swap(true, Ordering::SeqCst)
        {
            if let Some(state) = app_handle.try_state::<state::AppState>() {
                tauri::async_runtime::block_on(state.shutdown());
            }
        }
    });
}
