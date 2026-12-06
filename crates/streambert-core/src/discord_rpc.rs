use std::io::{Read, Write};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{CoreError, Result};
use crate::storage::Storage;

pub const DISCORD_RPC_SETTINGS_KEY: &str = "discord_rpc_settings";
pub const DEFAULT_DISCORD_CLIENT_ID: &str = "1522558650076627076";
const LEGACY_PLACEHOLDER_CLIENT_ID: &str = "1342529880694722641";
pub const DEFAULT_DISCORD_APP_ICON_URL: &str =
    "https://raw.githubusercontent.com/truelockmc/streambert/main/public/icon.png";
pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;
pub const OP_CLOSE: u32 = 2;

const MAX_IPC_FRAME_BYTES: usize = 2 * 1024 * 1024;

fn default_show_timestamps() -> bool {
    true
}

fn default_client_id() -> String {
    DEFAULT_DISCORD_CLIENT_ID.to_owned()
}

/// Persisted configuration for Discord Rich Presence IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscordRpcSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_client_id")]
    pub client_id: String,
    #[serde(default = "default_show_timestamps")]
    pub show_timestamps: bool,
}

impl Default for DiscordRpcSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            client_id: default_client_id(),
            show_timestamps: true,
        }
    }
}

impl DiscordRpcSettings {
    /// Trims the client ID, falling back to [`DEFAULT_DISCORD_CLIENT_ID`] when empty.
    pub fn normalize(&self) -> Self {
        let trimmed = self.client_id.trim();
        Self {
            enabled: self.enabled,
            client_id: if trimmed.is_empty() || trimmed == LEGACY_PLACEHOLDER_CLIENT_ID {
                default_client_id()
            } else {
                trimmed.to_owned()
            },
            show_timestamps: self.show_timestamps,
        }
    }

    /// Loads Discord Rich Presence settings from SQLite storage.
    pub fn load(storage: &Storage) -> Result<Self> {
        let loaded = storage
            .get_setting::<Self>(DISCORD_RPC_SETTINGS_KEY)?
            .unwrap_or_default();
        Ok(loaded.normalize())
    }

    /// Normalizes and persists Discord Rich Presence settings.
    pub fn save(&self, storage: &Storage) -> Result<Self> {
        let normalized = self.normalize();
        storage.set_setting(DISCORD_RPC_SETTINGS_KEY, &normalized)?;
        Ok(normalized)
    }
}

/// Activity metadata displayed on Discord when media playback is active.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscordActivity {
    pub details: String,
    pub state: Option<String>,
    pub large_text: Option<String>,
    #[serde(default)]
    pub large_image: Option<String>,
    #[serde(default)]
    pub small_image: Option<String>,
    #[serde(default)]
    pub small_text: Option<String>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
}

/// Live Discord Rich Presence connection and activity snapshot for the Settings UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscordRpcStatus {
    pub enabled: bool,
    pub connected: bool,
    pub client_id: String,
    pub show_timestamps: bool,
    pub current_activity: Option<DiscordActivity>,
    pub last_error: Option<String>,
}

/// Encodes one Discord IPC frame (`[op: u32 LE][len: u32 LE][utf8 json]`).
pub fn encode_ipc_frame(opcode: u32, payload: &serde_json::Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(payload)?;
    let len = u32::try_from(body.len())
        .map_err(|_| CoreError::Parse("Discord IPC payload exceeds u32".to_owned()))?;
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&opcode.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Decodes one Discord IPC frame and validates exact header and payload bounds.
pub fn decode_ipc_frame(bytes: &[u8]) -> Result<(u32, serde_json::Value)> {
    if bytes.len() < 8 {
        return Err(CoreError::Parse("Discord IPC frame header truncated".to_owned()));
    }
    let opcode = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if len > MAX_IPC_FRAME_BYTES || bytes.len() < 8 + len {
        return Err(CoreError::Parse("Discord IPC frame payload truncated".to_owned()));
    }
    let payload = serde_json::from_slice(&bytes[8..8 + len])?;
    Ok((opcode, payload))
}

/// Builds the Discord IPC v1 handshake payload.
pub fn build_handshake_payload(client_id: &str) -> serde_json::Value {
    json!({
        "v": 1,
        "client_id": client_id,
    })
}

/// Builds a `SET_ACTIVITY` JSON-RPC command payload (or null activity when clearing).
pub fn build_set_activity_payload(
    pid: u32,
    activity: Option<&DiscordActivity>,
    show_timestamps: bool,
    nonce: &str,
) -> serde_json::Value {
    let activity_json = match activity {
        None => serde_json::Value::Null,
        Some(act) => {
            let mut obj = serde_json::Map::new();
            obj.insert("type".to_owned(), json!(3));
            obj.insert("details".to_owned(), json!(act.details));
            if let Some(ref st) = act.state {
                obj.insert("state".to_owned(), json!(st));
            }
            let mut assets = serde_json::Map::new();
            if let Some(ref large_image) = act.large_image {
                assets.insert("large_image".to_owned(), json!(large_image));
            }
            if let Some(ref large_text) = act.large_text {
                assets.insert("large_text".to_owned(), json!(large_text));
            }
            if let Some(ref small_image) = act.small_image {
                assets.insert("small_image".to_owned(), json!(small_image));
            }
            if let Some(ref small_text) = act.small_text {
                assets.insert("small_text".to_owned(), json!(small_text));
            }
            if !assets.is_empty() {
                obj.insert("assets".to_owned(), serde_json::Value::Object(assets));
            }
            if show_timestamps && (act.start_timestamp.is_some() || act.end_timestamp.is_some()) {
                let mut ts = serde_json::Map::new();
                if let Some(start) = act.start_timestamp {
                    ts.insert("start".to_owned(), json!(start));
                }
                if let Some(end) = act.end_timestamp {
                    ts.insert("end".to_owned(), json!(end));
                }
                obj.insert("timestamps".to_owned(), serde_json::Value::Object(ts));
            }
            serde_json::Value::Object(obj)
        }
    };

    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": activity_json,
        },
        "nonce": nonce,
    })
}

