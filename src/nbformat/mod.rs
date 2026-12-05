//! Jupyter notebooks (nbformat v4).
//!
//! The notebook is kept as its raw JSON tree, so nothing cellwire doesn't understand
//! (extension metadata, future fields) can ever be lost. Typed views sit on top for
//! the rest of the program to read and edit cells.

pub mod io;

use serde_json::{Map, Value};

pub use io::{load, save, LineEnding};

/// A loaded notebook: the JSON tree plus how the file was laid out on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Notebook {
    pub(crate) root: Value,
    pub(crate) line_ending: LineEnding,
    pub(crate) had_bom: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Code,
    Markdown,
    Raw,
    /// A cell type from a future nbformat; preserved untouched.
    Other,
}

/// Read-only view of one cell.
#[derive(Debug, Clone, Copy)]
pub struct Cell<'a> {
    raw: &'a Map<String, Value>,
}

/// Read-only view of one output of a code cell.
#[derive(Debug, Clone)]
pub enum Output<'a> {
    Stream { name: &'a str, text: String },
    /// `display_data` and `execute_result`: a bundle of MIME types (text/plain, image/png…).
    Data { data: &'a Map<String, Value>, execution_count: Option<i64> },
    Error { ename: &'a str, evalue: &'a str, traceback: Vec<&'a str> },
    Other(&'a Value),
}

/// nbformat stores multi-line text either as one string or as a list of lines.
pub fn joined_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// Split text into nbformat's list-of-lines form (each line keeps its "\n").
pub fn split_lines(text: &str) -> Value {
    Value::Array(text.split_inclusive('\n').map(|l| Value::String(l.to_string())).collect())
}

impl Notebook {
    pub fn version(&self) -> (u64, u64) {
        let get = |k| self.root.get(k).and_then(Value::as_u64).unwrap_or(0);
        (get("nbformat"), get("nbformat_minor"))
    }

    pub fn metadata(&self) -> Option<&Map<String, Value>> {
        self.root.get("metadata").and_then(Value::as_object)
    }

    /// Kernel name from metadata.kernelspec.name, e.g. "python3".
    pub fn kernel_name(&self) -> Option<&str> {
        self.metadata()?.get("kernelspec")?.get("name")?.as_str()
    }

    pub fn cells(&self) -> Vec<Cell<'_>> {
        self.root.get("cells").and_then(Value::as_array).map(|cells| {
            cells.iter().filter_map(Value::as_object).map(|raw| Cell { raw }).collect()
        }).unwrap_or_default()
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Replace a code cell's outputs and execution count (what running a cell does).
    pub fn set_outputs(&mut self, index: usize, outputs: Vec<Value>, execution_count: Option<i64>) -> anyhow::Result<()> {
        let cell = self.root.get_mut("cells").and_then(Value::as_array_mut)
            .and_then(|c| c.get_mut(index)).and_then(Value::as_object_mut)
            .ok_or_else(|| anyhow::anyhow!("no cell at index {index}"))?;
        anyhow::ensure!(cell.get("cell_type").and_then(Value::as_str) == Some("code"), "cell {index} is not a code cell");
        cell.insert("outputs".into(), Value::Array(outputs));
        cell.insert("execution_count".into(), execution_count.map(Value::from).unwrap_or(Value::Null));
        Ok(())
    }
}

impl<'a> Cell<'a> {
    pub fn kind(&self) -> CellKind {
        match self.raw.get("cell_type").and_then(Value::as_str) {
            Some("code") => CellKind::Code,
            Some("markdown") => CellKind::Markdown,
            Some("raw") => CellKind::Raw,
            _ => CellKind::Other,
        }
    }

    pub fn id(&self) -> Option<&'a str> {
        self.raw.get("id").and_then(Value::as_str)
    }

    pub fn source(&self) -> String {
        self.raw.get("source").map(joined_text).unwrap_or_default()
    }

    pub fn execution_count(&self) -> Option<i64> {
        self.raw.get("execution_count").and_then(Value::as_i64)
    }

    pub fn outputs(&self) -> Vec<Output<'a>> {
        let Some(list) = self.raw.get("outputs").and_then(Value::as_array) else { return vec![] };
        list.iter().map(|o| {
            let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("");
            match o.get("output_type").and_then(Value::as_str) {
                Some("stream") => Output::Stream { name: s("name"), text: o.get("text").map(joined_text).unwrap_or_default() },
                Some("display_data") | Some("execute_result") => match o.get("data").and_then(Value::as_object) {
                    Some(data) => Output::Data { data, execution_count: o.get("execution_count").and_then(Value::as_i64) },
                    None => Output::Other(o),
                },
                Some("error") => Output::Error {
                    ename: s("ename"),
                    evalue: s("evalue"),
                    traceback: o.get("traceback").and_then(Value::as_array)
                        .map(|t| t.iter().filter_map(Value::as_str).collect()).unwrap_or_default(),
                },
                _ => Output::Other(o),
            }
        }).collect()
    }

    pub fn raw(&self) -> &'a Map<String, Value> {
        self.raw
    }
}
