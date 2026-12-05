//! Load → save must give back the exact same bytes Jupyter wrote.

use cellwire::nbformat::{self, io, CellKind, LineEnding, Output};
use std::path::PathBuf;

const FIXTURES: [&str; 4] = ["small.ipynb", "medium.ipynb", "large.ipynb", "kitchen_sink.ipynb"];

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
}

fn bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

fn assert_same(name: &str, original: &[u8], saved: &[u8]) {
    if original != saved {
        let at = original.iter().zip(saved).position(|(a, b)| a != b).unwrap_or(original.len().min(saved.len()));
        let ctx = |b: &[u8]| String::from_utf8_lossy(&b[at.saturating_sub(40)..(at + 40).min(b.len())]).into_owned();
        panic!("{name}: first difference at byte {at} (lengths {} vs {})\n  jupyter:  {:?}\n  cellwire: {:?}",
            original.len(), saved.len(), ctx(original), ctx(saved));
    }
}

#[test]
fn every_fixture_round_trips_byte_identical() {
    for name in FIXTURES {
        let original = bytes(name);
        let nb = io::from_str(std::str::from_utf8(&original).unwrap()).unwrap();
        assert_same(name, &original, io::to_string(&nb).as_bytes());
    }
}

#[test]
fn round_trips_through_real_files() {
    let dir = std::env::temp_dir().join(format!("cellwire-rt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in FIXTURES {
        let out = dir.join(name);
        nbformat::save(&nbformat::load(fixture(name)).unwrap(), &out).unwrap();
        assert_same(name, &bytes(name), &std::fs::read(&out).unwrap());
        assert!(!out.with_extension("ipynb.cellwire-tmp").exists(), "temp file left behind");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn keeps_unix_line_endings_and_bom() {
    // Same notebook as Jupyter would write it on macOS/Linux (\n), and with a UTF-8 BOM.
    let crlf = String::from_utf8(bytes("kitchen_sink.ipynb")).unwrap();
    let lf = crlf.replace("\r\n", "\n");
    let nb = io::from_str(&lf).unwrap();
    assert_eq!(nb.line_ending(), LineEnding::Lf);
    assert_eq!(io::to_string(&nb), lf);
    let bom = format!("\u{feff}{lf}");
    assert_eq!(io::to_string(&io::from_str(&bom).unwrap()), bom);
}

#[test]
fn unknown_fields_survive() {
    let nb = nbformat::load(fixture("kitchen_sink.ipynb")).unwrap();
    let saved = io::to_string(&nb);
    for must_keep in ["future_field_from_some_extension", "my_extension", "1e-05", "-0.0", "🚀", "漢字", "مرحبا", "\\u001b[31m"] {
        assert!(saved.contains(must_keep), "lost {must_keep:?}");
    }
}

#[test]
fn typed_views_read_cells_and_outputs() {
    let nb = nbformat::load(fixture("kitchen_sink.ipynb")).unwrap();
    assert_eq!(nb.version().0, 4);
    assert_eq!(nb.kernel_name(), Some("python3"));
    let cells = nb.cells();
    let kinds: Vec<CellKind> = cells.iter().map(|c| c.kind()).collect();
    assert_eq!(kinds, [CellKind::Markdown, CellKind::Raw, CellKind::Code, CellKind::Code, CellKind::Code, CellKind::Code]);
    assert!(cells[0].source().starts_with("# Ünïcödé"));
    assert!(cells.iter().all(|c| c.id().is_some()), "nbformat 4.5 cells have ids");
    assert_eq!(cells[4].execution_count(), None);

    match &cells[2].outputs()[0] {
        Output::Error { ename, evalue, traceback } => {
            assert_eq!(*ename, "ZeroDivisionError");
            assert_eq!(*evalue, "division by zero");
            assert_eq!(traceback.len(), 2);
        }
        other => panic!("expected an error output, got {other:?}"),
    }
    match &cells[3].outputs()[0] {
        Output::Data { data, execution_count } => {
            assert_eq!(*execution_count, Some(3));
            assert!(data.contains_key("text/html"));
        }
        other => panic!("expected execute_result, got {other:?}"),
    }
    let large = nbformat::load(fixture("large.ipynb")).unwrap();
    let images = large.cells().iter().flat_map(|c| c.outputs())
        .filter(|o| matches!(o, Output::Data { data, .. } if data.contains_key("image/png"))).count();
    let in_file = String::from_utf8(bytes("large.ipynb")).unwrap().matches("\"image/png\"").count();
    assert!(images > 0);
    assert_eq!(images, in_file, "every image in the file should be visible through the typed view");
}

#[test]
fn editing_outputs_changes_only_that_cell() {
    let mut nb = nbformat::load(fixture("small.ipynb")).unwrap();
    let before = io::to_string(&nb);
    let new = serde_json::json!({"output_type": "stream", "name": "stdout", "text": nbformat::split_lines("hi\nthere\n")});
    nb.set_outputs(1, vec![new], Some(42)).unwrap();
    let after = io::to_string(&nb);
    assert_ne!(before, after);
    let reloaded = io::from_str(&after).unwrap();
    assert_eq!(reloaded.cells()[1].execution_count(), Some(42));
    assert!(matches!(&reloaded.cells()[1].outputs()[0], Output::Stream { text, .. } if text == "hi\nthere\n"));
    assert!(nb.set_outputs(0, vec![], None).is_err(), "cell 0 is markdown");
}

#[test]
fn rejects_non_notebooks_clearly() {
    assert!(io::from_str("not json").is_err());
    assert!(io::from_str("[]").is_err());
    let v3 = io::from_str(r#"{"nbformat": 3, "nbformat_minor": 0, "worksheets": []}"#).unwrap_err();
    assert!(format!("{v3:#}").contains("only nbformat v4"));
}
