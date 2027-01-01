use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use streambert_core::discord_rpc::{
    build_set_activity_payload, decode_ipc_frame, encode_ipc_frame, DiscordActivity,
    DiscordIpcTransport, DiscordRpcManager, DiscordRpcSettings, DEFAULT_DISCORD_APP_ICON_URL,
    OP_FRAME, OP_HANDSHAKE, OP_PING, OP_PONG,
};
use streambert_core::storage::Storage;

fn test_nonce() -> String {
    static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}-{:x}", NONCE_SEQ.fetch_add(1, Ordering::Relaxed))
}

#[derive(Default)]
struct MockState {
    sent_frames: Vec<(u32, serde_json::Value)>,
    responses: VecDeque<(u32, serde_json::Value)>,
}

struct MockTransport {
    state: Arc<Mutex<MockState>>,
}

impl DiscordIpcTransport for MockTransport {
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        let (op, payload) = decode_ipc_frame(buf)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()))?;
        self.state.lock().unwrap().sent_frames.push((op, payload));
        Ok(())
    }

    fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
        let mut guard = self.state.lock().unwrap();
        Ok(guard
            .responses
            .pop_front()
            .unwrap_or((1, json!({ "evt": "READY" }))))
    }
}

#[test]
fn test_ipc_frame_roundtrip_and_truncation_rejection() {
    let payload = json!({ "v": 1, "client_id": "12345" });
    let encoded = encode_ipc_frame(OP_HANDSHAKE, &payload).expect("encode");
    let (op, decoded) = decode_ipc_frame(&encoded).expect("decode");
    assert_eq!(op, OP_HANDSHAKE);
    assert_eq!(decoded, payload);

    assert!(decode_ipc_frame(&encoded[..4]).is_err());
    assert!(decode_ipc_frame(&encoded[..encoded.len() - 2]).is_err());
}

#[test]
fn test_decode_ipc_frame_rejects_trailing_bytes() {
    let payload = json!({ "v": 1, "client_id": "12345" });
    let mut frame = encode_ipc_frame(OP_HANDSHAKE, &payload).expect("encode");
    frame.push(0);

    let err = decode_ipc_frame(&frame).expect_err("trailing bytes must be rejected");
    assert!(
        matches!(err, streambert_core::error::CoreError::Parse(_)),
        "unexpected decode error: {err}"
    );
}

#[test]
fn test_activity_payload_timestamps_and_clear() {
    let activity = DiscordActivity {
        details: "Frieren: Beyond Journey's End".to_owned(),
        state: Some("S1 E1 - The Journey's End".to_owned()),
        large_text: Some("Streambert-RS".to_owned()),
        large_image: Some("https://image.tmdb.org/t/p/w500/frieren.jpg".to_owned()),
        small_image: Some(DEFAULT_DISCORD_APP_ICON_URL.to_owned()),
        small_text: Some("Streambert-RS".to_owned()),
        start_timestamp: Some(1_700_000_000),
        end_timestamp: None,
    };

    assert_eq!(
        DEFAULT_DISCORD_APP_ICON_URL,
        "https://raw.githubusercontent.com/Vhierly/Streambert-RS/main/apps/desktop/src-tauri/icons/icon.png"
    );

    let with_ts = build_set_activity_payload(42, Some(&activity), true, &test_nonce());
    assert_eq!(with_ts["cmd"], "SET_ACTIVITY");
    assert_eq!(with_ts["args"]["activity"]["type"], 3);
    assert_eq!(
        with_ts["args"]["activity"]["assets"]["large_image"],
        "https://image.tmdb.org/t/p/w500/frieren.jpg"
    );
    assert_eq!(
        with_ts["args"]["activity"]["timestamps"]["start"],
        1_700_000_000
    );

    let legacy = DiscordRpcSettings {
        enabled: true,
        client_id: "1342529880694722641".to_owned(),
        show_timestamps: true,
    };
    assert_eq!(legacy.normalize().client_id, "1522558650076627076");

    let without_ts = build_set_activity_payload(42, Some(&activity), false, &test_nonce());
    assert!(without_ts["args"]["activity"].get("timestamps").is_none());

    let cleared = build_set_activity_payload(42, None, true, &test_nonce());
    assert!(cleared["args"]["activity"].is_null());
}

