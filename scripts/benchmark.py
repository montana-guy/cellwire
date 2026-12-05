"""Time `cellwire run` against `jupyter nbconvert --execute` and `papermill` on one notebook.

All three use the same Python and the same kernel, run the same 10-cell notebook, and every
output notebook is checked (every code cell must have its expected output) before a time counts.

    python scripts/benchmark.py --cellwire target/release/cellwire --runs 5

Run it with a Python that has ipykernel, nbconvert, papermill and matplotlib installed.
"""
import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

CELLS = [
    ("markdown", "# Benchmark notebook\nTen code cells: math, loops, text, data and a chart."),
    ("code", "x = 21 * 2\nx"),
    ("code", "for i in range(5):\n    print('line', i)"),
    ("code", "total = sum(i * i for i in range(100_000))\nprint(total)"),
    ("code", "words = 'the quick brown fox jumps over the lazy dog'.split()\nsorted(words, key=len)"),
    ("code", "data = {w: len(w) for w in words}\ndata"),
    ("code", "import math\n[round(math.sin(i / 10), 3) for i in range(8)]"),
    ("code", "fib = [0, 1]\nfor _ in range(30):\n    fib.append(fib[-1] + fib[-2])\nprint(fib[-1])"),
    ("code", "import matplotlib\nmatplotlib.use('Agg')\nimport matplotlib.pyplot as plt\n%matplotlib inline"),
    ("code", "fig, ax = plt.subplots(figsize=(4, 3))\nax.plot([i * i for i in range(20)])\nax.set_title('squares')\nplt.show()"),
    ("code", "print('done')"),
]


def make_notebook(path):
    cells = []
    for kind, src in CELLS:
        cell = {"cell_type": kind, "metadata": {}, "source": src}
        if kind == "code":
            cell.update(execution_count=None, outputs=[])
        cells.append(cell)
    nb = {"cells": cells, "nbformat": 4, "nbformat_minor": 5,
          "metadata": {"kernelspec": {"name": "python3", "display_name": "Python 3", "language": "python"}}}
    with open(path, "w", encoding="utf-8") as f:
        json.dump(nb, f, indent=1)


def check_output(path):
    """Every code cell ran, nothing errored, the chart is there. Returns an error string or None."""
    with open(path, encoding="utf-8") as f:
        nb = json.load(f)
    code = [c for c in nb["cells"] if c["cell_type"] == "code"]
    if any(o.get("output_type") == "error" for c in code for o in c.get("outputs", [])):
        return "a cell raised an error"
    empty = [i for i, c in enumerate(code) if not c.get("outputs") and i != 7]  # cell 8 (imports) prints nothing
    if empty:
        return f"code cells without output: {empty}"
    if not any("image/png" in o.get("data", {}) for c in code for o in c.get("outputs", [])):
        return "the matplotlib chart is missing"
    return None


def timed(cmd):
    t = time.perf_counter()
    r = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    elapsed = time.perf_counter() - t
    if r.returncode != 0:
        raise RuntimeError(f"{cmd[0]} failed ({r.returncode}):\n{r.stderr[-2000:]}")
    return elapsed


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cellwire", required=True, help="path to the cellwire binary")
    ap.add_argument("--runs", type=int, default=5)
    args = ap.parse_args()
    py = sys.executable

    work = tempfile.mkdtemp(prefix="cellwire-bench-")
    nb = os.path.join(work, "bench.ipynb")
    make_notebook(nb)

    tools = {
        "cellwire run": lambda out: [args.cellwire, "run", nb, "-o", out, "--quiet", "--python", py],
        "jupyter nbconvert --execute": lambda out: [py, "-m", "nbconvert", "--to", "notebook", "--execute",
                                                    nb, "--output", os.path.basename(out),
                                                    "--output-dir", os.path.dirname(out)],
        "papermill": lambda out: [py, "-m", "papermill", nb, out, "--kernel", "python3"],
    }

    times = {name: [] for name in tools}
    print(f"notebook: {len(CELLS) - 1} code cells (incl. a matplotlib chart), {args.runs} runs each, "
          f"interleaved\npython: {py}\n")
    for run in range(args.runs):
        for name, cmd in tools.items():  # interleave so background noise hits all tools alike
            out = os.path.join(work, f"out-{name.split()[0]}-{run}.ipynb")
            elapsed = timed(cmd(out))
            problem = check_output(out)
            if problem:
                shutil.rmtree(work, ignore_errors=True)
                sys.exit(f"{name} produced a wrong notebook: {problem}")
            times[name].append(elapsed)
            print(f"  run {run + 1}  {name:28} {elapsed:6.2f}s")

    print("\nmedian wall-clock time (lower is better)")
    base = statistics.median(times["cellwire run"])
    for name, ts in times.items():
        med = statistics.median(ts)
        ratio = "" if name == "cellwire run" else f"   {med / base:.1f}x slower than cellwire"
        print(f"  {name:28} {med:6.2f}s  (min {min(ts):.2f}s, max {max(ts):.2f}s){ratio}")

    shutil.rmtree(work, ignore_errors=True)
    slower = [n for n in tools if n != "cellwire run" and statistics.median(times[n]) <= base]
    assert not slower, f"cellwire was NOT faster than: {slower}"
    print("\ncellwire was the fastest of the three.")


if __name__ == "__main__":
    main()
