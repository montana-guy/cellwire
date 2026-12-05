//! Print notebooks and outputs in a terminal.

use crate::nbformat::{CellKind, Notebook};
use owo_colors::OwoColorize;
use serde_json::Value;
use std::io::IsTerminal;

/// Colors only when writing to a real terminal and NO_COLOR isn't set.
pub struct Painter {
    color: bool,
}

macro_rules! style {
    ($name:ident, $method:ident) => {
        pub fn $name(&self, s: &str) -> String {
            if self.color { s.$method().to_string() } else { s.to_string() }
        }
    };
}

impl Painter {
    pub fn for_terminal() -> Self {
        Painter { color: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() }
    }
    style!(bold, bold);
    style!(dim, dimmed);
    style!(red, red);
    style!(green, green);
    style!(yellow, yellow);
    style!(cyan, cyan);
    style!(magenta, magenta);

    /// Kernel tracebacks carry their own ANSI colors; drop them when we're not coloring.
    pub fn ansi(&self, s: &str) -> String {
        if self.color {
            return s.to_string();
        }
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' && chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }
}

pub fn print_notebook(nb: &Notebook, outputs: bool, p: &Painter) {
    for (i, cell) in nb.cells().iter().enumerate() {
        match cell.kind() {
            CellKind::Markdown => {
                for line in cell.source().lines() {
                    if line.starts_with('#') {
                        println!("{}", p.bold(line));
                    } else {
                        println!("{line}");
                    }
                }
            }
            CellKind::Code => {
                let label = match cell.execution_count() {
                    Some(n) => format!("In [{n}]:"),
                    None => "In [ ]:".to_string(),
                };
                println!("{}", p.cyan(&label));
                for line in cell.source().lines() {
                    println!("  {} {}", p.dim("│"), line);
                }
                if outputs {
                    let raw: Vec<Value> = cell.raw().get("outputs").and_then(Value::as_array).cloned().unwrap_or_default();
                    print_outputs(&raw, p, "  ");
                }
            }
            CellKind::Raw => {
                for line in cell.source().lines() {
                    println!("{}", p.dim(line));
                }
            }
            CellKind::Other => println!("{}", p.dim(&format!("[cell {}: unknown type]", i + 1))),
        }
        println!();
    }
}

/// Print nbformat outputs. Error tracebacks already contain the kernel's own ANSI colors.
pub fn print_outputs(outputs: &[Value], p: &Painter, indent: &str) {
    for o in outputs {
        match o["output_type"].as_str() {
            Some("stream") => {
                let text = crate::nbformat::joined_text(&o["text"]);
                for line in text.lines() {
                    if o["name"] == "stderr" { println!("{indent}{}", p.red(line)); } else { println!("{indent}{line}"); }
                }
            }
            Some("execute_result") | Some("display_data") => {
                let data = &o["data"];
                let mut shown = false;
                for (mime, value) in data.as_object().into_iter().flatten() {
                    if let Some(desc) = describe_image(mime, value) {
                        println!("{indent}{}", p.magenta(&desc));
                        shown = true;
                    }
                }
                if !shown {
                    if let Some(text) = data.get("text/plain") {
                        let label = o["execution_count"].as_i64().map(|n| format!("Out[{n}]: ")).unwrap_or_default();
                        for (i, line) in crate::nbformat::joined_text(text).lines().enumerate() {
                            let prefix = if i == 0 { label.clone() } else { " ".repeat(label.len()) };
                            println!("{indent}{}{line}", p.dim(&prefix));
                        }
                    } else if let Some(m) = data.as_object().and_then(|m| m.keys().next()) {
                        println!("{indent}{}", p.dim(&format!("[{m}]")));
                    }
                }
            }
            Some("error") => {
                let tb: Vec<&str> = o["traceback"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                if tb.is_empty() {
                    println!("{indent}{}", p.red(&format!("{}: {}", o["ename"].as_str().unwrap_or(""), o["evalue"].as_str().unwrap_or(""))));
                } else {
                    for chunk in tb {
                        for line in p.ansi(chunk).lines() {
                            println!("{indent}{line}");
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// "[image/png 640×480, 23.1 KB]" for image outputs.
fn describe_image(mime: &str, value: &Value) -> Option<String> {
    if !mime.starts_with("image/") || mime == "image/svg+xml" {
        return None;
    }
    use base64::Engine;
    let b64: String = crate::nbformat::joined_text(value).chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let size = if bytes.len() >= 1024 { format!("{:.1} KB", bytes.len() as f64 / 1024.0) } else { format!("{} B", bytes.len()) };
    let dims = (mime == "image/png" && bytes.len() >= 24 && bytes.starts_with(b"\x89PNG"))
        .then(|| {
            let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
            let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
            Some(format!("{w}×{h}, "))
        })
        .flatten()
        .unwrap_or_default();
    Some(format!("[{mime} {dims}{size}]"))
}