#[test]
fn test_discord_rpc_manager_lifecycle_and_unavailable_fallback() {
    let storage = Storage::open_in_memory().expect("mem db");
    let settings = DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    };
    let saved = settings.save(&storage).expect("save settings");
    assert_eq!(DiscordRpcSettings::load(&storage).expect("load"), saved);

    let manager = DiscordRpcManager::new(DiscordRpcSettings::default());
    let mock_state = Arc::new(Mutex::new(MockState::default()));

    // Disabled by default: never connects.
    let disabled_status = manager.update_activity_with_connector(
        DiscordActivity {
            details: "Disabled Check".to_owned(),
            state: None,
            large_text: None,
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: None,
            end_timestamp: None,
        },
        || {
            Ok(Box::new(MockTransport {
                state: Arc::clone(&mock_state),
            }))
        },
    );
    assert!(!disabled_status.enabled);
    assert!(!disabled_status.connected);
    assert!(mock_state.lock().unwrap().sent_frames.is_empty());

    // Enable and send activity over mock transport.
    manager.apply_settings(saved);
    let active_status = manager.update_activity_with_connector(
        DiscordActivity {
            details: "Dune: Part Two".to_owned(),
            state: Some("Watching Movie".to_owned()),
            large_text: Some("Streambert-RS".to_owned()),
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: Some(1_700_000_123),
            end_timestamp: None,
        },
        || {
            Ok(Box::new(MockTransport {
                state: Arc::clone(&mock_state),
            }))
        },
    );
    assert!(active_status.enabled);
    assert!(active_status.connected);
    assert!(active_status.last_error.is_none());
    {
        let frames = &mock_state.lock().unwrap().sent_frames;
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].0, OP_HANDSHAKE);
        assert_eq!(frames[1].1["args"]["activity"]["details"], "Dune: Part Two");
    }

    let cleared = manager.clear_activity();
    assert!(cleared.current_activity.is_none());

    // Unavailable Discord IPC on a fresh enabled manager degrades cleanly without panic.
    let offline_manager = DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    });
    let offline_status = offline_manager.update_activity_with_connector(
        DiscordActivity {
            details: "Offline Check".to_owned(),
            state: None,
            large_text: None,
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: None,
            end_timestamp: None,
        },
        || {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Discord IPC pipe not found",
            ))
        },
    );
    assert!(offline_status.enabled);
    assert!(!offline_status.connected);
    assert!(offline_status.last_error.is_some());
}

#[test]
fn test_discord_rpc_surfaces_invalid_client_id_error() {
    let err_state = Arc::new(Mutex::new(MockState {
        sent_frames: Vec::new(),
        responses: VecDeque::from([(
            1,
            json!({
                "evt": "ERROR",
                "data": { "code": 4000, "message": "Invalid Client ID" }
            }),
        )]),
    }));
    let mgr = DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "000000".to_owned(),
        show_timestamps: true,
    });
    let res = mgr.update_activity_with_connector(
        DiscordActivity {
            details: "Test Show".to_owned(),
            state: None,
            large_text: None,
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: None,
            end_timestamp: None,
        },
        || {
            Ok(Box::new(MockTransport {
                state: Arc::clone(&err_state),
            }))
        },
    );
    assert!(!res.connected);
    assert!(res
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("Invalid Client ID"));
}

