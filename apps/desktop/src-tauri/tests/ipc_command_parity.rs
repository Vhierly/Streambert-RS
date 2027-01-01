use std::collections::{BTreeMap, BTreeSet};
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

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn skip_comment(source: &str, index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if index + 1 >= bytes.len() || bytes[index] != b'/' {
        return None;
    }
    match bytes[index + 1] {
        b'/' => {
            let mut idx = index + 2;
            while idx < bytes.len() && bytes[idx] != b'\n' {
                idx += 1;
            }
            Some(idx)
        }
        b'*' => {
            let mut idx = index + 2;
            while idx + 1 < bytes.len() && !(bytes[idx] == b'*' && bytes[idx + 1] == b'/') {
                idx += 1;
            }
            assert!(idx + 1 < bytes.len(), "unterminated block comment");
            Some(idx + 2)
        }
        _ => None,
    }
}

fn skip_ws_comments(source: &str, mut index: usize) -> usize {
    let bytes = source.as_bytes();
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if let Some(next) = skip_comment(source, index) {
            index = next;
            continue;
        }
        break;
    }
    index
}

fn skip_rust_string_literal(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let quote = bytes[start];
    let mut idx = start + 1;
    while idx < bytes.len() {
        if bytes[idx] == b'\\' {
            idx += 2;
            continue;
        }
        if bytes[idx] == quote {
            return idx + 1;
        }
        idx += 1;
    }
    panic!("unterminated string literal at byte {start}");
}

fn rust_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let mut idx = start + 1;
    if bytes.get(idx) == Some(&b'\\') {
        idx += 1;
        while idx < bytes.len() && idx < start + 10 {
            if bytes[idx] == b'\'' {
                return Some(idx + 1);
            }
            idx += 1;
        }
        return None;
    }
    if bytes.get(idx + 1) == Some(&b'\'') {
        Some(idx + 2)
    } else {
        None
    }
}

fn find_matching_rust_container(source: &str, open_index: usize) -> usize {
    let bytes = source.as_bytes();
    let expected = match bytes[open_index] {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        other => panic!("unsupported container opener byte {other}"),
    };
    let mut stack = vec![expected];
    let mut idx = open_index + 1;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if byte == b'"' {
            idx = skip_rust_string_literal(source, idx);
            continue;
        }
        if byte == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, idx) {
                idx = end;
                continue;
            }
        }
        if let Some(next) = skip_comment(source, idx) {
            idx = next;
            continue;
        }
        match byte {
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b')' | b']' | b'}' => {
                let expected_close = stack.pop().expect("unbalanced Rust container");
                assert_eq!(
                    byte, expected_close,
                    "mismatched Rust delimiter at byte {idx}"
                );
                if stack.is_empty() {
                    return idx + 1;
                }
            }
            _ => {}
        }
        idx += 1;
    }
    panic!("unterminated Rust container starting at byte {open_index}");
}

fn skip_ts_string_literal(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let quote = bytes[start];
    let mut idx = start + 1;
    while idx < bytes.len() {
        if bytes[idx] == b'\\' {
            idx += 2;
            continue;
        }
        if bytes[idx] == quote {
            return idx + 1;
        }
        idx += 1;
    }
    panic!("unterminated TS string literal at byte {start}");
}

fn find_matching_ts_container(source: &str, open_index: usize) -> usize {
    let bytes = source.as_bytes();
    let expected = match bytes[open_index] {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        other => panic!("unsupported TS container opener byte {other}"),
    };
    let mut stack = vec![expected];
    let mut idx = open_index + 1;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if matches!(byte, b'"' | b'\'' | b'`') {
            idx = skip_ts_string_literal(source, idx);
            continue;
        }
        if let Some(next) = skip_comment(source, idx) {
            idx = next;
            continue;
        }
        match byte {
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b')' | b']' | b'}' => {
                let expected_close = stack.pop().expect("unbalanced TS container");
                assert_eq!(
                    byte, expected_close,
                    "mismatched TS delimiter at byte {idx}"
                );
                if stack.is_empty() {
                    return idx + 1;
                }
            }
            _ => {}
        }
        idx += 1;
    }
    panic!("unterminated TS container starting at byte {open_index}");
}