/// Abstract IPC byte transport so unit tests run cleanly without a local Discord daemon.
pub trait DiscordIpcTransport: Send {
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()>;
    fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)>;
}

struct StreamTransport<S> {
    stream: S,
}

impl<S: Read + Write + Send> DiscordIpcTransport for StreamTransport<S> {
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        self.stream.write_all(buf)?;
        self.stream.flush()
    }

    fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
        let mut header = [0_u8; 8];
        self.stream.read_exact(&mut header)?;
        let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if len > MAX_IPC_FRAME_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Discord IPC response exceeds maximum size",
            ));
        }
        let mut body = vec![0_u8; len];
        self.stream.read_exact(&mut body)?;
        let payload = serde_json::from_slice(&body)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        Ok((opcode, payload))
    }
}

/// Connects to Discord's local IPC endpoint across slots `0..=9` (`\\.\pipe\discord-ipc-*` on Windows).
pub fn connect_system_ipc() -> std::io::Result<Box<dyn DiscordIpcTransport>> {
    #[cfg(windows)]
    {
        let mut last_err = None;
        for slot in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{slot}");
            match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
                Ok(file) => return Ok(Box::new(StreamTransport { stream: file })),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "Discord IPC pipe not found")
        }))
    }

    #[cfg(unix)]
    {
        let bases = [
            std::env::var_os("XDG_RUNTIME_DIR"),
            std::env::var_os("TMPDIR"),
            Some(std::ffi::OsString::from("/tmp")),
        ];
        let mut last_err = None;
        for base in bases.into_iter().flatten() {
            let root = std::path::PathBuf::from(base);
            let dirs = [
                root.clone(),
                root.join(".flatpak/dev.vencord.Vesktop/xdg-run"),
                root.join("app/com.discordapp.Discord"),
                root.join("snap.discord"),
            ];
            for dir in dirs {
                for slot in 0..10 {
                    let candidate = dir.join(format!("discord-ipc-{slot}"));
                    match std::os::unix::net::UnixStream::connect(&candidate) {
                        Ok(sock) => return Ok(Box::new(StreamTransport { stream: sock })),
                        Err(err) => last_err = Some(err),
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "Discord IPC socket not found")
        }))
    }
}

struct DiscordRpcInner {
    settings: DiscordRpcSettings,
    transport: Option<Box<dyn DiscordIpcTransport>>,
    current_activity: Option<DiscordActivity>,
    last_error: Option<String>,
    nonce_counter: u64,
}

/// Thread-safe Discord Rich Presence manager with non-fatal offline fallback.
pub struct DiscordRpcManager {
    inner: Mutex<DiscordRpcInner>,
}

impl DiscordRpcManager {
    /// Creates a manager initialized with the given persisted settings.
    pub fn new(settings: DiscordRpcSettings) -> Self {
        Self {
            inner: Mutex::new(DiscordRpcInner {
                settings: settings.normalize(),
                transport: None,
                current_activity: None,
                last_error: None,
                nonce_counter: 0,
            }),
        }
    }

    /// Returns the live Discord RPC connection status and current activity snapshot.
    pub fn status(&self) -> DiscordRpcStatus {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        snapshot_inner(&guard)
    }

