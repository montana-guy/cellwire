<p align="center"><img src="docs/banner.webp" alt="cellwire: run notebooks without a server or a browser" width="100%"></p>

# cellwire

**Run Jupyter notebooks without a server or a browser.** One 3.8 MB Rust binary that reads
your `.ipynb` files, runs them on the Python kernel you already have, and saves the results.

```
$ cellwire run analysis.ipynb
cellwire analysis.ipynb · kernel python ready in 1.5s
  [1/10] cell 2 ✓ 0.02s
  [2/10] cell 3 ✓ 0.01s
  …
✓ saved analysis.out.ipynb · 2.7s total
```

## How fast

Same 10-cell notebook (math, loops, text, a matplotlib chart), same Python, same kernel,
5 interleaved runs each on a Windows PC. Every output notebook was checked for correct
results before its time counted ([`scripts/benchmark.py`](scripts/benchmark.py)):

| Tool | Median | |
|---|---|---|
| **cellwire run** | **2.70 s** | |
| papermill 2.7.0 | 6.05 s | 2.2× slower |
| jupyter nbconvert 7.17.2 `--execute` | 7.28 s | 2.7× slower |

All three start the same Python kernel (~1.5–2.5 s of each run). cellwire's lead is
everything around it: no Python orchestration layer to import and run.

And compared with opening a notebook in Jupyter itself (measured on the same PC):

| | Jupyter Notebook 7.6.6 | cellwire |
|---|---|---|
| Install | **207 MB** (~90 Python packages) | **3.8 MB**, one file (plus `ipykernel` in your Python) |
| Server start, first run | **10.6–12.7 s** | no server |
| Memory beyond the kernel | **~112 MB** server + up to **~700 MB** browser tab | no server, no browser |

<details><summary>How Jupyter was measured</summary>

Fresh virtualenv with `notebook` 7.6.6, `jupyter_server` 2.21.1, `ipykernel` 7.4.0 on Python 3.12.
Install size = that env minus an empty env. Startup = time until `/api/status` answers, 2 sessions
(repeat runs varied from 3 to 11 s). Memory = private bytes (Task Manager "Commit size"), after
opening a notebook and loading the page in a fresh headless Edge. In an everyday browser, part
of a tab's memory is shared with other tabs. The kernel itself (~60 MB) is the same for both.
</details>

## Use it

```bash
cellwire run notebook.ipynb                  # runs every cell → notebook.out.ipynb
cellwire run notebook.ipynb --inplace        # overwrite the original
cellwire run notebook.ipynb -o result.ipynb
cellwire run notebook.ipynb --timeout 120    # per-cell limit in seconds (default 600, 0 = none)
cellwire run notebook.ipynb --allow-errors   # keep going after a failing cell
cellwire show notebook.ipynb                 # print cells and outputs in the terminal
cellwire check notebook.ipynb                # verify a byte-identical round trip
```

It uses the kernel named in the notebook (found the same way Jupyter finds it), or any Python
with `ipykernel`: `--python path/to/python` or `CELLWIRE_PYTHON`. Exit code is 0 if every cell
succeeded, 1 if one failed or timed out, 2 for other errors, so it drops straight into CI.

## What makes it solid

- **Byte-identical files.** Saves exactly the way Jupyter does: sorted keys, 1-space indent,
  original number formatting, `\r\n` on Windows, unknown fields kept. Load-and-save changes
  nothing; outputs pass Jupyter's own `nbformat` validator.
- **Never hangs.** Every wait has a deadline and watches the kernel process. A kernel that crashes
  on startup is reported in under a second with its error output. `input()` raises instead of
  waiting forever.
- **Real interrupts.** A cell over its time limit gets `interrupt_request`, then an OS-level
  interrupt (the Win32 event Jupyter itself uses, or `SIGINT`), then a fresh kernel. An
  interrupted cell keeps the kernel and its variables, and what it printed is kept.
  On Windows, Python can't wake `time.sleep()` for an interrupt (Jupyter can't either), so a
  sleeping cell gets the restart instead of hanging.
- **No orphans.** The kernel exits if cellwire dies, and temp files are always cleaned up.
- **Output like Jupyter's.** Streams merge, `clear_output` and display updates work, images
  are decoded, errors keep their full traceback.

## Status

- [x] Read/write `.ipynb` byte-identically
- [x] Start and talk to your Python kernel
- [x] Run cells: all output types, time limits, interrupts, restarts
- [x] CLI: `run`, `show`, `check`
- [ ] Native window (egui, no web view)
- [ ] Rich outputs in the window: tables, charts, markdown rendering

## Build and test

```bash
cargo build --release
CELLWIRE_TEST_PYTHON=/path/to/python cargo test -- --test-threads=1
```

Without `CELLWIRE_TEST_PYTHON`, the real-kernel tests are skipped. CI runs everything on Linux,
macOS and Windows. `tests/fixtures/*.ipynb` are written by the real `nbformat` library
(`tests/fixtures/make_fixtures.py`).

---

<sub>Part of the wire series: <a href="https://github.com/montana-guy/failwire">failwire</a> ·
<a href="https://github.com/montana-guy/leakwire">leakwire</a> ·
<a href="https://github.com/montana-guy/snoopwire">snoopwire</a></sub>

*Jupyter is a trademark of LF Charities, used here only to describe compatibility. cellwire is
not affiliated with Project Jupyter.*