fn find_matching_angle(source: &str, open_index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut idx = open_index;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if matches!(byte, b'"' | b'\'' | b'`') {
            idx = skip_ts_string_literal(source, idx);
            continue;
        }
        if let Some(next) = skip_comment(source, idx) {
            idx = next;
            continue;
        }
        match byte {
            b'<' => depth += 1,
            b'>' if idx > 0 && bytes[idx - 1] == b'=' => {}
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return idx + 1;
                }
            }
            _ => {}
        }
        idx += 1;
    }
    panic!("unterminated generic argument list starting at byte {open_index}");
}

fn split_top_level_commas(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut stack: Vec<u8> = Vec::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if matches!(byte, b'"' | b'\'' | b'`') {
            idx = skip_ts_string_literal(source, idx);
            continue;
        }
        if let Some(next) = skip_comment(source, idx) {
            idx = next;
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => stack.push(byte),
            b')' | b']' | b'}' => {
                let opener = match byte {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if stack.last() == Some(&opener) {
                    stack.pop();
                }
            }
            b',' if stack.is_empty() => {
                parts.push(&source[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    parts.push(&source[start..]);
    parts
}

fn split_rust_top_level_commas(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut stack: Vec<u8> = Vec::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if byte == b'"' {
            idx = skip_rust_string_literal(source, idx);
            continue;
        }
        if byte == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, idx) {
                idx = end;
                continue;
            }
        }
        if let Some(next) = skip_comment(source, idx) {
            idx = next;
            continue;
        }
        match byte {
            b'<' | b'(' | b'[' | b'{' => stack.push(byte),
            b'>' | b')' | b']' | b'}' if stack.last().is_some() => {
                stack.pop();
            }
            b',' if stack.is_empty() => {
                parts.push(&source[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    parts.push(&source[start..]);
    parts
}

#[derive(Default)]
struct CommandArgumentOptions {
    rename: Option<String>,
    snake_case: bool,
}

fn parse_command_argument_options(attribute: &str) -> CommandArgumentOptions {
    let rest = attribute
        .strip_prefix("tauri::command")
        .expect("command attribute must start with tauri::command");
    let mut options = CommandArgumentOptions::default();
    let trimmed = rest.trim_start();
    if !trimmed.starts_with('(') {
        return options;
    }
    let open = attribute.len() - trimmed.len();
    let close = find_matching_rust_container(attribute, open);
    let content = &attribute[open + 1..close - 1];
    let bytes = content.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        idx = skip_ws_comments(content, idx);
        if idx >= bytes.len() {
            break;
        }
        if !is_ident_start(bytes[idx]) {
            idx += 1;
            continue;
        }
        let ident_start = idx;
        idx += 1;
        while idx < bytes.len() && is_ident_continue(bytes[idx]) {
            idx += 1;
        }
        let ident = &content[ident_start..idx];
        if ident != "rename" && ident != "rename_all" {
            continue;
        }
        idx = skip_ws_comments(content, idx);
        assert_eq!(
            bytes.get(idx),
            Some(&b'='),
            "expected '=' after {ident} in #[tauri::command(...)]"
        );
        idx = skip_ws_comments(content, idx + 1);
        assert_eq!(
            bytes.get(idx),
            Some(&b'"'),
            "expected string literal after {ident} ="
        );
        let end = skip_rust_string_literal(content, idx);
        let value = &content[idx + 1..end - 1];
        if ident == "rename" {
            options.rename = Some(value.to_owned());
        } else {
            match value {
                "camelCase" => options.snake_case = false,
                "snake_case" => options.snake_case = true,
                other => panic!("unsupported #[tauri::command(rename_all = {other:?})]"),
            }
        }
        idx = end;
    }
    options
}

fn is_injected_command_arg(ty: &str) -> bool {
    let head = ty.split('<').next().unwrap_or(ty).trim();
    let last = head.rsplit("::").next().unwrap_or(head).trim();
    matches!(
        last,
        "State" | "AppHandle" | "Window" | "WebviewWindow" | "Webview"
    )
}

fn lower_camel_case(ident: &str) -> String {
    let mut out = String::with_capacity(ident.len());
    for (index, segment) in ident.split('_').filter(|s| !s.is_empty()).enumerate() {
        if index == 0 {
            out.push_str(&segment.to_ascii_lowercase());
        } else {
            let mut chars = segment.chars();
            if let Some(first) = chars.next() {
                out.extend(first.to_uppercase());
                out.extend(chars.flat_map(|ch| ch.to_lowercase()));
            }
        }
    }
    out
}

fn command_argument_key(param: &str, snake_case: bool) -> String {
    if snake_case {
        param.to_ascii_lowercase()
    } else {
        lower_camel_case(param)
    }
}

fn boundary_after(source: &str, index: usize) -> bool {
    source
        .as_bytes()
        .get(index)
        .is_none_or(|byte| !is_ident_continue(*byte))
}

fn parse_command_argument_contracts(source: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut contracts = BTreeMap::new();
    let mut cursor = 0usize;
    while let Some(rel) = source[cursor..].find("#[tauri::command") {
        let attr_start = cursor + rel;
        let after_marker = attr_start + "#[tauri::command".len();
        if !boundary_after(source, after_marker) {
            cursor = after_marker;
            continue;
        }
        let attr_end = find_matching_rust_container(source, attr_start + 1);
        let attr_inner = &source[attr_start + 2..attr_end - 1];
        let options = parse_command_argument_options(attr_inner);

        let mut idx = attr_end;
        loop {
            idx = skip_ws_comments(source, idx);
            if source[idx..].starts_with("#[") {
                idx = find_matching_rust_container(source, idx + 1);
                continue;
            }
            if source[idx..].starts_with("pub") && boundary_after(source, idx + 3) {
                idx += 3;
                idx = skip_ws_comments(source, idx);
                if source[idx..].starts_with('(') {
                    idx = find_matching_rust_container(source, idx);
                }
                continue;
            }
            if source[idx..].starts_with("async") && boundary_after(source, idx + 5) {
                idx += 5;
                continue;
            }
            if source[idx..].starts_with("unsafe") && boundary_after(source, idx + 6) {
                idx += 6;
                continue;
            }
            break;
        }
        idx = skip_ws_comments(source, idx);
        assert!(
            source[idx..].starts_with("fn") && boundary_after(source, idx + 2),
            "expected fn after #[tauri::command] near byte {idx}"
        );
        idx = skip_ws_comments(source, idx + 2);
        let name_start = idx;
        assert!(
            source
                .as_bytes()
                .get(idx)
                .is_some_and(|byte| is_ident_start(*byte)),
            "expected function name after fn near byte {idx}"
        );
        idx += 1;
        while idx < source.len() && is_ident_continue(source.as_bytes()[idx]) {
            idx += 1;
        }
        let fn_name = source[name_start..idx].to_owned();
        while idx < source.len() && source.as_bytes()[idx] != b'(' {
            idx += 1;
        }
        assert!(idx < source.len(), "missing parameter list for {fn_name}");
        let params_end = find_matching_rust_container(source, idx);
        let params = &source[idx + 1..params_end - 1];
        let mut args = BTreeSet::new();
        for param in split_rust_top_level_commas(params) {
            let param = param.trim();
            if param.is_empty()
                || param == "self"
                || param.starts_with("&self")
                || param.starts_with("&mut self")
                || param.starts_with("mut self")
            {
                continue;
            }
            let (raw_name, raw_type) = param
                .split_once(':')
                .unwrap_or_else(|| panic!("malformed parameter {param:?} in {fn_name}"));
            let name = raw_name.trim().trim_start_matches("mut ").trim();
            let ty = raw_type.trim();
            if is_injected_command_arg(ty) {
                continue;
            }
            args.insert(command_argument_key(name, options.snake_case));
        }
        let command_name = options.rename.unwrap_or(fn_name);
        assert!(
            contracts.insert(command_name.clone(), args).is_none(),
            "duplicate command argument contract: {command_name}"
        );
        cursor = params_end;
    }
    contracts
}

fn parse_ts_object_literal_keys(source: &str, open_index: usize) -> (BTreeSet<String>, usize) {
    let close = find_matching_ts_container(source, open_index);
    let inner = &source[open_index + 1..close - 1];
    let mut keys = BTreeSet::new();
    for raw in split_top_level_commas(inner) {
        let prop = raw.trim();
        if prop.is_empty() {
            continue;
        }
        let bytes = prop.as_bytes();
        assert!(
            !prop.starts_with("..."),
            "spread properties are unsupported in IPC argument contract: {prop:?}"
        );
        let key = if matches!(bytes[0], b'"' | b'\'') {
            let end = skip_ts_string_literal(prop, 0);
            let key = prop[1..end - 1].to_owned();
            let idx = skip_ws_comments(prop, end);
            assert_eq!(
                bytes.get(idx),
                Some(&b':'),
                "expected ':' after quoted property key in {prop:?}"
            );
            key
        } else {
            assert!(
                is_ident_start(bytes[0]),
                "unexpected IPC argument property syntax: {prop:?}"
            );
            let mut idx = 1;
            while idx < bytes.len() && is_ident_continue(bytes[idx]) {
                idx += 1;
            }
            let key = prop[..idx].to_owned();
            let after = skip_ws_comments(prop, idx);
            if after < bytes.len() {
                assert_eq!(
                    bytes[after], b':',
                    "expected ':' after shorthand or property key in {prop:?}"
                );
            }
            key
        };
        keys.insert(key);
    }
    (keys, close)
}

fn resolve_ts_identifier_keys(
    source: &str,
    identifier: &str,
    identifier_use: usize,
) -> BTreeSet<String> {
    let bytes = source.as_bytes();
    let mut declaration_open = None;
    let mut idx = 0usize;
    while idx < identifier_use {
        idx = skip_ws_comments(source, idx);
        if idx >= identifier_use {
            break;
        }
        let byte = bytes[idx];
        if matches!(byte, b'"' | b'\'' | b'`') {
            idx = skip_ts_string_literal(source, idx);
            continue;
        }
        if !is_ident_start(byte) {
            idx += 1;
            continue;
        }
        let start = idx;
        idx += 1;
        while idx < bytes.len() && is_ident_continue(bytes[idx]) {
            idx += 1;
        }
        let word = &source[start..idx];
        if !matches!(word, "const" | "let" | "var") {
            continue;
        }
        let mut name_idx = skip_ws_comments(source, idx);
        let name_start = name_idx;
        if name_idx >= bytes.len() || !is_ident_start(bytes[name_idx]) {
            continue;
        }
        name_idx += 1;
        while name_idx < bytes.len() && is_ident_continue(bytes[name_idx]) {
            name_idx += 1;
        }
        if &source[name_start..name_idx] != identifier {
            continue;
        }
        let mut scan = skip_ws_comments(source, name_idx);
        while scan < identifier_use && bytes[scan] != b'=' {
            let current = bytes[scan];
            if matches!(current, b'"' | b'\'' | b'`') {
                scan = skip_ts_string_literal(source, scan);
                continue;
            }
            if let Some(next) = skip_comment(source, scan) {
                scan = next;
                continue;
            }
            scan += 1;
        }
        assert!(
            scan < identifier_use && bytes[scan] == b'=',
            "declaration for IPC argument variable {identifier} must have an initializer"
        );
        let open = skip_ws_comments(source, scan + 1);
        assert_eq!(
            bytes.get(open),
            Some(&b'{'),
            "IPC argument variable {identifier} must be initialized with an object literal"
        );
        declaration_open = Some(open);
        break;
    }
    let open = declaration_open.unwrap_or_else(|| {
        panic!("could not resolve IPC argument variable {identifier} at byte {identifier_use}")
    });
    let (mut keys, _) = parse_ts_object_literal_keys(source, open);

    let mut search = 0usize;
    while let Some(rel) = source[search..].find(identifier) {
        let use_idx = search + rel;
        search = use_idx + identifier.len();
        let before_ok =
            use_idx == 0 || (!is_ident_continue(bytes[use_idx - 1]) && bytes[use_idx - 1] != b'.');
        let after_idx = use_idx + identifier.len();
        if !before_ok || bytes.get(after_idx) != Some(&b'.') {
            continue;
        }
        let mut prop_idx = after_idx + 1;
        if prop_idx >= bytes.len() || !is_ident_start(bytes[prop_idx]) {
            continue;
        }
        let prop_start = prop_idx;
        prop_idx += 1;
        while prop_idx < bytes.len() && is_ident_continue(bytes[prop_idx]) {
            prop_idx += 1;
        }
        let prop = &source[prop_start..prop_idx];
        let after_prop = skip_ws_comments(source, prop_idx);
        if bytes.get(after_prop) == Some(&b'=') && bytes.get(after_prop + 1) != Some(&b'=') {
            keys.insert(prop.to_owned());
        }
    }
    keys
}

fn parse_ts_argument_expression(
    source: &str,
    index: usize,
    invocation_start: usize,
) -> (BTreeSet<String>, usize) {
    let bytes = source.as_bytes();
    match bytes.get(index) {
        Some(&b'{') => parse_ts_object_literal_keys(source, index),
        Some(byte) if is_ident_start(*byte) => {
            let mut idx = index + 1;
            while idx < bytes.len() && is_ident_continue(bytes[idx]) {
                idx += 1;
            }
            let identifier = &source[index..idx];
            let keys = resolve_ts_identifier_keys(source, identifier, invocation_start);
            (keys, idx)
        }
        other => panic!("unsupported IPC argument expression at byte {index}: {other:?}"),
    }
}

fn parse_frontend_invocation_arguments(source: &str) -> BTreeMap<String, BTreeSet<String>> {
    let bytes = source.as_bytes();
    let mut invocations = BTreeMap::new();
    let mut cursor = 0usize;
    while let Some(rel) = source[cursor..].find("invoke") {
        let start = cursor + rel;
        if start > 0 && is_ident_continue(bytes[start - 1]) {
            cursor = start + "invoke".len();
            continue;
        }
        let after_ident = start + "invoke".len();
        if !boundary_after(source, after_ident) {
            cursor = after_ident;
            continue;
        }
        let mut idx = skip_ws_comments(source, after_ident);
        if bytes.get(idx) == Some(&b'<') {
            idx = skip_ws_comments(source, find_matching_angle(source, idx));
        }
        if bytes.get(idx) != Some(&b'(') {
            cursor = after_ident;
            continue;
        }
        idx = skip_ws_comments(source, idx + 1);
        assert!(
            matches!(bytes.get(idx), Some(b'"') | Some(b'\'')),
            "expected command string literal in invoke() near byte {idx}"
        );
        let end = skip_ts_string_literal(source, idx);
        let command = source[idx + 1..end - 1].to_owned();
        let mut next = skip_ws_comments(source, end);
        let mut args = BTreeSet::new();
        let after_call = if bytes.get(next) == Some(&b')') {
            next + 1
        } else {
            assert_eq!(
                bytes.get(next),
                Some(&b','),
                "expected ',' after command name {command} near byte {next}"
            );
            next = skip_ws_comments(source, next + 1);
            if bytes.get(next) == Some(&b')') {
                next + 1
            } else {
                let (keys, arg_end) = parse_ts_argument_expression(source, next, start);
                args = keys;
                let mut close = skip_ws_comments(source, arg_end);
                if bytes.get(close) == Some(&b',') {
                    close = skip_ws_comments(source, close + 1);
                }
                assert_eq!(
                    bytes.get(close),
                    Some(&b')'),
                    "expected ')' after invoke({command}) arguments near byte {close}"
                );
                close + 1
            }
        };
        assert!(
            invocations.insert(command.clone(), args).is_none(),
            "duplicate invoke command in ipc.ts: {command}"
        );
        cursor = after_call;
    }
    invocations
}

fn check_ipc_argument_contracts(
    commands_source: &str,
    ipc_source: &str,
) -> Result<(), Vec<String>> {
    let commands = parse_command_argument_contracts(commands_source);
    let invocations = parse_frontend_invocation_arguments(ipc_source);
    let mut errors = Vec::new();

    for (command, expected) in &commands {
        match invocations.get(command) {
            None => errors.push(format!(
                "Tauri command `{command}` has no invoke() call in ipc.ts"
            )),
            Some(actual) => {
                let missing = set_diff(expected, actual);
                let unexpected = set_diff(actual, expected);
                if !missing.is_empty() || !unexpected.is_empty() {
                    errors.push(format!(
                        "IPC argument mismatch for `{command}`: missing {missing:?}, unexpected {unexpected:?} (Rust expects {expected:?}, ipc.ts passes {actual:?})"
                    ));
                }
            }
        }
    }
    for command in invocations.keys() {
        if !commands.contains_key(command) {
            errors.push(format!(
                "ipc.ts invokes `{command}` which has no #[tauri::command] contract"
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[test]
fn frontend_ipc_argument_keys_match_rust_command_signatures() {
    let commands_rs = read_source("src/commands.rs");
    let ipc_ts = read_source("../src/lib/ipc.ts");

    let commands = parse_command_argument_contracts(&commands_rs);
    let invocations = parse_frontend_invocation_arguments(&ipc_ts);
    assert!(
        commands.len() >= 90,
        "expected the full command set from commands.rs, parsed {}",
        commands.len()
    );

    let save_watch = commands
        .get("save_watch_progress")
        .expect("save_watch_progress contract");
    for key in [
        "mediaKind",
        "tmdbId",
        "season",
        "episode",
        "positionSecs",
        "durationSecs",
        "title",
        "posterPath",
        "backdropPath",
        "episodeName",
        "imdbId",
        "anilistId",
        "isAnime",
        "totalEpisodes",
    ] {
        assert!(
            save_watch.contains(key),
            "save_watch_progress contract missing {key}: {save_watch:?}"
        );
    }
    assert!(invocations
        .get("save_watch_progress")
        .expect("save_watch_progress invocation")
        .contains("totalEpisodes"));
    assert!(invocations
        .get("confirm_app_exit")
        .expect("confirm_app_exit invocation")
        .contains("pauseDownloads"));

    if let Err(errors) = check_ipc_argument_contracts(&commands_rs, &ipc_ts) {
        panic!(
            "frontend IPC argument keys drifted from Rust command signatures:\n{}",
            errors.join("\n")
        );
    }
}

#[test]
fn ipc_argument_contract_checker_detects_key_and_rename_drift() {
    let commands = r#"
#[tauri::command]
pub async fn sample_cmd(state: State<'_, AppState>, today_ymd: Option<String>) {}

#[tauri::command(rename_all = "snake_case")]
async fn snake_cmd(app: tauri::AppHandle, addon_id: String) {}

#[tauri::command(rename = "renamed_cmd")]
fn internal_cmd(token: String) {}
"#;
    let good_ipc = r#"
invoke<void>("sample_cmd", { todayYmd: null });
invoke<void>("snake_cmd", { addon_id: "x" });
invoke<void>("renamed_cmd", { token: "t" });
"#;
    assert_eq!(check_ipc_argument_contracts(commands, good_ipc), Ok(()));

    let camel_on_snake_command = r#"
invoke<void>("snake_cmd", { addonId: "x" });
"#;
    let errors = check_ipc_argument_contracts(commands, camel_on_snake_command)
        .expect_err("rename_all = snake_case must reject camelCase keys");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("snake_cmd") && error.contains("addon_id")),
        "unexpected errors: {errors:?}"
    );

    let wrong_argument_key = r#"
invoke<void>("sample_cmd", { today_ymd: null });
"#;
    let errors = check_ipc_argument_contracts(commands, wrong_argument_key)
        .expect_err("snake_case key must not satisfy default camelCase contract");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("sample_cmd") && error.contains("todayYmd")),
        "unexpected errors: {errors:?}"
    );

    let missing_and_extra = r#"
invoke<void>("sample_cmd", { todayYmd: null, today_ymd: null });
"#;
    let errors = check_ipc_argument_contracts(commands, missing_and_extra)
        .expect_err("unexpected extra argument must be reported");
    assert!(
        errors.iter().any(|error| error.contains("unexpected")),
        "unexpected errors: {errors:?}"
    );
}
