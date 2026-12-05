//! Running cells on a real kernel. Needs CELLWIRE_TEST_PYTHON (a Python with ipykernel);
//! skipped with a note otherwise.

use cellwire::exec::CellStatus;
use cellwire::kernel::{Kernel, Launcher};
use serde_json::json;

async fn kernel() -> Option<Kernel> {
    let Ok(py) = std::env::var("CELLWIRE_TEST_PYTHON") else {
        eprintln!("skipping: set CELLWIRE_TEST_PYTHON to a Python with ipykernel");
        return None;
    };
    Some(Kernel::start(Launcher::python(py)).await.expect("kernel should start"))
}

#[tokio::test]
async fn print_hello_captures_stdout() {
    let Some(mut k) = kernel().await else { return };
    let r = k.execute("print(\"hello\")").await.unwrap();
    assert_eq!(r.status, CellStatus::Ok);
    assert_eq!(r.stream("stdout"), "hello\n");
    assert_eq!(r.outputs, vec![json!({"name": "stdout", "output_type": "stream", "text": ["hello\n"]})]);
    assert_eq!(r.execution_count, Some(1));
    k.shutdown().await.unwrap();
}

#[tokio::test]
async fn first_cell_output_is_never_lost() {
    // The iopub "slow joiner" race: run a fresh kernel's first cell several times over.
    for _ in 0..3 {
        let Some(mut k) = kernel().await else { return };
        let r = k.execute("print('first')").await.unwrap();
        assert_eq!(r.stream("stdout"), "first\n");
        k.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn outputs_of_every_kind() {
    let Some(mut k) = kernel().await else { return };

    // Consecutive prints merge into one stream output, like Jupyter.
    let r = k.execute("for i in range(3): print(i)").await.unwrap();
    assert_eq!(r.outputs.len(), 1);
    assert_eq!(r.outputs[0]["text"], json!(["0\n", "1\n", "2\n"]));

    // stdout and stderr stay separate.
    let r = k.execute("import sys; print('out'); print('err', file=sys.stderr)").await.unwrap();
    assert_eq!((r.stream("stdout").as_str(), r.stream("stderr").as_str()), ("out\n", "err\n"));

    // Last expression becomes execute_result.
    let r = k.execute("21 * 2").await.unwrap();
    assert_eq!(r.outputs[0]["output_type"], "execute_result");
    assert_eq!(r.outputs[0]["data"]["text/plain"], json!(["42"]));
    assert_eq!(r.outputs[0]["execution_count"], json!(3));

    // State carries over between cells.
    k.execute("x = 5").await.unwrap();
    let r = k.execute("x * 10").await.unwrap();
    assert_eq!(r.outputs[0]["data"]["text/plain"], json!(["50"]));

    // Errors: status, name, message and the full traceback.
    let r = k.execute("1/0").await.unwrap();
    assert_eq!(r.status, CellStatus::Error { ename: "ZeroDivisionError".into(), evalue: "division by zero".into() });
    let err = r.outputs.iter().find(|o| o["output_type"] == "error").expect("error output");
    assert!(err["traceback"].as_array().unwrap().len() >= 2);

    // Images: a PNG built in Python, displayed, then decoded back to identical bytes.
    let png_cell = r#"
import base64, struct, zlib
from IPython.display import Image, display
def chunk(t, d): return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
raw = b''.join(b'\x00' + bytes(v for px in range(8) for v in (px * 30, py * 30, 99)) for py in range(8))
png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 8, 8, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b'')
display(Image(data=png))
print(len(png))
"#;
    let r = k.execute(png_cell).await.unwrap();
    assert_eq!(r.status, CellStatus::Ok, "{:?}", r.outputs);
    assert_eq!(r.images.len(), 1);
    assert_eq!(r.images[0].mime, "image/png");
    assert!(r.images[0].bytes.starts_with(b"\x89PNG"));
    assert_eq!(r.images[0].bytes.len().to_string() + "\n", r.stream("stdout"));

    // clear_output(wait=True): only what comes after survives.
    let r = k.execute("from IPython.display import clear_output\nprint('old')\nclear_output(wait=True)\nprint('new')").await.unwrap();
    assert_eq!(r.stream("stdout"), "new\n");

    // input() must not hang: we don't accept typed input, so it raises.
    let r = tokio::time::timeout(std::time::Duration::from_secs(20), k.execute("input('name? ')")).await
        .expect("input() must not hang").unwrap();
    assert!(matches!(r.status, CellStatus::Error { .. }), "{:?}", r.status);

    k.shutdown().await.unwrap();
}

#[tokio::test]
async fn results_go_back_into_a_notebook() {
    let Some(mut k) = kernel().await else { return };
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/small.ipynb");
    let mut nb = cellwire::nbformat::load(&fixture).unwrap();
    let code_cells: Vec<(usize, String)> = nb.cells().iter().enumerate()
        .filter(|(_, c)| c.kind() == cellwire::nbformat::CellKind::Code)
        .map(|(i, c)| (i, c.source())).collect();
    for (i, src) in code_cells {
        let r = k.execute(&src).await.unwrap();
        nb.set_outputs(i, r.outputs, r.execution_count).unwrap();
    }
    let saved = cellwire::nbformat::io::to_string(&nb);
    let reloaded = cellwire::nbformat::io::from_str(&saved).unwrap();
    assert!(reloaded.cells().iter().any(|c| c.source().contains("print") && !c.outputs().is_empty()));
    k.shutdown().await.unwrap();
}
