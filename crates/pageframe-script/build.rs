use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const JS_FILES: &[&str] = &[
    "geometry.js",
    "runtime/bootstrap/canvas.js",
    "runtime/bootstrap/css.js",
    "runtime/bootstrap/dom_exception.js",
    "runtime/bootstrap/element_interfaces.js",
    "runtime/bootstrap/elements.js",
    "runtime/bootstrap/event_source.js",
    "runtime/bootstrap/events.js",
    "runtime/bootstrap/events_ext.js",
    "runtime/bootstrap/fetch.js",
    "runtime/bootstrap/fonts.js",
    "runtime/bootstrap/interfaces.js",
    "runtime/bootstrap/ipc.js",
    "runtime/bootstrap/lazy.js",
    "runtime/bootstrap/location.js",
    "runtime/bootstrap/media.js",
    "runtime/bootstrap/mutation_observer.js",
    "runtime/bootstrap/node_constants.js",
    "runtime/bootstrap/observers.js",
    "runtime/bootstrap/style.js",
    "runtime/bootstrap/stylesheets.js",
    "runtime/bootstrap/url_search_params.js",
    "runtime/bootstrap/web_apis.js",
    "runtime/bootstrap/window.js",
];

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set"));
    let src_root = manifest_dir.join("src");
    let mut stdout = io::stdout().lock();

    for rel_path in JS_FILES {
        let src_path = src_root.join(rel_path);
        writeln!(stdout, "cargo:rerun-if-changed=src/{rel_path}")
            .expect("write cargo rerun directive");
        let source = fs::read_to_string(&src_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", src_path.display()));
        let compacted = compact_js(rel_path, &source);
        let dst_path = out_dir.join(rel_path);
        write_compacted(&dst_path, &compacted);
    }
}

fn write_compacted(dst_path: &Path, content: &str) {
    if let Some(parent) = dst_path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|err| panic!("failed to create {}: {err}", parent.display()));
    }
    fs::write(dst_path, content)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", dst_path.display()));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    Code,
    String(u8),
    Template,
    BlockComment,
}

struct ScanState {
    mode: ScanMode,
    template_expr_depths: Vec<usize>,
    line_continued: bool,
    regex_allowed: bool,
}

impl ScanState {
    fn new() -> Self {
        Self {
            mode: ScanMode::Code,
            template_expr_depths: Vec::new(),
            line_continued: false,
            regex_allowed: true,
        }
    }

    fn preserve_verbatim(&self) -> bool {
        matches!(self.mode, ScanMode::Template | ScanMode::String(_))
            || !self.template_expr_depths.is_empty()
            || self.line_continued
    }
}

