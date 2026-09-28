#!/usr/bin/env python3
"""Make every `Row { ... }` literal initialize `system_values`.

Context: `pks_common::value::Row` gained a required `system_values` field as part of
an in-progress (uncommitted) vector-durability WIP, but many `Row { ... }` literals
were left either (a) with a *dangling* `..` struct-update base (E0797) or (b) simply
omitting the field (E0063). A previous pass of this script accidentally dropped the
`Row` type name, producing invalid anonymous struct literals; this version restores
the type name and is idempotent.

Two passes:
  Pass A — restore `Row` to anonymous struct literals whose fields are exactly the
           `Row` signature (key / field_names / values [+ system_values]); these are
           the literals the broken pass stripped the type from.
  Pass B — for every `Row` (or `path::Row`) literal, ensure `system_values` is set:
           * dangling `..` base -> replace with explicit field;
           * field simply absent -> insert before the closing brace.
Literals that already use `..Default::default()` are left untouched (guard).
"""
import re
import pathlib

# Pass A: anonymous struct literal with Row's signature fields -> restore `Row`.
# Matches `(pks_common::value::)?{` only when immediately followed by `key:`.
# Negative lookbehind prevents matching an already-correct `Row {`/`...Row {`.
CORRUPT = re.compile(r"(?<!Row )(?<!::Row )(pks_common::value::)?\{(?=\s*(?:\n\s*)?key\s*:)")

# Pass B: a pks_common `Row` literal (type name + path prefix preserved) with no
# nested braces. Word boundaries on `Row` so `JsonRow` / other structs named *Row*
# are NOT matched.
ROW = re.compile(r"((?:\w+(?:::\w+)*::)*(?<![\w])Row(?!\w))\s*\{([^{}]*)\}")

# A Row block that is missing the field and has a dangling `..` base at the end.
DANGLING = re.compile(r"(\s*)\.\.\s*$")


def pass_b(text: str) -> tuple[str, int]:
    count = 0

    def repl(m: re.Match) -> str:
        nonlocal count
        type_name = m.group(1)          # e.g. "Row" or "pks_common::value::Row"
        inner = m.group(2)
        # Already has the field, or uses Default::default() -> leave alone.
        if "system_values:" in inner or "Default::default" in inner:
            return m.group(0)
        inner_stripped = inner.rstrip()
        if DANGLING.search(inner):
            dm = DANGLING.search(inner)
            indent = dm.group(1)
            prefix = inner[: dm.start()].rstrip("\n")
            new_inner = (
                prefix
                + "\n"
                + indent
                + "system_values: std::collections::HashMap::new(),\n"
                + indent
            )
        else:
            # Missing field entirely: append before the closing brace.
            suffix = "" if inner_stripped.endswith(",") else ","
            new_inner = (
                inner_stripped
                + suffix
                + "\n    system_values: std::collections::HashMap::new(),\n"
            )
        count += 1
        return type_name + "{" + new_inner + "}"

    return ROW.sub(repl, text), count


def pass_a(text: str) -> tuple[str, int]:
    count = 0

    def repl(m: re.Match) -> str:
        nonlocal count
        prefix = m.group(1) or ""     # path before `{`, e.g. "pks_common::value::"
        count += 1
        return prefix + "Row" + " {"

    return CORRUPT.sub(repl, text), count


TARGETS = [
    pathlib.Path("crates/pks-common/src"),
    pathlib.Path("crates/pks-storage/src"),
    pathlib.Path("crates/pks-executor/src"),
    pathlib.Path("crates/pks-bitcask/src"),
    pathlib.Path("crates/pks-auth/src"),
]


def main() -> None:
    total_a = 0
    total_b = 0
    for base in TARGETS:
        for p in sorted(base.rglob("*.rs")):
            try:
                text = p.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                continue
            new_text, ca = pass_a(text)
            new_text, cb = pass_b(new_text)
            if ca or cb:
                p.write_text(new_text, encoding="utf-8")
                total_a += ca
                total_b += cb
                print(f"  {p.relative_to(pathlib.Path('.'))}: passA(+{ca}) passB(+{cb})")
    print(f"TOTAL: restore-Row={total_a}, ensure-system_values={total_b}")


if __name__ == "__main__":
    main()
