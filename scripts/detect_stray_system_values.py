#!/usr/bin/env python3
"""Read-only detector for stray `system_values: std::collections::HashMap::new()` lines
injected by the prior broken fix_row_literals.py.

A legitimate occurrence sits INSIDE a `Row { }` struct LITERAL.
A stray occurrence sits at statement/definition level (fn body, impl block, struct def,
match arm, closure) and is a parse error.

This script only REPORTS; it edits nothing.
"""
import os
import re
import sys

ROOT = "F:/datachain/pks-db"
# the exact string the broken script injected
PATTERN = re.compile(r"^\s*system_values\s*:\s*std::collections::HashMap::new\(\)\s*,?\s*$")
# items that, when preceding the type before a `{`, mean it's a definition (stray target)
ITEM_KW = re.compile(r"\b(struct|enum|impl|trait|union|fn|mod)\b")

SKIP_DIRS = {".git", "target", "node_modules"}

def enclosing_opener(text, line_idx):
    """Given the full text and the 0-based index of the candidate line,
    walk backward to find the opening `{` of the block the candidate is in.
    Returns (opener_line_idx, text_before_brace_on_that_line)."""
    lines = text.split("\n")
    # scan backward char by char from start of candidate line
    # build a flat view with line/col
    bal = 0
    # iterate lines from candidate upward
    for li in range(line_idx, -1, -1):
        line = lines[li]
        # process this line from the end (or from start if it's the candidate line we only
        # consider chars before the candidate? simpler: scan whole line, but for candidate
        # line we only care about chars before the match — approximate by scanning whole line
        # backward; braces after the candidate on same line won't matter for finding the opener
        # because the opener is always on an earlier-or-same line and before the candidate text.
        if li == line_idx:
            # only look at portion BEFORE the system_values token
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
                    # found opener on this line
                    return li, line
    return -1, ""

def verdict(opener_line):
    s = opener_line.strip()
    # find the `{` and what's right before it
    idx = s.rfind("{")
    before = s[:idx].strip() if idx != -1 else s
    # is it a return-type / item definition context?
    if "->" in before:
        return "REMOVE(->ret)"
    if ITEM_KW.search(before):
        return "REMOVE(itemkw)"
    # the identifier immediately before `{`
    m = re.search(r"([A-Za-z_][A-Za-z0-9_:]*)[\s]*$", before)
    ident = m.group(1) if m else ""
    if ident == "Row" or ident.endswith("::Row") or ident == "Some(Row" or ident.endswith("(Row"):
        return "KEEP(Row-literal)"
    if ident == "Row":
        return "KEEP(Row-literal)"
    # e.g. impl BitcaskBackend {  -> before ends with BitcaskBackend
    return f"REMOVE(non-Row:{ident})"

def main():
    hits = []
    for dirpath, dirnames, filenames in os.walk(ROOT):
        # prune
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
            for i, line in enumerate(lines):
                if PATTERN.match(line):
                    oli, opener = enclosing_opener(text, i)
                    v = verdict(opener)
                    rel = os.path.relpath(path, ROOT)
                    hits.append((rel, i + 1, v, opener.strip()))
    # sort by file then line
    hits.sort()
    print(f"TOTAL occurrences: {len(hits)}\n")
    cur = None
    for rel, ln, v, opener in hits:
        if rel != cur:
            print(f"\n## {rel}")
            cur = rel
        print(f"  L{ln:>5}  [{v}]   opener: {opener[:80]}")

if __name__ == "__main__":
    main()