/// Compact embedded JavaScript safely line by line: drop blank lines, drop
/// full-line `//` comments, and trim leading/trailing horizontal whitespace
/// outside multi-line template literals, string continuations, and nested
/// template expressions. Never modifies code tokens, strings, or regex
/// literals.
fn compact_js(rel_path: &str, source: &str) -> String {
    let mut compacted = String::with_capacity(source.len());
    let mut state = ScanState::new();

    for raw_line in source.lines() {
        let line = raw_line.trim_end_matches('\r');
        if state.preserve_verbatim() {
            compacted.push_str(line);
            compacted.push('\n');
            scan_line(rel_path, line, &mut state);
            continue;
        }
        let trimmed = line.trim();
        if state.mode == ScanMode::BlockComment {
            if !trimmed.is_empty() {
                compacted.push_str(trimmed);
                compacted.push('\n');
                scan_line(rel_path, trimmed, &mut state);
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        compacted.push_str(trimmed);
        compacted.push('\n');
        scan_line(rel_path, trimmed, &mut state);
    }

    assert!(
        state.mode == ScanMode::Code
            && state.template_expr_depths.is_empty()
            && !state.line_continued,
        "unterminated JS literal or comment while compacting {rel_path}"
    );

    compacted
}

fn scan_line(rel_path: &str, line: &str, state: &mut ScanState) {
    state.line_continued = false;
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut escaped = false;

    while index < bytes.len() {
        match state.mode {
            ScanMode::BlockComment => {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    state.mode = ScanMode::Code;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            ScanMode::Template => {
                index = scan_template_step(bytes, index, &mut escaped, state);
            }
            ScanMode::String(quote) => {
                index = scan_string_step(bytes, index, quote, &mut escaped, state);
            }
            ScanMode::Code => {
                let Some(next) = scan_code_step(rel_path, line, bytes, index, state) else {
                    break;
                };
                index = next;
            }
        }
    }

    if matches!(state.mode, ScanMode::String(_)) && escaped {
        state.line_continued = true;
    }
}

fn scan_template_step(
    bytes: &[u8],
    index: usize,
    escaped: &mut bool,
    state: &mut ScanState,
) -> usize {
    let byte = bytes[index];
    if *escaped {
        *escaped = false;
        return index + 1;
    }
    if byte == b'\\' {
        *escaped = true;
        return index + 1;
    }
    if byte == b'`' {
        state.mode = ScanMode::Code;
        state.regex_allowed = false;
        return index + 1;
    }
    if byte == b'$' && bytes.get(index + 1) == Some(&b'{') {
        state.template_expr_depths.push(0);
        state.mode = ScanMode::Code;
        state.regex_allowed = true;
        return index + 2;
    }
    index + 1
}

fn scan_string_step(
    bytes: &[u8],
    index: usize,
    quote: u8,
    escaped: &mut bool,
    state: &mut ScanState,
) -> usize {
    let byte = bytes[index];
    if *escaped {
        *escaped = false;
        return index + 1;
    }
    if byte == b'\\' {
        *escaped = true;
        return index + 1;
    }
    if byte == quote {
        state.mode = ScanMode::Code;
        state.regex_allowed = false;
    }
    index + 1
}

fn scan_code_step(
    rel_path: &str,
    line: &str,
    bytes: &[u8],
    index: usize,
    state: &mut ScanState,
) -> Option<usize> {
    let byte = bytes[index];
    if byte.is_ascii_whitespace() {
        return Some(index + 1);
    }
    if byte == b'/' {
        if bytes.get(index + 1) == Some(&b'/') {
            return None;
        }
        if bytes.get(index + 1) == Some(&b'*') {
            state.mode = ScanMode::BlockComment;
            return Some(index + 2);
        }
        if state.regex_allowed {
            let next = scan_regex_literal(bytes, index)
                .unwrap_or_else(|| panic!("unterminated regex literal in {rel_path}: {line}"));
            state.regex_allowed = false;
            return Some(next);
        }
        state.regex_allowed = true;
        return Some(index + 1);
    }
    if byte == b'\'' || byte == b'"' {
        state.mode = ScanMode::String(byte);
        return Some(index + 1);
    }
    if byte == b'`' {
        state.mode = ScanMode::Template;
        return Some(index + 1);
    }
    if byte == b'{' {
        if let Some(depth) = state.template_expr_depths.last_mut() {
            *depth += 1;
        }
        state.regex_allowed = true;
        return Some(index + 1);
    }
    if byte == b'}' {
        if let Some(depth) = state.template_expr_depths.last_mut() {
            if *depth == 0 {
                state.template_expr_depths.pop();
                state.mode = ScanMode::Template;
                return Some(index + 1);
            }
            *depth -= 1;
        }
        state.regex_allowed = true;
        return Some(index + 1);
    }
    if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' {
        let mut end = index + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'$')
        {
            end += 1;
        }
        state.regex_allowed = is_regex_preceding_keyword(&line[index..end]);
        return Some(end);
    }
    if byte.is_ascii_digit() {
        let mut end = index + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'.' || bytes[end] == b'_')
        {
            end += 1;
        }
        state.regex_allowed = false;
        return Some(end);
    }
    if (byte == b'+' || byte == b'-') && bytes.get(index + 1) == Some(&byte) {
        state.regex_allowed = false;
        return Some(index + 2);
    }
    state.regex_allowed = !matches!(byte, b')' | b']');
    Some(index + 1)
}

fn is_regex_preceding_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "return"
            | "case"
            | "throw"
            | "typeof"
            | "void"
            | "delete"
            | "in"
            | "of"
            | "new"
            | "else"
            | "do"
            | "yield"
            | "await"
    )
}

fn scan_regex_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start + 1;
    let mut in_class = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'[' {
            in_class = true;
        } else if byte == b']' {
            in_class = false;
        } else if byte == b'/' && !in_class {
            return Some(index + 1);
        }
        index += 1;
    }
    None
}
