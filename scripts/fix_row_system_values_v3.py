#!/usr/bin/env python3
"""
Surgically add `system_values: std::collections::HashMap::new(),` to every genuine
`Row` / `::Row` STRUCT LITERAL that lacks the field, across the repo.

Safety guarantees (vs. the previous broken versions):
  * Only matches the identifier `Row` (word-boundary) optionally prefixed by a
    path qualifier (e.g. `pks_common::value::Row`). Never matches `JsonRow`,
    `DataRow`, `Index`, `HashProbe`, `Record::Insert`, etc.
  * Skips definition contexts: a `Row` whose preceding identifier is one of
    struct/impl/enum/trait/union/mod/type is NOT a literal -> skipped.
  * Only inserts when `system_values` is NOT already a *direct* (depth-1) field
    of that literal -> never creates duplicate fields.
  * Never renames anything; only inserts one field initializer.
  * Skips string/char literals and comments when counting braces.

Usage:
  python fix_row_system_values_v3.py [--dry-run] [--root DIR]
"""
import os
import re
import sys

DEF_KW = {"struct", "impl", "enum", "trait", "union", "mod", "type"}

# Match a Row opening: the word `Row` as a *standalone* identifier (never as a
# suffix of another identifier such as `MicroRow`/`JsonRow`), optionally
# preceded by a path qualifier (`pks_common::value::Row`), optional ws, `{`.
# The lookbehind `(?<![\w])` ensures `Row` is not the tail of `FooRow`; the
# `::` in `::Row` is allowed (not a word char).
OPEN_RE = re.compile(r"(?<![\w])(?P<row>Row)(?P<ws>\s*)\{")


def find_matching_brace(s: str, start: int) -> int:
    """Return index of the `}` matching the `{` at `start`, or -1 if unbalanced.
    Tracks nesting and skips string/char literals and comments."""
    depth = 0
    i = start
    n = len(s)
    in_lc = in_bc = in_str = in_char = False
    while i < n:
        c = s[i]
        nxt = s[i + 1] if i + 1 < n else ""
        if in_lc:
            if c == "\n":
                in_lc = False
            i += 1
            continue
        if in_bc:
            if c == "*" and nxt == "/":
                in_bc = False
                i += 2
                continue
            i += 1
            continue
        if in_str:
            if c == "\\":
                i += 2
                continue
            if c == '"':
                in_str = False
            i += 1
            continue
        if in_char:
            if c == "\\":
                i += 2
                continue
            if c == "'":
                in_char = False
            i += 1
            continue
        if c == "/" and nxt == "/":
            in_lc = True
            i += 2
            continue
        if c == "/" and nxt == "*":
            in_bc = True
            i += 2
            continue
        if c == '"':
            in_str = True
            i += 1
            continue
        if c == "'":
            in_char = True
            i += 1
            continue
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def direct_field_present(span: str, name: str) -> bool:
    """`span` is the full literal including outer braces. Return True if `name`
    appears as a *direct* (depth-1) field name (identifier immediately followed
    by `:`)."""
    depth = 0
    n = len(span)
    i = 0
    cur = ""
    collected = []
    in_lc = in_bc = in_str = in_char = False
    while i < n:
        c = span[i]
        nxt = span[i + 1] if i + 1 < n else ""
        if in_lc:
            if c == "\n":
                in_lc = False
            i += 1
            continue
        if in_bc:
            if c == "*" and nxt == "/":
                in_bc = False
                i += 2
                continue
            i += 1
            continue
        if in_str:
            if c == "\\":
                i += 2
                continue
            if c == '"':
                in_str = False
            i += 1
            continue
        if in_char:
            if c == "\\":
                i += 2
                continue
            if c == "'":
                in_char = False
            i += 1
            continue
        if c == "/" and nxt == "/":
            in_lc = True
            i += 2
            continue
        if c == "/" and nxt == "*":
            in_bc = True
            i += 2
            continue
        if c == '"':
            in_str = True
            i += 1
            continue
        if c == "'":
            in_char = True
            i += 1
            continue
        if c == "{":
            depth += 1
            cur = ""
        elif c == "}":
            depth -= 1
            cur = ""
        elif depth == 1:
            if c.isalnum() or c == "_":
                cur += c
            else:
                if c == ":" and cur:
                    collected.append(cur)
                    cur = ""
                elif c not in " \t\r\n":
                    cur = ""
        else:
            cur = ""
        i += 1
    return name in collected


def fix_file(path: str, dry_run: bool):
    try:
        with open(path, "r", encoding="utf-8") as f:
            content = f.read()
    except (UnicodeDecodeError, OSError):
        return 0
    matches = list(OPEN_RE.finditer(content))
    literal_matches = []
    for m in matches:
        row_start = m.start("row")
        pre_text = content[:row_start]
        mtok = re.search(r"([A-Za-z_]+)\s*$", pre_text)
        prev_tok = mtok.group(1) if mtok else ""
        if prev_tok in DEF_KW:
            continue
        # Skip type / annotation contexts, not struct literals:
        #   `fn foo() -> Row {`  (return type, body follows)  -> stripped ends with `->`
        #   `x: Row {`          (type annotation)            -> stripped ends with `:` (but allow `::Row`)
        stripped = pre_text.rstrip()
        if stripped.endswith("->"):
            continue
        if stripped.endswith(":") and not stripped.endswith("::"):
            continue
        literal_matches.append(m)
    inserts = []
    for m in reversed(literal_matches):
        brace_pos = m.end() - 1
        end = find_matching_brace(content, brace_pos)
        if end == -1:
            print(f"  WARN unbalanced braces in {path} at {brace_pos}", file=sys.stderr)
            continue
        span = content[brace_pos:end + 1]
        if direct_field_present(span, "system_values"):
            continue
        # Insert right after the opening `{`.
        inserts.append((brace_pos + 1, "\n    system_values: std::collections::HashMap::new(),"))
    if not inserts:
        return 0
    if dry_run:
        return len(inserts)
    for pos, text in sorted(inserts, reverse=True):
        content = content[:pos] + text + content[pos:]
    with open(path, "w", encoding="utf-8") as f:
        f.write(content)
    return len(inserts)


def main():
    dry_run = "--dry-run" in sys.argv
    root = "."
    for a in sys.argv[1:]:
        if a.startswith("--root="):
            root = a.split("=", 1)[1]
    total = 0
    changed_files = 0
    # Only touch real compiled source trees; never docs / audit-report snippets.
    source_dirs = ["crates", "src", "tests", "benches"]
    for sd in source_dirs:
        sdp = os.path.join(root, sd)
        if not os.path.isdir(sdp):
            continue
        for dirpath, _dirnames, filenames in os.walk(sdp):
            if "target" in dirpath.split(os.sep):
                continue
            for fn in filenames:
                if not fn.endswith(".rs"):
                    continue
                p = os.path.join(dirpath, fn)
                n = fix_file(p, dry_run)
                if n:
                    total += n
                    changed_files += 1
                    if dry_run:
                        print(f"  would add {n} in {os.path.relpath(p, root)}")
    if dry_run:
        print(f"[dry-run] total {total} insertions across {changed_files} files")
    else:
        print(f"[applied] total {total} insertions across {changed_files} files")


if __name__ == "__main__":
    main()
