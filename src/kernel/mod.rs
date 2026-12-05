//! Find which Python kernel to run a notebook with.
//!
//! cellwire doesn't ship Python: it uses a kernel you already have. In order:
//! 1. an explicit Python (`--python` / `CELLWIRE_PYTHON`) that has `ipykernel` installed,
//! 2. the kernelspec named in the notebook (e.g. "python3"), found the same way Jupyter finds it.

mod interrupt;
pub mod session;

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub use session::Kernel;

/// How to start a kernel: the command line, with `{connection_file}` as a placeholder.
#[derive(Debug, Clone)]
pub struct Launcher {
    pub name: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    /// From the kernelspec: "signal" (default) or "message".
    pub interrupt_mode: String,
}

impl Launcher {
    /// Run `python -m ipykernel_launcher` with a specific interpreter.
    pub fn python(python: impl AsRef<Path>) -> Self {
        Launcher {
            name: "python3".into(),
            argv: vec![
                python.as_ref().display().to_string(),
                "-m".into(),
                "ipykernel_launcher".into(),
                "-f".into(),
                "{connection_file}".into(),
            ],
            env: vec![],
            interrupt_mode: "signal".into(),
        }
    }

    /// Look up an installed kernelspec by name, the same way Jupyter does.
    pub async fn from_kernelspec(name: &str) -> Result<Self> {
        let spec = jupyter_zmq_client::find_kernelspec_with_jupyter_paths(name).await.with_context(|| {
            format!("no Jupyter kernel named \"{name}\" is installed. \
                     Install one with `python -m pip install ipykernel`, \
                     or point cellwire at a Python that has it: --python path\\to\\python.exe")
        })?;
        let k = spec.kernelspec;
        anyhow::ensure!(!k.argv.is_empty(), "kernel \"{name}\" has an empty command line");
        Ok(Launcher {
            name: name.to_string(),
            argv: k.argv,
            env: k.env.map(|e| e.into_iter().collect()).unwrap_or_default(),
            interrupt_mode: k.interrupt_mode.unwrap_or_else(|| "signal".into()),
        })
    }

    /// Pick a kernel: explicit Python first, then the notebook's kernelspec, then "python3".
    pub async fn choose(explicit_python: Option<PathBuf>, notebook_kernel: Option<&str>) -> Result<Self> {
        let explicit = explicit_python.or_else(|| std::env::var_os("CELLWIRE_PYTHON").map(PathBuf::from));
        if let Some(py) = explicit {
            return Ok(Self::python(py));
        }
        Self::from_kernelspec(notebook_kernel.unwrap_or("python3")).await
    }
}
