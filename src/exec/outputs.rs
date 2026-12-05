//! Turn kernel messages into nbformat v4 outputs, the way Jupyter's front end does:
//! consecutive stream chunks merge, `clear_output` empties (now or before the next output),
//! and `update_display_data` rewrites the output that owns that display id.

use base64::Engine;
use jupyter_protocol::media::{serialize_media_for_notebook, Media};
use jupyter_protocol::{JupyterMessageContent, Stdio};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Collector {
    outputs: Vec<Value>,
    /// display_id → index into outputs, for update_display_data.
    displays: HashMap<String, usize>,
    clear_on_next: bool,
    error: Option<(String, String)>,
}

impl Collector {
    pub fn push(&mut self, content: JupyterMessageContent) {
        match content {
            JupyterMessageContent::StreamContent(s) => {
                let name = match s.name { Stdio::Stdout => "stdout", Stdio::Stderr => "stderr" };
                self.before_output();
                // Jupyter appends to the previous output if it's the same stream.
                if let Some(last) = self.outputs.last_mut()
                    && last["output_type"] == "stream" && last["name"] == name {
                        let text = crate::nbformat::joined_text(&last["text"]) + &s.text;
                        last["text"] = crate::nbformat::split_lines(&text);
                        return;
                    }
                self.outputs.push(json!({"name": name, "output_type": "stream",
                                         "text": crate::nbformat::split_lines(&s.text)}));
            }
            JupyterMessageContent::DisplayData(d) => {
                self.before_output();
                let id = d.transient.and_then(|t| t.display_id);
                self.outputs.push(json!({"data": media_json(&d.data), "metadata": d.metadata,
                                         "output_type": "display_data"}));
                if let Some(id) = id {
                    self.displays.insert(id, self.outputs.len() - 1);
                }
            }
            JupyterMessageContent::ExecuteResult(r) => {
                self.before_output();
                self.outputs.push(json!({"data": media_json(&r.data),
                                         "execution_count": r.execution_count.value(),
                                         "metadata": r.metadata, "output_type": "execute_result"}));
            }
            JupyterMessageContent::ErrorOutput(e) => {
                self.before_output();
                self.error = Some((e.ename.clone(), e.evalue.clone()));
                self.outputs.push(json!({"ename": e.ename, "evalue": e.evalue,
                                         "output_type": "error", "traceback": e.traceback}));
            }
            JupyterMessageContent::UpdateDisplayData(u) => {
                if let Some(&i) = u.transient.display_id.as_ref().and_then(|id| self.displays.get(id))
                    && let Some(out) = self.outputs.get_mut(i) {
                        out["data"] = media_json(&u.data);
                        out["metadata"] = Value::Object(u.metadata);
                    }
            }
            JupyterMessageContent::ClearOutput(c) => {
                if c.wait {
                    self.clear_on_next = true;
                } else {
                    self.clear();
                }
            }
            // execute_input echoes the code; widgets/comms aren't supported in v1.
            _ => {}
        }
    }

    /// An error produced by cellwire itself (e.g. a timeout), shaped like a kernel error.
    pub fn push_error(&mut self, ename: &str, evalue: &str, traceback: Vec<String>) {
        self.push(JupyterMessageContent::ErrorOutput(jupyter_protocol::ErrorOutput {
            ename: ename.to_string(),
            evalue: evalue.to_string(),
            traceback,
        }));
    }

    fn before_output(&mut self) {
        if self.clear_on_next {
            self.clear();
            self.clear_on_next = false;
        }
    }

    fn clear(&mut self) {
        self.outputs.clear();
        self.displays.clear();
    }

    /// (outputs, decoded images, (ename, evalue) of the error if any)
    pub fn finish(self) -> (Vec<Value>, Vec<Image>, Option<(String, String)>) {
        let images = self.outputs.iter().filter_map(|o| o.get("data")).flat_map(decode_images).collect();
        (self.outputs, images, self.error)
    }
}

/// A MIME bundle in notebook form (text split into lines), via jupyter-protocol's own serializer.
fn media_json(media: &Media) -> Value {
    struct AsNotebook<'a>(&'a Media);
    impl serde::Serialize for AsNotebook<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            serialize_media_for_notebook(self.0, s)
        }
    }
    let v = serde_json::to_value(AsNotebook(media)).unwrap_or_else(|_| Value::Object(Map::new()));
    // Sort keys so the output is stable (the serializer uses a HashMap).
    match v {
        Value::Object(m) => {
            let mut keys: Vec<_> = m.into_iter().collect();
            keys.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(keys.into_iter().collect())
        }
        other => other,
    }
}

fn decode_images(data: &Value) -> Vec<Image> {
    let mut out = Vec::new();
    for mime in ["image/png", "image/jpeg", "image/gif"] {
        if let Some(b64) = data.get(mime) {
            let text = crate::nbformat::joined_text(b64);
            let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(clean) {
                out.push(Image { mime, bytes });
            }
        }
    }
    out
}
