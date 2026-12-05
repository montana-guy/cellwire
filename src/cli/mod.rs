//! The `cellwire` command line.

mod render;

use crate::exec::{CellStatus, ExecOptions, TimedOut};
use crate::kernel::{Kernel, Launcher};
use crate::nbformat::{self, CellKind};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use render::Painter;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(name = "cellwire", version, about = "Open and run Jupyter notebooks without a server or a browser.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run every code cell and save the notebook with fresh outputs.
    Run {
        /// The notebook to run.
        notebook: PathBuf,
        /// Where to save (default: NAME.out.ipynb next to the original).
        #[arg(short, long, conflicts_with = "inplace")]
        output: Option<PathBuf>,
        /// Overwrite the original notebook with the results.
        #[arg(long)]
        inplace: bool,
        /// Per-cell time limit in seconds; 0 = no limit.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// Keep going after a cell raises an error.
        #[arg(long)]
        allow_errors: bool,
        /// Python interpreter to use (must have ipykernel). Also: CELLWIRE_PYTHON.
        #[arg(long)]
        python: Option<PathBuf>,
        /// Kernelspec name to use instead of the notebook's (e.g. python3).
        #[arg(long)]
        kernel: Option<String>,
        /// Don't print cell outputs while running, only progress.
        #[arg(short, long)]
        quiet: bool,
    },
    /// Print a notebook's cells and outputs in the terminal.
    Show {
        notebook: PathBuf,
        /// Hide outputs, show only the cells.
        #[arg(long)]
        no_outputs: bool,
    },
    /// Check that cellwire reads and writes a notebook byte-for-byte (changes nothing).
    Check { notebook: PathBuf },
}

/// Entry point for the binary. Returns the process exit code.
pub fn main() -> i32 {
    let cli = Cli::parse();
    let painter = Painter::for_terminal();
    let result = match cli.command {
        Command::Run { notebook, output, inplace, timeout, allow_errors, python, kernel, quiet } => {
            let out = if inplace { notebook.clone() } else { output.unwrap_or_else(|| default_output(&notebook)) };
            let opts = RunOptions {
                exec: ExecOptions {
                    timeout: (timeout > 0).then(|| Duration::from_secs(timeout)),
                    ..ExecOptions::default()
                },
                allow_errors,
                python,
                kernel,
                quiet,
            };
            tokio::runtime::Runtime::new()
                .context("could not start the async runtime")
                .and_then(|rt| rt.block_on(run(&notebook, &out, opts, &painter)))
        }
        Command::Show { notebook, no_outputs } => show(&notebook, !no_outputs, &painter).map(|_| 0),
        Command::Check { notebook } => check(&notebook),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{} {e:#}", painter.red("error:"));
            2
        }
    }
}

pub struct RunOptions {
    pub exec: ExecOptions,
    pub allow_errors: bool,
    pub python: Option<PathBuf>,
    pub kernel: Option<String>,
    pub quiet: bool,
}

fn default_output(notebook: &Path) -> PathBuf {
    let stem = notebook.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "notebook".into());
    notebook.with_file_name(format!("{stem}.out.ipynb"))
}

/// Run all code cells in order. Saves whatever ran, even if a cell fails.
/// Exit code: 0 = all cells ok, 1 = a cell failed or timed out.
pub async fn run(path: &Path, out: &Path, opts: RunOptions, p: &Painter) -> Result<i32> {
    let began = Instant::now();
    let mut nb = nbformat::load(path)?;
    let kernel_name = opts.kernel.clone().or_else(|| nb.kernel_name().map(str::to_string));
    let launcher = Launcher::choose(opts.python.clone(), kernel_name.as_deref()).await?;
    let mut kernel = Kernel::start(launcher).await?;
    eprintln!("{} {} · kernel {} ready in {:.1}s", p.magenta("cellwire"), path.display(),
              kernel.info.language_info.name, kernel.startup.as_secs_f64());

    let code_cells: Vec<(usize, String)> = nb.cells().iter().enumerate()
        .filter(|(_, c)| c.kind() == CellKind::Code)
        .map(|(i, c)| (i, c.source()))
        .collect();
    let total = code_cells.len();
    let mut failed = false;

    for (n, (index, source)) in code_cells.into_iter().enumerate() {
        let r = kernel.execute_with(&source, opts.exec).await;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                // The kernel itself died or stopped answering: save what we have and stop.
                eprintln!("  {} cell {} {e:#}", p.red("✗"), index + 1);
                failed = true;
                break;
            }
        };
        let mark = match (&r.status, r.timed_out) {
            (_, Some(TimedOut::KernelRestarted)) => p.red("⏱ timed out, kernel restarted"),
            (_, Some(_)) => p.yellow("⏱ timed out, interrupted"),
            (CellStatus::Ok, None) => p.green("✓"),
            (CellStatus::Error { ename, .. }, None) => p.red(&format!("✗ {ename}")),
            (CellStatus::Aborted, None) => p.yellow("skipped"),
        };
        eprintln!("  [{}/{}] cell {} {} {}", n + 1, total, index + 1, mark, p.dim(&format!("{:.2}s", r.duration.as_secs_f64())));
        if !opts.quiet {
            render::print_outputs(&r.outputs, p, "        ");
        }
        let ok = r.status == CellStatus::Ok;
        nb.set_outputs(index, r.outputs, r.execution_count)?;
        if !ok {
            failed = true;
            if !opts.allow_errors {
                eprintln!("  {}", p.dim("stopping at the first error (use --allow-errors to keep going)"));
                break;
            }
        }
    }

    let _ = kernel.shutdown().await;
    nbformat::save(&nb, out)?;
    eprintln!("{} saved {} · {:.1}s total", if failed { p.yellow("!") } else { p.green("✓") },
              out.display(), began.elapsed().as_secs_f64());
    Ok(if failed { 1 } else { 0 })
}

fn show(path: &Path, outputs: bool, p: &Painter) -> Result<()> {
    let nb = nbformat::load(path)?;
    render::print_notebook(&nb, outputs, p);
    Ok(())
}

fn check(path: &Path) -> Result<i32> {
    let nb = nbformat::load(path)?;
    let original = std::fs::read(path)?;
    let identical = nbformat::io::to_string(&nb).as_bytes() == original.as_slice();
    let cells = nb.cells();
    let count = |k| cells.iter().filter(|c| c.kind() == k).count();
    println!("{}: nbformat {}.{}, {} cells ({} code, {} markdown, {} raw), kernel {}",
             path.display(), nb.version().0, nb.version().1, cells.len(), count(CellKind::Code),
             count(CellKind::Markdown), count(CellKind::Raw), nb.kernel_name().unwrap_or("?"));
    println!("round-trip: {}", if identical { "byte-identical ✓" } else { "DIFFERENT (please report this file)" });
    Ok(if identical { 0 } else { 1 })
}
