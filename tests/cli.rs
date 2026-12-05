//! The `cellwire` binary end to end. Real-kernel parts need CELLWIRE_TEST_PYTHON.

use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_cellwire");

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
}

fn workdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cellwire-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn python() -> Option<String> {
    let p = std::env::var("CELLWIRE_TEST_PYTHON").ok();
    if p.is_none() {
        eprintln!("skipping: set CELLWIRE_TEST_PYTHON to a Python with ipykernel");
    }
    p
}

fn cellwire(args: &[&str]) -> std::process::Output {
    Command::new(BIN).args(args).env("NO_COLOR", "1").output().unwrap()
}

#[test]
fn run_writes_a_new_file_and_leaves_the_original_alone() {
    let Some(py) = python() else { return };
    let d = workdir("run");
    let nb = d.join("medium.ipynb");
    std::fs::copy(fixture("medium.ipynb"), &nb).unwrap();
    let before = std::fs::read(&nb).unwrap();

    let out = cellwire(&["run", nb.to_str().unwrap(), "--python", &py, "--quiet"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read(&nb).unwrap(), before, "original must be untouched");

    let result = cellwire::nbformat::load(d.join("medium.out.ipynb")).unwrap();
    let code: Vec<_> = result.cells().into_iter().filter(|c| c.kind() == cellwire::nbformat::CellKind::Code).collect();
    assert!(code.iter().all(|c| !c.outputs().is_empty()), "every code cell has fresh output");
    let counts: Vec<i64> = code.iter().filter_map(|c| c.execution_count()).collect();
    assert_eq!(counts, (1..=code.len() as i64).collect::<Vec<_>>(), "execution counts are 1..n in order");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn errors_stop_the_run_unless_allowed_and_exit_code_is_1() {
    let Some(py) = python() else { return };
    let d = workdir("err");
    let nb = d.join("ks.ipynb");
    std::fs::copy(fixture("kitchen_sink.ipynb"), &nb).unwrap();

    let stop = cellwire(&["run", nb.to_str().unwrap(), "--python", &py, "-o", d.join("stop.ipynb").to_str().unwrap()]);
    assert_eq!(stop.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&stop.stderr).contains("stopping at the first error"));
    assert!(!String::from_utf8_lossy(&stop.stdout).contains("\x1b["), "no color codes when not a terminal");

    let go = cellwire(&["run", nb.to_str().unwrap(), "--python", &py, "--allow-errors", "--quiet",
                        "-o", d.join("go.ipynb").to_str().unwrap()]);
    assert_eq!(go.status.code(), Some(1), "still 1: a cell failed");
    let ran = cellwire::nbformat::load(d.join("go.ipynb")).unwrap();
    let last_code = ran.cells().into_iter().rev().find(|c| c.kind() == cellwire::nbformat::CellKind::Code).unwrap();
    assert!(last_code.execution_count().is_some(), "with --allow-errors the later cells ran too");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn inplace_overwrites_the_original() {
    let Some(py) = python() else { return };
    let d = workdir("inplace");
    let nb = d.join("small.ipynb");
    std::fs::copy(fixture("small.ipynb"), &nb).unwrap();
    let out = cellwire(&["run", nb.to_str().unwrap(), "--python", &py, "--inplace", "--quiet"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(!d.join("small.out.ipynb").exists());
    let first = cellwire::nbformat::load(&nb).unwrap().cells().into_iter()
        .find(|c| c.kind() == cellwire::nbformat::CellKind::Code).unwrap().execution_count();
    assert_eq!(first, Some(1));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn show_and_check_need_no_kernel() {
    let show = cellwire(&["show", fixture("kitchen_sink.ipynb").to_str().unwrap()]);
    assert_eq!(show.status.code(), Some(0));
    let text = String::from_utf8_lossy(&show.stdout);
    assert!(text.contains("In [2]:") && text.contains("ZeroDivisionError") && text.contains("🚀"));
    assert!(!text.contains("\x1b["), "no color codes when not a terminal");

    let large = cellwire(&["show", fixture("large.ipynb").to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&large.stdout).contains("[image/png 64×40,"), "images are summarized");

    let check = cellwire(&["check", fixture("large.ipynb").to_str().unwrap()]);
    assert_eq!(check.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&check.stdout).contains("byte-identical"));
}

#[test]
fn bad_input_gives_a_clear_error_and_exit_code_2() {
    let missing = cellwire(&["show", "does-not-exist.ipynb"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("could not read"));
}
