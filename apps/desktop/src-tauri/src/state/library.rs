use streambert_library::{
    build_airing_calendar, compute_library_stats, import_into_store, AiringCalendarItem,
    CustomCollection, ImportFormat, ImportSummary, LibraryEntry, LibraryError, LibraryStats,
    LibraryStatus, ScrobbleSettings, UpsertLibraryEntryRequest,
};

use super::AppState;

impl AppState {
    /// Lists Library 2.0 entries optionally filtered by watch status.
    pub fn list_library_entries(
        &self,
        status: Option<LibraryStatus>,
    ) -> std::result::Result<Vec<LibraryEntry>, LibraryError> {
        self.library.list_entries(status)
    }

    /// Retrieves a single Library 2.0 entry by canonical ID.
    pub fn get_library_entry(
        &self,
        id: &str,
    ) -> std::result::Result<Option<LibraryEntry>, LibraryError> {
        self.library.get_entry(id)
    }

    /// Creates or updates a Library 2.0 entry and queues outbound scrobbles when enabled.
    pub fn upsert_library_entry(
        &self,
        req: UpsertLibraryEntryRequest,
    ) -> std::result::Result<LibraryEntry, LibraryError> {
        let canonical_id = req.canonical_id();
        let prev = self.library.get_entry(&canonical_id).ok().flatten();
        let entry = self.library.upsert_entry(req)?;
        self.invalidate_new_episodes_cache();
        match self
            .library
            .enqueue_library_entry_scrobbles(prev.as_ref(), &entry)
        {
            Ok(providers) if !providers.is_empty() => {
                self.flush_scrobble_queue_background(providers);
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(
                    entry_id = %entry.id,
                    error = %err,
                    "Failed queueing outbound scrobble after library entry update"
                );
            }
        }
        Ok(entry)
    }

    /// Reads persisted watch completion threshold and auto-scrobble settings.
    pub fn get_scrobble_settings(&self) -> std::result::Result<ScrobbleSettings, LibraryError> {
        self.library.get_scrobble_settings()
    }

    /// Persists updated watch completion threshold and auto-scrobble settings.
    pub fn update_scrobble_settings(
        &self,
        settings: ScrobbleSettings,
    ) -> std::result::Result<ScrobbleSettings, LibraryError> {
        self.library.set_scrobble_settings(settings)
    }

    /// Deletes a Library 2.0 entry and cascades out of custom collections.
    pub fn delete_library_entry(&self, id: &str) -> std::result::Result<(), LibraryError> {
        self.library.delete_entry(id)?;
        self.invalidate_new_episodes_cache();
        Ok(())
    }

    /// Lists all user-created custom collections.
    pub fn list_custom_collections(
        &self,
    ) -> std::result::Result<Vec<CustomCollection>, LibraryError> {
        self.library.list_collections()
    }

    /// Creates a new custom collection.
    pub fn create_custom_collection(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> std::result::Result<CustomCollection, LibraryError> {
        self.library.create_collection(name, description)
    }

    /// Deletes a custom collection without deleting library entries.
    pub fn delete_custom_collection(
        &self,
        collection_id: &str,
    ) -> std::result::Result<(), LibraryError> {
        self.library.delete_collection(collection_id)
    }

    /// Links a library entry into a custom collection.
    pub fn add_entry_to_collection(
        &self,
        collection_id: &str,
        entry_id: &str,
    ) -> std::result::Result<(), LibraryError> {
        self.library.add_to_collection(collection_id, entry_id)
    }

    /// Unlinks a library entry from a custom collection.
    pub fn remove_entry_from_collection(
        &self,
        collection_id: &str,
        entry_id: &str,
    ) -> std::result::Result<(), LibraryError> {
        self.library.remove_from_collection(collection_id, entry_id)
    }

    /// Computes watch time, status distribution, average rating, and top genres.
    pub fn get_library_stats(&self) -> std::result::Result<LibraryStats, LibraryError> {
        let entries = self.library.list_entries(None)?;
        Ok(compute_library_stats(&entries))
    }

    /// Builds an ordered airing calendar across library entries.
    pub fn get_airing_calendar(
        &self,
        from_ymd: Option<&str>,
        to_ymd: Option<&str>,
    ) -> std::result::Result<Vec<AiringCalendarItem>, LibraryError> {
        let entries = self.library.list_entries(None)?;
        Ok(build_airing_calendar(&entries, from_ymd, to_ymd))
    }

    /// Imports IMDb CSV, Letterboxd CSV, or MyAnimeList XML content into Library 2.0.
    pub fn import_library_file(
        &self,
        format: ImportFormat,
        content: &str,
    ) -> std::result::Result<ImportSummary, LibraryError> {
        let summary = import_into_store(&self.library, format, content)?;
        self.invalidate_new_episodes_cache();
        Ok(summary)
    }
}