#[test]
fn test_discord_rpc_nonblocking_status_op_close_and_shutdown() {
    use std::sync::mpsc;
    use std::time::Duration;
    use streambert_core::discord_rpc::OP_CLOSE;

    struct BlockingTransport {
        entered_tx: mpsc::Sender<()>,
        release_rx: mpsc::Receiver<()>,
        blocked_first_read: bool,
    }

    impl DiscordIpcTransport for BlockingTransport {
        fn write_all(&mut self, _buf: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
            if !self.blocked_first_read {
                self.blocked_first_read = true;
                let _ = self.entered_tx.send(());
                // Stay blocked far longer than the status() condition wait below so a
                // regression that makes status() wait on IPC fails deterministically.
                let _ = self.release_rx.recv_timeout(Duration::from_secs(30));
            }
            Ok((1, json!({ "evt": "READY" })))
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mgr = Arc::new(DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    }));

    let mgr_bg = Arc::clone(&mgr);
    let handle = std::thread::spawn(move || {
        mgr_bg.update_activity_with_connector(
            DiscordActivity {
                details: "Slow Handshake".to_owned(),
                state: None,
                large_text: None,
                large_image: None,
                small_image: None,
                small_text: None,
                start_timestamp: None,
                end_timestamp: None,
            },
            move || {
                Ok(Box::new(BlockingTransport {
                    entered_tx,
                    release_rx,
                    blocked_first_read: false,
                }))
            },
        )
    });

    entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    // status() must return promptly even while IPC I/O is blocked.
    let (status_tx, status_rx) = mpsc::channel();
    let mgr_status = Arc::clone(&mgr);
    let status_handle = std::thread::spawn(move || {
        let _ = status_tx.send(mgr_status.status());
    });
    let st = status_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("status() must not block on in-progress IPC I/O");
    status_handle.join().unwrap();
    assert!(st.enabled);

    let _ = release_tx.send(());
    let _ = handle.join().unwrap();

    let shut = mgr.shutdown();
    assert!(!shut.connected);
    assert!(shut.current_activity.is_none());

    // OP_CLOSE frame without ERROR must still surface an error.
    let close_state = Arc::new(Mutex::new(MockState {
        sent_frames: Vec::new(),
        responses: VecDeque::from([(OP_CLOSE, json!({ "message": "bye" }))]),
    }));
    let close_mgr = DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    });
    let close_res = close_mgr.update_activity_with_connector(
        DiscordActivity {
            details: "Close Check".to_owned(),
            state: None,
            large_text: None,
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: None,
            end_timestamp: None,
        },
        || {
            Ok(Box::new(MockTransport {
                state: Arc::clone(&close_state),
            }))
        },
    );
    assert!(!close_res.connected);
    assert!(close_res
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("closed"));
}

