#!/usr/bin/env python3
"""Fix stray `system_values: std::collections::HashMap::new()` lines injected by the
broken fix_row_literals.py.

Policy (must match detect_stray_system_values.py classification):
  - REMOVE(->ret)  -> fn-body stray  -> DELETE the line
  - REMOVE(itemkw) -> impl/struct-def stray -> DELETE the line
  - REMOVE(non-Row:) -> likely a "lost Row type" context (.push({..}) etc.)
                       -> do NOT delete here; handled manually (restore `Row`)
  - KEEP(Row-literal) -> legitimate -> untouched

This script edits files in place.
"""
import os
import re

ROOT = "F:/datachain/pks-db"
PATTERN = re.compile(r"^\s*system_values\s*:\s*std::collections::HashMap::new\(\)\s*,?\s*$")
ITEM_KW = re.compile(r"\b(struct|enum|impl|trait|union|fn|mod)\b")
SKIP_DIRS = {".git", "target", "node_modules"}

def enclosing_opener(text, line_idx):
    lines = text.split("\n")
    bal = 0
    for li in range(line_idx, -1, -1):
        line = lines[li]
        if li == line_idx:
            pos = line.find("system_values")
            seg = line[:pos] if pos != -1 else line
            chars = list(reversed(seg))
        else:
            chars = list(reversed(line))
        for ch in chars:
            if ch == "}":
                bal += 1
            elif ch == "{":
                bal -= 1
                if bal < 0:
                    return li, line
    return -1, ""

def verdict(opener_line):
    s = opener_line.strip()
    idx = s.rfind("{")
    before = s[:idx].strip() if idx != -1 else s
    if "->" in before:
        return "REMOVE(->ret)"
    if ITEM_KW.search(before):
        return "REMOVE(itemkw)"
    m = re.search(r"([A-Za-z_][A-Za-z0-9_:]*)[\s]*$", before)
    ident = m.group(1) if m else ""
    if ident.endswith("Row") or ident.endswith("(Row"):
        return "KEEP(Row-literal)"
    return f"REMOVE(non-Row:{ident})"

def main():
    deletes = []  # (relpath, line_number_1based)
    nonrow = []
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for fn in filenames:
            if not fn.endswith(".rs"):
                continue
            path = os.path.join(dirpath, fn)
            try:
                with open(path, "r", encoding="utf-8") as f:
                    text = f.read()
            except Exception:
                continue
            lines = text.split("\n")
            rel = os.path.relpath(path, ROOT)
            for i, line in enumerate(lines):
                if PATTERN.match(line):
                    oli, opener = enclosing_opener(text, i)
                    v = verdict(opener)
                    if v.startswith("REMOVE(->ret)") or v.startswith("REMOVE(itemkw)"):
                        deletes.append((rel, i + 1))
                    elif v.startswith("REMOVE(non-Row:)"):
                        nonrow.append((rel, i + 1, opener.strip()))

    # apply deletes per file, descending line order
    by_file = {}
    for rel, ln in deletes:
        by_file.setdefault(rel, []).append(ln)
    total = 0
    for rel, lns in by_file.items():
        lns.sort(reverse=True)
        p = os.path.join(ROOT, rel)
        with open(p, "r", encoding="utf-8") as f:
            lines = f.read().split("\n")
        removed = 0
        for ln in lns:
            # re-verify the line still matches before deleting
            if ln - 1 < len(lines) and PATTERN.match(lines[ln - 1]):
                del lines[ln - 1]
                removed += 1
        with open(p, "w", encoding="utf-8") as f:
            f.write("\n".join(lines))
        total += removed
        print(f"deleted {removed:>2} stray line(s) in {rel}")
    print(f"\nTOTAL deleted: {total}")
    if nonrow:
        print("\nNON-ROW (manual review needed):")
        for rel, ln, opener in nonrow:
            print(f"  {rel}:{ln}  opener: {opener[:80]}")

if __name__ == "__main__":
    main()
