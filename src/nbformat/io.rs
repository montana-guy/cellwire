//! Load and save `.ipynb` files exactly the way Jupyter writes them.
//!
//! nbformat writes `json.dumps(nb, indent=1, sort_keys=True, separators=(",", ": "),
//! ensure_ascii=False)` plus a trailing newline, in text mode (so `\r\n` on Windows).
//! We reproduce that byte for byte, keep each number's original text, and keep the
//! file's line endings and BOM, so an unchanged notebook saves to identical bytes.

use super::Notebook;
use anyhow::{Context, Result};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

const BOM: &str = "\u{feff}";

pub fn from_str(text: &str) -> Result<Notebook> {
    let had_bom = text.starts_with(BOM);
    let body = text.strip_prefix(BOM).unwrap_or(text);
    let line_ending = if body.contains("\r\n") { LineEnding::CrLf } else { LineEnding::Lf };
    let root: Value = serde_json::from_str(body).context("not valid JSON")?;
    let obj = root.as_object().context("a notebook must be a JSON object")?;
    let major = obj.get("nbformat").and_then(Value::as_u64).context("missing \"nbformat\" version")?;
    anyhow::ensure!(major == 4, "only nbformat v4 is supported (this file is v{major}); open and resave it in Jupyter to upgrade");
    anyhow::ensure!(obj.get("cells").is_some_and(Value::is_array), "missing \"cells\" list");
    Ok(Notebook { root, line_ending, had_bom })
}

pub fn to_string(nb: &Notebook) -> String {
    let mut out = String::with_capacity(4096);
    if nb.had_bom {
        out.push_str(BOM);
    }
    write_value(&mut out, &nb.root, 0);
    out.push('\n');
    if nb.line_ending == LineEnding::CrLf {
        // Safe: raw newlines only appear between JSON tokens; inside strings they're escaped.
        out = out.replace('\n', "\r\n");
    }
    out
}

pub fn load(path: impl AsRef<Path>) -> Result<Notebook> {
    let path = path.as_ref();
    let text = fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    from_str(&text).with_context(|| format!("{} is not a usable notebook", path.display()))
}

/// Save atomically: write a temp file next to the target, then rename over it,
/// so a crash mid-save never leaves a half-written notebook.
pub fn save(nb: &Notebook, path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    let tmp = path.with_extension("ipynb.cellwire-tmp");
    {
        let mut f = fs::File::create(&tmp).with_context(|| format!("could not write {}", tmp.display()))?;
        f.write_all(to_string(nb).as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("could not replace {}", path.display()))?;
    Ok(())
}

/// Python's json.dumps(indent=1, sort_keys=True, separators=(",", ": "), ensure_ascii=False).
fn write_value(out: &mut String, v: &Value, depth: usize) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        // With arbitrary_precision this is the number's original text from the file.
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_value(out, item, depth + 1);
            }
            newline(out, depth);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            // Python sorts by code point; Rust's str ordering on UTF-8 is the same order.
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_string(out, k);
                out.push_str(": ");
                write_value(out, &map[*k], depth + 1);
            }
            newline(out, depth);
            out.push('}');
        }
    }
}

fn newline(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push(' ');
    }
}

/// Python's escaping with ensure_ascii=False: only quote, backslash and control characters.
fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}