#[test]
fn test_discord_rpc_clear_and_disable_race_sets_connected_false() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;
    use streambert_core::discord_rpc::OP_CLOSE;

    struct RaceState {
        sent_frames: Mutex<Vec<(u32, serde_json::Value)>>,
        block_next_read: AtomicBool,
        entered_tx: Mutex<Option<mpsc::Sender<()>>>,
        release_rx: Mutex<Option<mpsc::Receiver<()>>>,
    }

    struct RaceTransport {
        state: Arc<RaceState>,
    }

    impl DiscordIpcTransport for RaceTransport {
        fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
            let (op, payload) = decode_ipc_frame(buf).map_err(|err| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string())
            })?;
            self.state.sent_frames.lock().unwrap().push((op, payload));
            Ok(())
        }

        fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
            if self.state.block_next_read.swap(false, Ordering::SeqCst) {
                if let Some(tx) = self.state.entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.state.release_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
            }
            Ok((1, json!({ "evt": "READY" })))
        }
    }

    let make_activity = |title: &str| DiscordActivity {
        details: title.to_owned(),
        state: None,
        large_text: None,
        large_image: None,
        small_image: None,
        small_text: None,
        start_timestamp: None,
        end_timestamp: None,
    };

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let race_state = Arc::new(RaceState {
        sent_frames: Mutex::new(Vec::new()),
        block_next_read: AtomicBool::new(false),
        entered_tx: Mutex::new(Some(entered_tx)),
        release_rx: Mutex::new(Some(release_rx)),
    });

    let mgr = Arc::new(DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    }));

    // Establish an active connection first.
    let rs1 = Arc::clone(&race_state);
    let initial = mgr.update_activity_with_connector(make_activity("First Show"), move || {
        Ok(Box::new(RaceTransport { state: rs1 }))
    });
    assert!(initial.connected);

    // Next update blocks in IPC read_frame while clear_activity() races in.
    race_state.block_next_read.store(true, Ordering::SeqCst);
    let mgr_bg = Arc::clone(&mgr);
    let rs2 = Arc::clone(&race_state);
    let handle = std::thread::spawn(move || {
        mgr_bg.update_activity_with_connector(make_activity("In Flight Show"), move || {
            Ok(Box::new(RaceTransport { state: rs2 }))
        })
    });

    entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let cleared = mgr.clear_activity();
    assert!(cleared.current_activity.is_none());

    let _ = release_tx.send(());
    let bg_res = handle.join().unwrap();
    assert!(!bg_res.connected);
    assert!(bg_res.current_activity.is_none());

    let after_clear = mgr.status();
    assert!(!after_clear.connected);
    assert!(after_clear.current_activity.is_none());
    assert!(race_state
        .sent_frames
        .lock()
        .unwrap()
        .iter()
        .any(|(op, _)| *op == OP_CLOSE));

    // Reconnects cleanly on the following activity update.
    let rs3 = Arc::clone(&race_state);
    let reconnected = mgr
        .update_activity_with_connector(make_activity("Recovered Show"), move || {
            Ok(Box::new(RaceTransport { state: rs3 }))
        });
    assert!(reconnected.connected);

    // Repeat race with apply_settings(disabled) while IPC I/O is blocked.
    let (entered2_tx, entered2_rx) = mpsc::channel();
    let (release2_tx, release2_rx) = mpsc::channel();
    *race_state.entered_tx.lock().unwrap() = Some(entered2_tx);
    *race_state.release_rx.lock().unwrap() = Some(release2_rx);
    race_state.block_next_read.store(true, Ordering::SeqCst);

    let mgr_bg2 = Arc::clone(&mgr);
    let rs4 = Arc::clone(&race_state);
    let handle2 = std::thread::spawn(move || {
        mgr_bg2.update_activity_with_connector(make_activity("Disabling Show"), move || {
            Ok(Box::new(RaceTransport { state: rs4 }))
        })
    });

    entered2_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let disabled = mgr.apply_settings(DiscordRpcSettings {
        enabled: false,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    });
    assert!(!disabled.enabled);
    assert!(!disabled.connected);

    let _ = release2_tx.send(());
    let bg2_res = handle2.join().unwrap();
    assert!(!bg2_res.enabled);
    assert!(!bg2_res.connected);
    assert!(bg2_res.current_activity.is_none());
}

#[test]
fn test_discord_rpc_reconnects_once_on_broken_pipe() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StatefulTransport {
        conn_id: usize,
        fail_after_first: bool,
        frames_written: usize,
        writes: Arc<Mutex<Vec<(usize, u32)>>>,
    }

    impl DiscordIpcTransport for StatefulTransport {
        fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
            let (op, _) = decode_ipc_frame(buf).map_err(|err| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string())
            })?;
            if op == OP_FRAME {
                self.frames_written += 1;
                if self.fail_after_first && self.frames_written == 2 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "pipe broken after first activity",
                    ));
                }
            }
            self.writes.lock().unwrap().push((self.conn_id, op));
            Ok(())
        }

        fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
            Ok((1, json!({ "evt": "READY" })))
        }
    }

    let sample_activity = |title: &str| DiscordActivity {
        details: title.to_owned(),
        state: None,
        large_text: None,
        large_image: None,
        small_image: None,
        small_text: None,
        start_timestamp: None,
        end_timestamp: None,
    };

    let conn_count = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(Mutex::new(Vec::new()));
    let mgr = DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    });
    let connector = || {
        let id = conn_count.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Box::new(StatefulTransport {
            conn_id: id,
            fail_after_first: id == 1,
            frames_written: 0,
            writes: Arc::clone(&writes),
        }) as Box<dyn DiscordIpcTransport>)
    };

    let s1 = mgr.update_activity_with_connector(sample_activity("Ep 1"), connector);
    assert!(s1.connected);
    assert_eq!(conn_count.load(Ordering::SeqCst), 1);

    let s2 = mgr.update_activity_with_connector(sample_activity("Ep 2"), connector);
    assert!(s2.connected);
    assert_eq!(
        s2.current_activity.as_ref().map(|a| a.details.as_str()),
        Some("Ep 2")
    );
    assert_eq!(conn_count.load(Ordering::SeqCst), 2);
}

