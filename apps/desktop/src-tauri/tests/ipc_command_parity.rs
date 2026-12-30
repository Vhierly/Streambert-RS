use std::collections::BTreeSet;
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_source(relative: &str) -> String {
    let path = manifest_dir().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// Collects every `#[tauri::command]` handler function declared in `commands.rs`.
fn parse_command_functions(source: &str) -> BTreeSet<String> {
    let mut commands = BTreeSet::new();
    let mut pending_command = false;
    let mut duplicate = None;

    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[tauri::command") {
            pending_command = true;
            continue;
        }
        if !pending_command || trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if let Some(after_fn) = trimmed.split_once("fn ").map(|(_, rest)| rest) {
            let name = after_fn
                .split(['(', '<', ' ', '\t'])
                .next()
                .unwrap_or("")
                .trim();
            if !name.is_empty() {
                if !commands.insert(name.to_owned()) {
                    duplicate = Some(name.to_owned());
                }
                pending_command = false;
            }
        }
    }

    assert!(
        duplicate.is_none(),
        "duplicate #[tauri::command] function: {duplicate:?}"
    );
    commands
}

/// Collects the `commands::name` entries registered in `tauri::generate_handler!`.
fn parse_registered_handlers(source: &str) -> BTreeSet<String> {
    let start = source
        .find("tauri::generate_handler![")
        .map(|idx| idx + "tauri::generate_handler![".len())
        .expect("lib.rs must contain tauri::generate_handler![");
    let rest = &source[start..];
    let end = rest.find(']').expect("generate_handler! must be closed");
    let mut handlers = BTreeSet::new();
    for token in rest[..end].split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let name = token
            .strip_prefix("commands::")
            .unwrap_or_else(|| panic!("unexpected generate_handler entry: {token}"));
        assert!(
            handlers.insert(name.to_owned()),
            "duplicate generate_handler entry: {name}"
        );
    }
    handlers
}

/// Collects string literal command names passed to `invoke<T>("name", ...)` in `ipc.ts`.
fn parse_frontend_invocations(source: &str) -> BTreeSet<String> {
    let mut commands = BTreeSet::new();
    let bytes = source.as_bytes();
    let marker = b"invoke<";
    let mut cursor = 0;

    while let Some(rel) = source[cursor..].find(std::str::from_utf8(marker).unwrap()) {
        let mut idx = cursor + rel + marker.len();
        let mut depth = 1usize;
        while idx < bytes.len() && depth > 0 {
            match bytes[idx] {
                b'<' => depth += 1,
                b'>' => depth -= 1,
                _ => {}
            }
            idx += 1;
        }
        assert_eq!(depth, 0, "unterminated invoke<...> in ipc.ts");

        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        assert_eq!(
            bytes.get(idx),
            Some(&b'('),
            "expected '(' after invoke<...> in ipc.ts"
        );
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        assert_eq!(
            bytes.get(idx),
            Some(&b'"'),
            "expected command string literal in ipc.ts invoke call"
        );
        idx += 1;
        let name_start = idx;
        while idx < bytes.len() && bytes[idx] != b'"' {
            idx += 1;
        }
        assert!(idx < bytes.len(), "unterminated command string in ipc.ts");
        let name = &source[name_start..idx];
        assert!(
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "unexpected Tauri command name in ipc.ts: {name:?}"
        );
        assert!(
            commands.insert(name.to_owned()),
            "duplicate Tauri command invocation in ipc.ts: {name}"
        );
        cursor = idx + 1;
    }

    commands
}

fn set_diff(left: &BTreeSet<String>, right: &BTreeSet<String>) -> Vec<String> {
    left.difference(right).cloned().collect()
}

#[test]
fn tauri_commands_registered_and_mirrored_in_frontend_ipc() {
    let commands_rs = read_source("src/commands.rs");
    let lib_rs = read_source("src/lib.rs");
    let ipc_ts = read_source("../src/lib/ipc.ts");

    let declared = parse_command_functions(&commands_rs);
    let registered = parse_registered_handlers(&lib_rs);
    let frontend = parse_frontend_invocations(&ipc_ts);

    assert!(
        !declared.is_empty() && !registered.is_empty() && !frontend.is_empty(),
        "parsers must find commands in commands.rs, lib.rs, and ipc.ts"
    );

    let missing_from_lib = set_diff(&declared, &registered);
    let unregistered_in_commands = set_diff(&registered, &declared);
    assert!(
        missing_from_lib.is_empty(),
        "commands.rs handlers missing from tauri::generate_handler!: {missing_from_lib:?}"
    );
    assert!(
        unregistered_in_commands.is_empty(),
        "generate_handler! entries without a #[tauri::command] function: {unregistered_in_commands:?}"
    );

    let missing_in_frontend = set_diff(&registered, &frontend);
    let stale_in_frontend = set_diff(&frontend, &registered);
    assert!(
        missing_in_frontend.is_empty(),
        "Tauri commands missing from apps/desktop/src/lib/ipc.ts: {missing_in_frontend:?}"
    );
    assert!(
        stale_in_frontend.is_empty(),
        "ipc.ts invoke() commands not registered in tauri::generate_handler!: {stale_in_frontend:?}"
    );

    assert_eq!(declared, registered);
    assert_eq!(registered, frontend);
}
