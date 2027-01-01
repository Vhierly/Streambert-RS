#[cfg(unix)]
use std::io::{Read, Write};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{CoreError, Result};
use crate::storage::Storage;

pub const DISCORD_RPC_SETTINGS_KEY: &str = "discord_rpc_settings";
pub const DEFAULT_DISCORD_CLIENT_ID: &str = "1522558650076627076";
const LEGACY_PLACEHOLDER_CLIENT_ID: &str = "1342529880694722641";
pub const DEFAULT_DISCORD_APP_ICON_URL: &str =
    "https://raw.githubusercontent.com/Vhierly/Streambert-RS/main/apps/desktop/src-tauri/icons/icon.png";
pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;
pub const OP_CLOSE: u32 = 2;
pub const OP_PING: u32 = 3;
pub const OP_PONG: u32 = 4;

const MAX_IPC_FRAME_BYTES: usize = 2 * 1024 * 1024;
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(2);
const DISCORD_MIN_TEXT_CHARS: usize = 2;
const DISCORD_MAX_TEXT_CHARS: usize = 128;
const DISCORD_MAX_ASSET_CHARS: usize = 256;
const MAX_IPC_READ_ATTEMPTS: usize = 8;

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
        return Err(CoreError::Parse(
            "Discord IPC frame header truncated".to_owned(),
        ));
    }
    let opcode = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if len > MAX_IPC_FRAME_BYTES {
        return Err(CoreError::Parse(
            "Discord IPC frame payload exceeds maximum size".to_owned(),
        ));
    }
    let expected_len = 8 + len;
    if bytes.len() != expected_len {
        return Err(CoreError::Parse(
            "Discord IPC frame length does not match payload size".to_owned(),
        ));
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

fn sanitize_discord_text(raw: &str, required_fallback: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return required_fallback.map(str::to_owned);
    }
    let count = trimmed.chars().count();
    if count < DISCORD_MIN_TEXT_CHARS {
        return required_fallback.map(|_| format!("{trimmed} "));
    }
    if count > DISCORD_MAX_TEXT_CHARS {
        let mut out: String = trimmed.chars().take(DISCORD_MAX_TEXT_CHARS - 3).collect();
        out.push_str("...");
        return Some(out);
    }
    Some(trimmed.to_owned())
}

fn sanitize_discord_asset(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > DISCORD_MAX_ASSET_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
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
            let details = sanitize_discord_text(&act.details, Some("Streambert-RS"))
                .unwrap_or_else(|| "Streambert-RS".to_owned());
            obj.insert("details".to_owned(), json!(details));
            if let Some(st) = act
                .state
                .as_deref()
                .and_then(|s| sanitize_discord_text(s, None))
            {
                obj.insert("state".to_owned(), json!(st));
            }
            let mut assets = serde_json::Map::new();
            if let Some(large_image) = act.large_image.as_deref().and_then(sanitize_discord_asset) {
                assets.insert("large_image".to_owned(), json!(large_image));
            }
            if let Some(large_text) = act
                .large_text
                .as_deref()
                .and_then(|s| sanitize_discord_text(s, None))
            {
                assets.insert("large_text".to_owned(), json!(large_text));
            }
            if let Some(small_image) = act.small_image.as_deref().and_then(sanitize_discord_asset) {
                assets.insert("small_image".to_owned(), json!(small_image));
            }
            if let Some(small_text) = act
                .small_text
                .as_deref()
                .and_then(|s| sanitize_discord_text(s, None))
            {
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

#[cfg(unix)]
struct StreamTransport<S> {
    stream: S,
}

#[cfg(unix)]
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

#[cfg(windows)]
enum PipeCmd {
    Write(Vec<u8>, std::sync::mpsc::Sender<std::io::Result<()>>),
    ReadFrame(std::sync::mpsc::Sender<std::io::Result<(u32, serde_json::Value)>>),
}

#[cfg(windows)]
struct WindowsPipeTransport {
    cmd_tx: Option<std::sync::mpsc::Sender<PipeCmd>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl Drop for WindowsPipeTransport {
    fn drop(&mut self) {
        self.cmd_tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(windows)]
impl DiscordIpcTransport for WindowsPipeTransport {
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        let Some(ref tx) = self.cmd_tx else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Discord IPC pipe closed",
            ));
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        tx.send(PipeCmd::Write(buf.to_vec(), reply_tx))
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::BrokenPipe, "Discord IPC worker stopped")
            })?;
        reply_rx.recv().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "Discord IPC worker stopped")
        })?
    }

    fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
        let Some(ref tx) = self.cmd_tx else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Discord IPC pipe closed",
            ));
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        tx.send(PipeCmd::ReadFrame(reply_tx)).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "Discord IPC worker stopped")
        })?;
        reply_rx.recv().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "Discord IPC worker stopped")
        })?
    }
}

