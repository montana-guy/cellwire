"""Regenerate the test notebooks with the real nbformat library, so the round-trip
tests compare cellwire against exactly what Jupyter writes.

    pip install nbformat
    python tests/fixtures/make_fixtures.py
"""
import base64
import os
import struct
import zlib

import nbformat
from nbformat.v4 import (new_code_cell, new_markdown_cell, new_notebook, new_output,
                         new_raw_cell)

HERE = os.path.dirname(os.path.abspath(__file__))


def png(w=64, h=40, seed=0):
    rows = b"".join(b"\x00" + bytes(v for x in range(w) for v in ((x * 7 + y * 3 + seed * 40) % 256,
                                                                    (x + seed * 9) % 256, (y * 2) % 256))
                    for y in range(h))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


def code(i, images=False):
    outs = [new_output("stream", name="stdout", text=f"result {i}: {i * i}\n")]
    if images:
        outs.append(new_output("display_data", data={"image/png": base64.b64encode(png(seed=i)).decode(),
                                                     "text/plain": "<Figure size 64x40>"}))
    return new_code_cell(f"x = {i}\nprint(f'result {{x}}: {{x*x}}')", execution_count=i, outputs=outs)


def numbered(n, images_every=0):
    cells = []
    for i in range(n):
        if i % 4 == 0:
            cells.append(new_markdown_cell(f"## Section {i}\nSome *notes* about step {i}."))
        else:
            cells.append(code(i, images=bool(images_every) and i % images_every == 1))
    return cells


def kitchen_sink():
    """Everything awkward a real notebook can contain."""
    nb = new_notebook(metadata={
        "kernelspec": {"name": "python3", "display_name": "Python 3 (ipykernel)", "language": "python"},
        "language_info": {"name": "python", "version": "3.12.8"},
        "my_extension": {"anything": [1, 2.5, None, True], "nested": {"z": 1, "a": 2}},
    })
    nb.cells = [
        new_markdown_cell("# Ünïcödé, emoji 🚀, CJK 漢字, RTL مرحبا\nTabs\tand \"quotes\" and \\ backslashes.",
                          attachments={"pic.png": {"image/png": base64.b64encode(png(8, 8)).decode()}}),
        new_raw_cell("raw text, untouched\n  indented line", metadata={"format": "text/plain"}),
        new_code_cell("1/0", execution_count=2, outputs=[new_output(
            "error", ename="ZeroDivisionError", evalue="division by zero",
            traceback=["\x1b[31m---------------------------------------\x1b[0m",
                       "\x1b[31mZeroDivisionError\x1b[0m: division by zero"])]),
        new_code_cell("{'a': 1}", execution_count=3, outputs=[new_output(
            "execute_result", execution_count=3,
            data={"text/plain": "{'a': 1}", "text/html": "<b>a</b>: 1"},
            metadata={"isolated": True})]),
        new_code_cell("# never run", execution_count=None, metadata={"tags": ["skip"], "collapsed": True}),
        new_code_cell("", execution_count=None),
    ]
    nb.cells[0]["metadata"]["future_field_from_some_extension"] = {"keep": "me"}
    nb["metadata"]["float_values"] = [0.1, 1.0, 1e-05, 123456789.25, -0.0]
    return nb


def write(name, nb):
    path = os.path.join(HERE, name)
    nbformat.validate(nb)
    nbformat.write(nb, path)
    with open(path, "rb") as f:
        raw = f.read()
    print(f"{name}: {len(raw):,} bytes, CRLF={b'\r\n' in raw}, ends with newline={raw.endswith(b'\n')}")


if __name__ == "__main__":
    write("small.ipynb", new_notebook(cells=numbered(5)))
    write("medium.ipynb", new_notebook(cells=numbered(20)))
    write("large.ipynb", new_notebook(cells=numbered(50, images_every=5)))
    write("kitchen_sink.ipynb", kitchen_sink())
