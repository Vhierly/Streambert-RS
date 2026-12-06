use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use streambert_core::error::CoreError;
use streambert_core::storage::{perform_backup, Storage};
use tempfile::tempdir;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SampleSetting {
    lang: String,
    limit: u32,
}

#[test]
fn test_open_file_enables_wal_and_idempotent_migrations() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();
    assert_eq!(storage.schema_version().unwrap(), 1);
    assert_eq!(storage.journal_mode().unwrap().to_lowercase(), "wal");
    drop(storage);

    let reopened = Storage::open(&db_path).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), 1);
    assert_eq!(reopened.journal_mode().unwrap().to_lowercase(), "wal");
}

#[test]
fn test_settings_roundtrip_and_delete() {
    let storage = Storage::open_in_memory().unwrap();
    assert_eq!(storage.get_setting::<SampleSetting>("ui").unwrap(), None);

    let val = SampleSetting {
        lang: "en-US".into(),
        limit: 20,
    };
    storage.set_setting("ui", &val).unwrap();
    assert_eq!(
        storage.get_setting::<SampleSetting>("ui").unwrap(),
        Some(val)
    );

    storage.delete_setting("ui").unwrap();
    assert_eq!(storage.get_setting::<SampleSetting>("ui").unwrap(), None);
}

#[test]
fn test_cache_ttl_expiration_and_prune() {
    let storage = Storage::open_in_memory().unwrap();
    storage.set_cache("fresh", "{\"ok\":true}", 200).unwrap();
    storage.set_cache("expired", "{\"ok\":false}", 100).unwrap();

    assert_eq!(
        storage.get_cache("fresh", 150).unwrap(),
        Some("{\"ok\":true}".into())
    );
    assert_eq!(storage.get_cache("expired", 100).unwrap(), None);

    storage.set_cache("expired_2", "v", 120).unwrap();
    let pruned = storage.prune_expired_cache(150).unwrap();
    assert_eq!(pruned, 1);
    assert_eq!(
        storage.get_cache("fresh", 150).unwrap(),
        Some("{\"ok\":true}".into())
    );

    storage.delete_cache("fresh").unwrap();
    assert_eq!(storage.get_cache("fresh", 150).unwrap(), None);

    // Ensure malformed setting JSON returns CoreError::Parse cleanly without panicking.
    storage.set_setting("raw_str", &"not-a-struct").unwrap();
    let err = storage.get_setting::<SampleSetting>("raw_str").unwrap_err();
    assert!(matches!(err, CoreError::Parse(_)));
}

#[test]
fn test_perform_backup_writes_envelope_and_prunes_oldest() {
    let dir = tempdir().unwrap();
    let backup_dir = dir.path().join("backups");
    for sec in [10_u32, 20, 30, 40] {
        let ts = Utc.with_ymd_and_hms(2026, 12, 6, 8, 0, sec).unwrap();
        let res = perform_backup(&backup_dir, &json!({ "seq": sec }), 2, ts).unwrap();
        assert!(res.path.exists());
        if sec >= 30 {
            assert_eq!(res.pruned_count, 1);
        } else {
            assert_eq!(res.pruned_count, 0);
        }
    }

    let mut names: Vec<String> = std::fs::read_dir(&backup_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "streambert-backup-2026-12-06T08-00-30.json",
            "streambert-backup-2026-12-06T08-00-40.json",
        ]
    );

    let latest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(backup_dir.join(&names[1])).unwrap())
            .unwrap();
    assert_eq!(latest["version"], 1);
    assert_eq!(latest["scheduledBackup"], true);
    assert!(latest["exportedAt"].as_str().is_some());
    assert_eq!(latest["data"]["seq"], 40);
}