#[cfg(windows)]
async fn read_async_ipc_frame<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<(u32, serde_json::Value)> {
    use tokio::io::AsyncReadExt;

    let mut header = [0_u8; 8];
    reader.read_exact(&mut header).await?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_IPC_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Discord IPC response exceeds maximum size",
        ));
    }
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body).await?;
    let payload = serde_json::from_slice(&body)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    Ok((opcode, payload))
}

#[cfg(windows)]
fn connect_windows_pipes_with_timeout(
    paths: Vec<String>,
    timeout: Duration,
) -> std::io::Result<Box<dyn DiscordIpcTransport>> {
    use std::sync::mpsc;
    use tokio::io::AsyncWriteExt;
    use tokio::net::windows::named_pipe::ClientOptions;

    let (init_tx, init_rx) = mpsc::channel::<std::io::Result<mpsc::Sender<PipeCmd>>>();
    let worker = std::thread::Builder::new()
        .name("discord-ipc-win".to_owned())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = init_tx.send(Err(std::io::Error::other(err)));
                    return;
                }
            };
            let opened = {
                let _enter = rt.enter();
                let mut last_err = None;
                let mut opened = None;
                for path in paths {
                    match ClientOptions::new().open(&path) {
                        Ok(pipe) => {
                            opened = Some(pipe);
                            break;
                        }
                        Err(err) => last_err = Some(err),
                    }
                }
                opened.ok_or_else(|| {
                    last_err.unwrap_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "Discord IPC pipe not found",
                        )
                    })
                })
            };
            let mut pipe = match opened {
                Ok(p) => p,
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };

            let (cmd_tx, cmd_rx) = mpsc::channel::<PipeCmd>();
            if init_tx.send(Ok(cmd_tx)).is_err() {
                return;
            }

            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PipeCmd::Write(data, reply) => {
                        let timed = rt.block_on(async {
                            tokio::time::timeout(timeout, async {
                                pipe.write_all(&data).await?;
                                pipe.flush().await
                            })
                            .await
                        });
                        match timed {
                            Ok(res) => {
                                let is_err = res.is_err();
                                let _ = reply.send(res);
                                if is_err {
                                    break;
                                }
                            }
                            Err(_) => {
                                let _ = reply.send(Err(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "Discord IPC pipe write timed out",
                                )));
                                break;
                            }
                        }
                    }
                    PipeCmd::ReadFrame(reply) => {
                        let timed = rt.block_on(async {
                            tokio::time::timeout(timeout, read_async_ipc_frame(&mut pipe)).await
                        });
                        match timed {
                            Ok(res) => {
                                let is_err = res.is_err();
                                let _ = reply.send(res);
                                if is_err {
                                    break;
                                }
                            }
                            Err(_) => {
                                let _ = reply.send(Err(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "Discord IPC pipe read timed out",
                                )));
                                break;
                            }
                        }
                    }
                }
            }
        })?;

    match init_rx.recv() {
        Ok(Ok(cmd_tx)) => Ok(Box::new(WindowsPipeTransport {
            cmd_tx: Some(cmd_tx),
            worker: Some(worker),
        })),
        Ok(Err(err)) => {
            let _ = worker.join();
            Err(err)
        }
        Err(_) => {
            let _ = worker.join();
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Discord IPC worker terminated during connect",
            ))
        }
    }
}

