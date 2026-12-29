#!/usr/bin/env python3
"""Drop the empty union member orval emits for an OpenAPI null enum branch."""
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
for path in root.rglob('*.ts'):
    text = path.read_text()
    fixed = text.replace(' |  | null', ' | null')
    if fixed != text:
        path.write_text(fixed)
