#!/usr/bin/env python3
"""Reverse the over-eager Row literal fix.

The earlier fix_row_system_values.py inserted `Row` before every `{` that began
with `key:` (only guarding an immediately-preceding `Row `). That wrongly fired
on struct/enum *definitions* and match-arms whose first field is `key:`,
producing the token `RowRow` and a stray `system_values: ...` field line inside
those blocks. A genuine `Row { ... }` literal always has `field_names:`, so we:
  1. delete every `RowRow` token, and
  2. delete any `system_values: std::collections::HashMap::new(),` line whose
     enclosing `{...}` block does NOT contain `field_names:` (i.e. it is not a
     real Row literal).
"""
import pathlib
import re

TARGETS = [
    pathlib.Path("crates/pks-common/src"),
    pathlib.Path("crates/pks-storage/src"),
    pathlib.Path("crates/pks-executor/src"),
    pathlib.Path("crates/pks-bitcask/src"),
    pathlib.Path("crates/pks-auth/src"),
]

ROWROW = "RowRow"
STRAY = "system_values: std::collections::HashMap::new(),"


def enclosing_block_range(text: str, pos: int):
    """Return (open_idx, close_idx) of the `{...}` enclosing pos, or (None, None)."""
    stack = []
    match = {}
    in_str = False
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"' and (i == 0 or text[i - 1] != "\\"):
            in_str = not in_str
            i += 1
            continue
        if in_str:
            i += 1
            continue
        if ch == "{":
            stack.append(i)
        elif ch == "}":
            if stack:
                o = stack.pop()
                match[o] = i
        i += 1
    best_o = None
    for o, c in match.items():
        if o < pos <= c:
            if best_o is None or o > best_o:
                best_o = o
    if best_o is None:
        return (None, None)
    return (best_o, match[best_o])


def fix_file(path: pathlib.Path) -> bool:
    text = path.read_text(encoding="utf-8")
    original = text

    # 1) delete RowRow tokens
    if ROWROW in text:
        text = text.replace(ROWROW, "")

    lines = text.split("\n")
    to_delete = set()
    full = "\n".join(lines)
    for idx, line in enumerate(lines):
        if STRAY in line:
            # position of this line's start in `full`
            # recompute by joining up to idx
            pos = len("\n".join(lines[:idx]))
            o, c = enclosing_block_range(full, pos)
            if o is None:
                continue
            block = full[o : c + 1]
            if "field_names:" not in block:
                to_delete.add(idx)

    if to_delete:
        lines = [ln for i, ln in enumerate(lines) if i not in to_delete]
        text = "\n".join(lines)

    if text != original:
        path.write_text(text, encoding="utf-8")
        return True
    return False


def main() -> None:
    changed = 0
    for base in TARGETS:
        for p in sorted(base.rglob("*.rs")):
            try:
                if fix_file(p):
                    print(f"  fixed: {p}")
                    changed += 1
            except Exception as e:  # noqa
                print(f"  ERROR {p}: {e}")
    print(f"TOTAL fixed files: {changed}")


if __name__ == "__main__":
    main()
