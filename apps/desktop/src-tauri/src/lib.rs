use tauri::Manager;

pub mod commands;
pub mod state;

/// Builds and runs the Streambert-RS Tauri v2 desktop application.
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let app_data_dir = app.path().app_data_dir()?;
            let state = state::AppState::for_app_data_dir(&app_data_dir)
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