/// Connects to Discord's local IPC endpoint across slots `0..=9` (`\\.\pipe\discord-ipc-*` on Windows).
pub fn connect_system_ipc() -> std::io::Result<Box<dyn DiscordIpcTransport>> {
    #[cfg(windows)]
    {
        let paths: Vec<String> = (0..10)
            .map(|slot| format!(r"\\.\pipe\discord-ipc-{slot}"))
            .collect();
        connect_windows_pipes_with_timeout(paths, IPC_IO_TIMEOUT)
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
                        Ok(sock) => {
                            let _ = sock.set_read_timeout(Some(IPC_IO_TIMEOUT));
                            let _ = sock.set_write_timeout(Some(IPC_IO_TIMEOUT));
                            return Ok(Box::new(StreamTransport { stream: sock }));
                        }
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

#[cfg(test)]
type PreIoTestHook = Box<dyn FnOnce() + Send + 'static>;

#[cfg(test)]
static PRE_IO_TEST_HOOK: Mutex<Option<PreIoTestHook>> = Mutex::new(None);

struct DiscordRpcState {
    settings: DiscordRpcSettings,
    connected: bool,
    current_activity: Option<DiscordActivity>,
    last_error: Option<String>,
    nonce_counter: u64,
    generation: u64,
    request_seq: u64,
}

/// Thread-safe Discord Rich Presence manager with non-fatal offline fallback.
pub struct DiscordRpcManager {
    state: Mutex<DiscordRpcState>,
    io: Mutex<Option<Box<dyn DiscordIpcTransport>>>,
}

impl Drop for DiscordRpcManager {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

impl DiscordRpcManager {
    /// Creates a manager initialized with the given persisted settings.
    pub fn new(settings: DiscordRpcSettings) -> Self {
        Self {
            state: Mutex::new(DiscordRpcState {
                settings: settings.normalize(),
                connected: false,
                current_activity: None,
                last_error: None,
                nonce_counter: 0,
                generation: 0,
                request_seq: 0,
            }),
            io: Mutex::new(None),
        }
    }

    /// Returns the live Discord RPC connection status and current activity snapshot.
    pub fn status(&self) -> DiscordRpcStatus {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        snapshot_state(&guard)
    }

    /// Updates Discord RPC settings, dropping existing connection if disabled or client ID changes.
    pub fn apply_settings(&self, settings: DiscordRpcSettings) -> DiscordRpcStatus {
        let normalized = settings.normalize();
        let (should_close, show_timestamps, nonce, status_snapshot) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let client_changed = guard.settings.client_id != normalized.client_id;
            guard.settings = normalized;
            let should_close = !guard.settings.enabled || client_changed;
            if should_close {
                guard.generation = guard.generation.saturating_add(1);
                guard.connected = false;
                guard.current_activity = None;
                guard.last_error = None;
            }
            guard.nonce_counter = guard.nonce_counter.saturating_add(1);
            let nonce = format!("streambert-clear-{}", guard.nonce_counter);
            (
                should_close,
                guard.settings.show_timestamps,
                nonce,
                snapshot_state(&guard),
            )
        };

        if should_close {
            if let Ok(mut io_guard) = self.io.try_lock() {
                if let Some(mut tx) = io_guard.take() {
                    let _ = send_clear_transport(&mut *tx, show_timestamps, &nonce);
                    if let Ok(frame) = encode_ipc_frame(OP_CLOSE, &json!({})) {
                        let _ = tx.write_all(&frame);
                    }
                }
            }
        }
        status_snapshot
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
        let (enabled, client_id, show_timestamps, nonce, gen, request_seq) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.settings.enabled {
                return snapshot_state(&guard);
            }
            guard.nonce_counter = guard.nonce_counter.saturating_add(1);
            guard.request_seq = guard.request_seq.saturating_add(1);
            let nonce = format!("streambert-{}", guard.nonce_counter);
            (
                guard.settings.enabled,
                guard.settings.client_id.clone(),
                guard.settings.show_timestamps,
                nonce,
                guard.generation,
                guard.request_seq,
            )
        };
        if !enabled {
            return self.status();
        }

        #[cfg(test)]
        {
            let hook = PRE_IO_TEST_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(hook) = hook {
                hook();
            }
        }

        let payload = build_set_activity_payload(
            std::process::id(),
            Some(&activity),
            show_timestamps,
            &nonce,
        );

        let mut io_guard = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let superseded_before_io = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.request_seq != request_seq
        };
        if superseded_before_io {
            drop(io_guard);
            return self.status();
        }
        let io_result: std::result::Result<(), String> = {
            if io_guard.is_none() {
                match connect_and_handshake(connector, &client_id) {
                    Ok(tx) => {
                        *io_guard = Some(tx);
                        match io_guard.as_deref_mut() {
                            Some(tx) => write_and_read(tx, OP_FRAME, &payload),
                            None => Err("missing Discord transport".to_owned()),
                        }
                    }
                    Err(err) => Err(err),
                }
            } else {
                let first_try = match io_guard.as_deref_mut() {
                    Some(tx) => write_and_read(tx, OP_FRAME, &payload),
                    None => Err("missing Discord transport".to_owned()),
                };
                if let Err(first_err) = first_try {
                    tracing::debug!(
                        error = %first_err,
                        "Discord IPC write failed; attempting single reconnect"
                    );
                    // Cached pipe may have gone stale after Discord restarted; reconnect once.
                    *io_guard = None;
                    match connect_and_handshake(connector, &client_id) {
                        Ok(mut tx) => {
                            let res = write_and_read(&mut *tx, OP_FRAME, &payload);
                            if res.is_ok() {
                                *io_guard = Some(tx);
                            }
                            res
                        }
                        Err(err) => Err(err),
                    }
                } else {
                    first_try
                }
            }
        };

        let stale_action = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.request_seq != request_seq {
                if io_result.is_err() {
                    *io_guard = None;
                }
                return snapshot_state(&guard);
            }
            if guard.generation != gen || !guard.settings.enabled {
                guard.connected = false;
                guard.nonce_counter = guard.nonce_counter.saturating_add(1);
                let nonce = format!("streambert-stale-{}", guard.nonce_counter);
                Some((guard.settings.show_timestamps, nonce))
            } else {
                if io_result.is_err() {
                    *io_guard = None;
                }
                match io_result {
                    Ok(()) => {
                        guard.connected = true;
                        guard.current_activity = Some(activity);
                        guard.last_error = None;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Discord Rich Presence update failed");
                        guard.connected = false;
                        guard.last_error = Some(err);
                    }
                }
                return snapshot_state(&guard);
            }
        };

        if let Some((stale_show_ts, stale_nonce)) = stale_action {
            // Settings were disabled or activity cleared while I/O was in flight.
            if let Some(mut tx) = io_guard.take() {
                let _ = send_clear_transport(&mut *tx, stale_show_ts, &stale_nonce);
                if let Ok(frame) = encode_ipc_frame(OP_CLOSE, &json!({})) {
                    let _ = tx.write_all(&frame);
                }
            }
        }
        drop(io_guard);
        self.status()
    }

    /// Clears any active Discord Rich Presence status.
    pub fn clear_activity(&self) -> DiscordRpcStatus {
        let (show_timestamps, nonce) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.generation = guard.generation.saturating_add(1);
            guard.current_activity = None;
            guard.nonce_counter = guard.nonce_counter.saturating_add(1);
            let nonce = format!("streambert-clear-{}", guard.nonce_counter);
            (guard.settings.show_timestamps, nonce)
        };

        let clear_err = if let Ok(mut io_guard) = self.io.try_lock() {
            if let Some(tx) = io_guard.as_deref_mut() {
                match send_clear_transport(tx, show_timestamps, &nonce) {
                    Ok(()) => None,
                    Err(err) => {
                        *io_guard = None;
                        Some(err)
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(err) = clear_err {
            guard.connected = false;
            guard.last_error = Some(err);
        }
        snapshot_state(&guard)
    }

    /// Clears active presence, sends `OP_CLOSE`, and drops any open Discord IPC transport.
    pub fn shutdown(&self) -> DiscordRpcStatus {
        let (show_timestamps, nonce) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.generation = guard.generation.saturating_add(1);
            guard.connected = false;
            guard.current_activity = None;
            guard.nonce_counter = guard.nonce_counter.saturating_add(1);
            let nonce = format!("streambert-shutdown-{}", guard.nonce_counter);
            (guard.settings.show_timestamps, nonce)
        };

        if let Ok(mut io_guard) = self.io.try_lock() {
            if let Some(mut tx) = io_guard.take() {
                let _ = send_clear_transport(&mut *tx, show_timestamps, &nonce);
                if let Ok(frame) = encode_ipc_frame(OP_CLOSE, &json!({})) {
                    let _ = tx.write_all(&frame);
                }
            }
        }

        self.status()
    }
}

fn connect_and_handshake<F>(
    connector: F,
    client_id: &str,
) -> std::result::Result<Box<dyn DiscordIpcTransport>, String>
where
    F: FnOnce() -> std::io::Result<Box<dyn DiscordIpcTransport>>,
{
    let mut tx = connector().map_err(|err| format!("Discord desktop is not reachable: {err}"))?;
    let handshake = build_handshake_payload(client_id);
    write_and_read(&mut *tx, OP_HANDSHAKE, &handshake)?;
    Ok(tx)
}

fn send_clear_transport(
    tx: &mut dyn DiscordIpcTransport,
    show_timestamps: bool,
    nonce: &str,
) -> std::result::Result<(), String> {
    let payload = build_set_activity_payload(std::process::id(), None, show_timestamps, nonce);
    write_and_read(tx, OP_FRAME, &payload)
}

fn write_and_read(
    tx: &mut dyn DiscordIpcTransport,
    opcode: u32,
    payload: &serde_json::Value,
) -> std::result::Result<(), String> {
    let encoded = encode_ipc_frame(opcode, payload).map_err(|e| e.to_string())?;
    tx.write_all(&encoded).map_err(|e| e.to_string())?;
    for _ in 0..MAX_IPC_READ_ATTEMPTS {
        let (resp_op, resp) = tx.read_frame().map_err(|e| e.to_string())?;
        if resp_op == OP_PING {
            let pong = encode_ipc_frame(OP_PONG, &resp).map_err(|e| e.to_string())?;
            tx.write_all(&pong).map_err(|e| e.to_string())?;
            continue;
        }
        if resp_op == OP_CLOSE {
            let msg = resp
                .pointer("/data/message")
                .or_else(|| resp.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Discord closed IPC connection");
            return Err(format!("Discord IPC closed: {msg}"));
        }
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
        return Ok(());
    }
    Err("Discord IPC sent too many ping frames without replying".to_owned())
}

fn snapshot_state(guard: &DiscordRpcState) -> DiscordRpcStatus {
    DiscordRpcStatus {
        enabled: guard.settings.enabled,
        connected: guard.settings.enabled && guard.connected,
        client_id: guard.settings.client_id.clone(),
        show_timestamps: guard.settings.show_timestamps,
        current_activity: guard.current_activity.clone(),
        last_error: guard.last_error.clone(),
    }
}

#[cfg(all(test, windows))]
mod windows_pipe_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ServerOptions;

    fn test_pipe_name(suffix: &str) -> String {
        format!(
            r"\\.\pipe\streambert-test-discord-ipc-{}-{suffix}",
            std::process::id()
        )
    }

    #[tokio::test]
    async fn test_windows_named_pipe_read_timeout_enforced() {
        let pipe_name = test_pipe_name("timeout");
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
            .expect("create named pipe server");

        let server_task = tokio::spawn(async move {
            server.connect().await.expect("accept client");
            let mut buf = [0_u8; 256];
            let _ = server.read(&mut buf).await;
            // Hold pipe open without replying so client read_frame hits timeout.
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let name_for_client = pipe_name.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut tx = connect_windows_pipes_with_timeout(
                vec![name_for_client],
                Duration::from_millis(200),
            )
            .expect("connect pipe");
            let frame = encode_ipc_frame(OP_HANDSHAKE, &build_handshake_payload("123")).unwrap();
            tx.write_all(&frame).expect("write handshake");
            tx.read_frame()
        })
        .await
        .expect("join blocking");

        let err = res.expect_err("stalled server must trigger read timeout");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        server_task.abort();
    }

    #[tokio::test]
    async fn test_windows_named_pipe_roundtrip_succeeds() {
        let pipe_name = test_pipe_name("roundtrip");
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
            .expect("create named pipe server");

        let server_task = tokio::spawn(async move {
            server.connect().await.expect("accept client");
            let (_op, _req) = read_async_ipc_frame(&mut server).await.expect("read req");
            let reply = encode_ipc_frame(OP_FRAME, &json!({ "evt": "READY" })).unwrap();
            server.write_all(&reply).await.expect("write reply");
            server.flush().await.expect("flush reply");
            let mut eof = [0_u8; 1];
            let _ = server.read(&mut eof).await;
        });

        let name_for_client = pipe_name.clone();
        let (op, payload) = tokio::task::spawn_blocking(move || {
            let mut tx = connect_windows_pipes_with_timeout(vec![name_for_client], IPC_IO_TIMEOUT)
                .expect("connect pipe");
            let frame = encode_ipc_frame(OP_HANDSHAKE, &build_handshake_payload("123")).unwrap();
            tx.write_all(&frame).expect("write handshake");
            tx.read_frame().expect("read reply")
        })
        .await
        .expect("join blocking");

        assert_eq!(op, OP_FRAME);
        assert_eq!(payload["evt"], "READY");
        let _ = server_task.await;
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::time::Duration;

    struct RecordingTransport {
        frames: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    impl DiscordIpcTransport for RecordingTransport {
        fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
            let (op, payload) = decode_ipc_frame(buf).map_err(|err| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string())
            })?;
            if op == OP_FRAME {
                self.frames.lock().unwrap().push(payload);
            }
            Ok(())
        }

        fn read_frame(&mut self) -> std::io::Result<(u32, serde_json::Value)> {
            Ok((1, json!({ "evt": "READY" })))
        }
    }

    fn activity(details: &str) -> DiscordActivity {
        DiscordActivity {
            details: details.to_owned(),
            state: None,
            large_text: None,
            large_image: None,
            small_image: None,
            small_text: None,
            start_timestamp: None,
            end_timestamp: None,
        }
    }

    #[test]
    fn test_concurrent_update_activity_old_request_cannot_overwrite_newer() {
        let (paused_tx, paused_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        *PRE_IO_TEST_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(move || {
            let _ = paused_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
        }));

        let frames = Arc::new(Mutex::new(Vec::new()));
        let mgr = Arc::new(DiscordRpcManager::new(DiscordRpcSettings {
            enabled: true,
            client_id: "999888777".to_owned(),
            show_timestamps: true,
        }));

        let frames_old = Arc::clone(&frames);
        let mgr_old = Arc::clone(&mgr);
        let old_handle = std::thread::spawn(move || {
            mgr_old.update_activity_with_connector(activity("Old Show"), move || {
                Ok(Box::new(RecordingTransport { frames: frames_old }))
            })
        });

        paused_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("old update should pause before IPC I/O");

        let frames_new = Arc::clone(&frames);
        let newer = mgr.update_activity_with_connector(activity("New Show"), move || {
            Ok(Box::new(RecordingTransport { frames: frames_new }))
        });
        assert!(newer.connected);
        assert_eq!(
            newer.current_activity.as_ref().map(|a| a.details.as_str()),
            Some("New Show")
        );

        let _ = release_tx.send(());
        let old_status = old_handle.join().unwrap();

        let sent_details: Vec<String> = frames
            .lock()
            .unwrap()
            .iter()
            .map(|payload| {
                payload["args"]["activity"]["details"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            sent_details,
            vec!["New Show".to_owned()],
            "superseded request must not write stale activity to Discord"
        );
        assert_eq!(
            mgr.status()
                .current_activity
                .as_ref()
                .map(|a| a.details.as_str()),
            Some("New Show")
        );
        assert_eq!(
            old_status
                .current_activity
                .as_ref()
                .map(|a| a.details.as_str()),
            Some("New Show"),
            "superseded call must report the newest committed activity"
        );
    }
}
