# -*- coding: utf-8 -*-
"""router_utils.rs (714) → router_utils/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\router_utils.rs")
OUT = SRC.parent / "router_utils"
lines = SRC.read_text(encoding="utf-8").split("\n")


def strip_literals(line):
    out = []
    i = 0
    n = len(line)
    while i < n:
        c = line[i]
        if c == '"':
            out.append('"')
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == '"':
                    out.append('"')
                    i += 1
                    break
                i += 1
            continue
        if c == "'":
            if i + 1 < n and (line[i + 1].isalpha() or line[i + 1] == "_"):
                out.append(c)
                i += 1
                continue
            out.append("'")
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == "'":
                    out.append("'")
                    i += 1
                    break
                i += 1
            continue
        out.append(c)
        i += 1
    return "".join(out)


def balance(line):
    s = strip_literals(line)
    st = s.strip()
    if st.startswith("//"):
        return 0
    return s.count("{") - s.count("}")


def doc_start(pat_str, from_=0):
    pat = re.compile(pat_str)
    idx = next(i for i, l in enumerate(lines) if i >= from_ and pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s


def _span(anchor):
    s = doc_start(r"^(pub(\(\w+\))?\s+)?(async )?(fn|struct|enum)\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        b = balance(lines[e])
        depth += b
        if b != 0:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e


def seg(a, b):
    return "\n".join(lines[a:b])


GROUPS = {
    "pitr.rs": ["extract_pitr_version", "table_factor_pitr"],
    "invalidation.rs": ["InvalidationScope", "write_invalidation_for_stmt", "copy_scope_from_text",
                        "leaf_of_token"],
    "complexity.rs": ["is_complex_statement", "proj_has_nonsimple_expr", "expr_has_subquery",
                      "proj_has_function", "expr_has_function"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span(a) for a in g))
covered += [_span(a) for a in ["statement_table_names", "collect_table", "leaf_name", "normalize_ident"]]
covered.sort()
B_TABLES = doc_start(r"^pub fn statement_table_names")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(B_TABLES, B_TESTS):
    if re.match(r"^(pub(\(\w+\))?\s+)?(fn|struct|enum)\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏项: %s" % uncovered[:8])
print("对账通过：%d 项" % len(covered))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 714 行单文件按层拆出）=====
mod entry;
mod pitr;
mod invalidation;
mod complexity;

pub use entry::*;
pub use invalidation::*;
pub(crate) use complexity::*;
pub(crate) use pitr::*;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:B_TABLES]).rstrip() + "\n" + DECL, encoding="utf-8")
(OUT / "entry.rs").write_text(HDR + "\n".join(lines[B_TABLES:B_TABLES+30]).rstrip() + "\n", encoding="utf-8")
for gname, anchors in GROUPS.items():
    spans = sorted(_span(a) for a in anchors)
    body = "\n\n".join(seg(s, e + 1) for s, e in spans)
    (OUT / gname).write_text(HDR + body + "\n", encoding="utf-8")

# 测试提取
i = B_TESTS
names = []
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else ("tests_%d" % i)
        depth = 0
        started = False
        kk = i
        while kk < len(lines):
            b = balance(lines[kk])
            depth += b
            if b != 0:
                started = True
            if started and depth <= 0:
                break
            kk += 1
        body = []
        for l in lines[i : kk + 1]:
            if l.startswith("#[cfg(test)]") or l.startswith("mod %s {" % name):
                continue
            l2 = l.rstrip("\r\n") + "\n"
            st = l2.lstrip(" ")
            ind = len(l2) - len(st)
            body.append(" " * max(ind - 4, 0) + st)
        while body and body[-1].strip() == "":
            body.pop()
        if body and body[-1].strip() == "}":
            body.pop()
        (OUT / ("%s.rs" % name)).write_text("\n".join(body) + "\n", encoding="utf-8")
        names.append(name)
        i = kk + 1
        continue
    i += 1

dyn = "\n".join("#[cfg(test)]\nmod %s;" % n for n in names)
mp = OUT / "mod.rs"
mt = mp.read_text(encoding="utf-8").rstrip() + "\n\n" + dyn + "\n"
mp.write_text(mt, encoding="utf-8")

for f in OUT.iterdir():
    txt = f.read_text(encoding="utf-8")
    bal = 0
    for ln in txt.split("\n"):
        if ln.strip():
            bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced")