#[test]
fn test_activity_payload_sanitizes_discord_length_limits() {
    let long_details = "A".repeat(160);
    let long_state = "B".repeat(150);
    let long_asset = format!("https://example.com/{}", "c".repeat(260));
    let sanitized = build_set_activity_payload(
        7,
        Some(&DiscordActivity {
            details: long_details,
            state: Some(long_state),
            large_text: Some("Z".to_owned()),
            large_image: Some(long_asset),
            small_image: Some(DEFAULT_DISCORD_APP_ICON_URL.to_owned()),
            small_text: Some("   ".to_owned()),
            start_timestamp: None,
            end_timestamp: None,
        }),
        true,
        &test_nonce(),
    );

    let act = &sanitized["args"]["activity"];
    let details_str = act["details"].as_str().unwrap();
    assert_eq!(details_str.chars().count(), 128);
    assert!(details_str.ends_with("..."));

    let state_str = act["state"].as_str().unwrap();
    assert_eq!(state_str.chars().count(), 128);
    assert!(state_str.ends_with("..."));

    assert!(act["assets"].get("large_image").is_none());
    assert!(act["assets"].get("large_text").is_none());
    assert!(act["assets"].get("small_text").is_none());
    assert_eq!(act["assets"]["small_image"], DEFAULT_DISCORD_APP_ICON_URL);

    let short_required = build_set_activity_payload(
        7,
        Some(&DiscordActivity {
            details: "X".to_owned(),
            state: Some("Y".to_owned()),
            large_text: None,
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: None,
            end_timestamp: None,
        }),
        true,
        &test_nonce(),
    );
    assert_eq!(short_required["args"]["activity"]["details"], "X ");
    assert!(short_required["args"]["activity"].get("state").is_none());
}

#[test]
fn test_discord_rpc_handles_op_ping_before_set_activity_reply() {
    let ping_state = Arc::new(Mutex::new(MockState {
        sent_frames: Vec::new(),
        responses: VecDeque::from([
            (1, json!({ "evt": "READY" })),
            (OP_PING, json!({ "nonce": "ping-1" })),
            (OP_FRAME, json!({ "cmd": "SET_ACTIVITY" })),
        ]),
    }));
    let mgr = DiscordRpcManager::new(DiscordRpcSettings {
        enabled: true,
        client_id: "999888777".to_owned(),
        show_timestamps: true,
    });
    let res = mgr.update_activity_with_connector(
        DiscordActivity {
            details: "Spirited Away".to_owned(),
            state: Some("Watching Movie".to_owned()),
            large_text: Some("Spirited Away".to_owned()),
            large_image: Some(DEFAULT_DISCORD_APP_ICON_URL.to_owned()),
            small_image: None,
            small_text: None,
            start_timestamp: Some(1_700_000_000),
            end_timestamp: None,
        },
        || {
            Ok(Box::new(MockTransport {
                state: Arc::clone(&ping_state),
            }))
        },
    );

    assert!(res.connected);
    assert!(res.last_error.is_none());
    assert_eq!(
        res.current_activity.as_ref().map(|a| a.details.as_str()),
        Some("Spirited Away")
    );
    let frames = &ping_state.lock().unwrap().sent_frames;
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].0, OP_HANDSHAKE);
    assert_eq!(frames[1].0, OP_FRAME);
    assert_eq!(frames[2].0, OP_PONG);
    assert_eq!(frames[2].1, json!({ "nonce": "ping-1" }));
}
