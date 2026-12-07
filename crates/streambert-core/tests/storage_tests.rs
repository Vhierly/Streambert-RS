use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use streambert_core::error::CoreError;
use streambert_core::storage::{
    perform_backup, restore_backup, sha256_hex, verify_sha256_hex, Storage,
};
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

    // Same-second collision creates distinct files and restore_backup validates payload.
    let same_ts = Utc.with_ymd_and_hms(2026, 12, 6, 8, 0, 40).unwrap();
    let second = perform_backup(&backup_dir, &json!({ "seq": 41 }), 2, same_ts).unwrap();
    assert_ne!(
        second.path,
        dir.path()
            .join("backups/streambert-backup-2026-12-06T08-00-40.json")
    );
    let restored = restore_backup(&second.path).unwrap();
    assert_eq!(restored["seq"], 41);

    // SQLite snapshot backup & settings export/restore roundtrip.
    let db_dir = tempdir().unwrap();
    let src_db = db_dir.path().join("src.db");
    let snap_db = db_dir.path().join("snap.db");
    let storage = Storage::open(&src_db).unwrap();
    storage
        .set_setting(
            "ui",
            &SampleSetting {
                lang: "ja-JP".into(),
                limit: 50,
            },
        )
        .unwrap();
    storage.backup_sqlite_to(&snap_db).unwrap();
    let reopened_snap = Storage::open(&snap_db).unwrap();
    assert_eq!(
        reopened_snap.get_setting::<SampleSetting>("ui").unwrap(),
        Some(SampleSetting {
            lang: "ja-JP".into(),
            limit: 50,
        })
    );

    let exported = storage.export_settings_snapshot().unwrap();
    let target = Storage::open_in_memory().unwrap();
    assert_eq!(target.restore_settings_snapshot(&exported).unwrap(), 1);
    assert_eq!(
        target.get_setting::<SampleSetting>("ui").unwrap(),
        Some(SampleSetting {
            lang: "ja-JP".into(),
            limit: 50,
        })
    );
}

#[tokio::test]
async fn test_storage_clone_spawn_blocking_stress_and_restore_modes() {
    use tokio::task::JoinSet;

    // 1. SHA-256 helpers and backup tamper detection
    let digest = sha256_hex(b"hello-streambert");
    assert_eq!(digest.len(), 64);
    assert!(verify_sha256_hex(b"hello-streambert", &digest));
    assert!(verify_sha256_hex(
        b"hello-streambert",
        &digest.to_ascii_uppercase()
    ));
    assert!(!verify_sha256_hex(b"tampered", &digest));
    assert!(!verify_sha256_hex(b"hello-streambert", "short"));

    let dir = tempdir().unwrap();
    let backup_dir = dir.path().join("backups");
    let ts = Utc.with_ymd_and_hms(2026, 12, 6, 9, 0, 0).unwrap();
    let res = perform_backup(&backup_dir, &json!({ "ok": true }), 2, ts).unwrap();
    assert_eq!(restore_backup(&res.path).unwrap()["ok"], true);
    let mut tampered: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&res.path).unwrap()).unwrap();
    tampered["data"] = json!({ "ok": false });
    std::fs::write(&res.path, serde_json::to_vec(&tampered).unwrap()).unwrap();
    assert!(matches!(
        restore_backup(&res.path),
        Err(CoreError::Parse(_))
    ));

    // 2. restore_settings_snapshot_with_mode: merge vs replace + atomic invalid-key rollback
    let storage = Storage::open(dir.path().join("stress.db")).unwrap();
    storage.set_setting("existing_keep", &"keep_me").unwrap();
    storage.set_setting("shared_key", &"old_val").unwrap();

    let merge_count = storage
        .restore_settings_snapshot_with_mode(
            &json!({ "shared_key": "merged_val", "new_key": 42 }),
            false,
        )
        .unwrap();
    assert_eq!(merge_count, 2);
    assert_eq!(
        storage.get_setting::<String>("existing_keep").unwrap(),
        Some("keep_me".to_owned())
    );
    assert_eq!(
        storage.get_setting::<String>("shared_key").unwrap(),
        Some("merged_val".to_owned())
    );
    assert_eq!(storage.get_setting::<u32>("new_key").unwrap(), Some(42));

    // Invalid empty key fails before clearing existing keys even with replace_existing = true
    assert!(matches!(
        storage.restore_settings_snapshot_with_mode(&json!({ "   ": 1 }), true),
        Err(CoreError::Parse(_))
    ));
    assert_eq!(
        storage.get_setting::<String>("existing_keep").unwrap(),
        Some("keep_me".to_owned())
    );

    // Replace clears old keys atomically
    let replace_count = storage
        .restore_settings_snapshot_with_mode(&json!({ "only_this": true }), true)
        .unwrap();
    assert_eq!(replace_count, 1);
    assert_eq!(
        storage.get_setting::<String>("existing_keep").unwrap(),
        None
    );
    assert_eq!(storage.get_setting::<String>("shared_key").unwrap(), None);
    assert_eq!(
        storage.get_setting::<bool>("only_this").unwrap(),
        Some(true)
    );

    // 3. Concurrent spawn_blocking stress test using Storage::clone()
    let mut set = JoinSet::new();
    for worker in 0..16_u32 {
        let s = storage.clone();
        set.spawn_blocking(move || {
            for iter in 0..15_u32 {
                let k = format!("k_{worker}_{iter}");
                s.set_setting(&k, &iter).unwrap();
                assert_eq!(s.get_setting::<u32>(&k).unwrap(), Some(iter));
                s.set_cache(&k, "cached", 2_000_000_000).unwrap();
                assert_eq!(
                    s.get_cache(&k, 1_700_000_000).unwrap().as_deref(),
                    Some("cached")
                );
                let total = s
                    .update_setting::<u64, _>("shared_counter", |v| *v += 1)
                    .unwrap();
                assert!(total >= 1);
            }
        });
    }
    while let Some(res) = set.join_next().await {
        res.unwrap();
    }
    assert_eq!(
        storage.get_setting::<u64>("shared_counter").unwrap(),
        Some(16 * 15)
    );
}