    /// Updates Discord RPC settings, dropping existing connection if disabled or client ID changes.
    pub fn apply_settings(&self, settings: DiscordRpcSettings) -> DiscordRpcStatus {
        let normalized = settings.normalize();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let client_changed = guard.settings.client_id != normalized.client_id;
        guard.settings = normalized;
        if !guard.settings.enabled || client_changed {
            let _ = send_clear_locked(&mut guard);
            if let Some(mut tx) = guard.transport.take() {
                if let Ok(frame) = encode_ipc_frame(OP_CLOSE, &json!({})) {
                    let _ = tx.write_all(&frame);
                }
            }
            guard.current_activity = None;
            guard.last_error = None;
        }
        snapshot_inner(&guard)
    }

    /// Publishes an activity update to Discord using the OS IPC pipe/socket.
    pub fn update_activity(&self, activity: DiscordActivity) -> DiscordRpcStatus {
        self.update_activity_with_connector(activity, connect_system_ipc)
    }

    /// Publishes an activity update using a caller-supplied transport factory (for tests).
    pub fn update_activity_with_connector<F>(
        &self,
        activity: DiscordActivity,
        connector: F,
    ) -> DiscordRpcStatus
    where
        F: FnOnce() -> std::io::Result<Box<dyn DiscordIpcTransport>>,
    {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.settings.enabled {
            return snapshot_inner(&guard);
        }

        if guard.transport.is_none() {
            match connector() {
                Ok(mut tx) => {
                    let handshake = build_handshake_payload(&guard.settings.client_id);
                    if let Err(err) = write_and_read(&mut *tx, OP_HANDSHAKE, &handshake) {
                        guard.last_error = Some(err);
                        return snapshot_inner(&guard);
                    }
                    guard.transport = Some(tx);
                }
                Err(err) => {
                    guard.last_error = Some(format!("Discord desktop is not reachable: {err}"));
                    return snapshot_inner(&guard);
                }
            }
        }

        guard.nonce_counter = guard.nonce_counter.saturating_add(1);
        let nonce = format!("streambert-{}", guard.nonce_counter);
        let payload = build_set_activity_payload(
            std::process::id(),
            Some(&activity),
            guard.settings.show_timestamps,
            &nonce,
        );

        let send_res = guard
            .transport
            .as_deref_mut()
            .ok_or_else(|| "missing Discord transport".to_owned())
            .and_then(|tx| write_and_read(tx, OP_FRAME, &payload));

        match send_res {
            Ok(()) => {
                guard.current_activity = Some(activity);
                guard.last_error = None;
            }
            Err(err) => {
                guard.transport = None;
                guard.last_error = Some(err);
            }
        }
        snapshot_inner(&guard)
    }

    /// Clears any active Discord Rich Presence status.
    pub fn clear_activity(&self) -> DiscordRpcStatus {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let _ = send_clear_locked(&mut guard);
        guard.current_activity = None;
        snapshot_inner(&guard)
    }
}

fn send_clear_locked(guard: &mut DiscordRpcInner) -> std::result::Result<(), String> {
    if guard.transport.is_none() {
        return Ok(());
    }
    guard.nonce_counter = guard.nonce_counter.saturating_add(1);
    let nonce = format!("streambert-clear-{}", guard.nonce_counter);
    let payload = build_set_activity_payload(
        std::process::id(),
        None,
        guard.settings.show_timestamps,
        &nonce,
    );
    let res = guard
        .transport
        .as_deref_mut()
        .ok_or_else(|| "missing Discord transport".to_owned())
        .and_then(|tx| write_and_read(tx, OP_FRAME, &payload));
    if let Err(ref err) = res {
        guard.transport = None;
        guard.last_error = Some(err.clone());
    }
    res
}

fn write_and_read(
    tx: &mut dyn DiscordIpcTransport,
    opcode: u32,
    payload: &serde_json::Value,
) -> std::result::Result<(), String> {
    let encoded = encode_ipc_frame(opcode, payload).map_err(|e| e.to_string())?;
    tx.write_all(&encoded).map_err(|e| e.to_string())?;
    let (_op, resp) = tx.read_frame().map_err(|e| e.to_string())?;
    let is_error =
        resp.get("evt").and_then(|v| v.as_str()) == Some("ERROR") || resp.get("code").is_some();
    if is_error {
        let msg = resp
            .pointer("/data/message")
            .or_else(|| resp.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("Discord rejected IPC request");
        return Err(format!("Discord IPC error: {msg}"));
    }
    Ok(())
}

fn snapshot_inner(guard: &DiscordRpcInner) -> DiscordRpcStatus {
    DiscordRpcStatus {
        enabled: guard.settings.enabled,
        connected: guard.settings.enabled && guard.transport.is_some(),
        client_id: guard.settings.client_id.clone(),
        show_timestamps: guard.settings.show_timestamps,
        current_activity: guard.current_activity.clone(),
        last_error: guard.last_error.clone(),
    }
}
