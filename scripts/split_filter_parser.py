# -*- coding: utf-8 -*-
"""filter/parser.rs (901) → parser/ 目录（入口/逻辑算子/空间/数值/对象分发）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-common\src\protocol_types\filter\parser.rs")
OUT = SRC.parent / "parser"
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


def _span_of(anchor):
    s = doc_start(r"^(pub(\(\w+\))?\s+)?(fn|enum)\s+%s\b" % re.escape(anchor))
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


def slice_items(anchors):
    spans = sorted(_span_of(a) for a in anchors)
    for (s1, e1), (s2, e2) in zip(spans, spans[1:]):
        if e1 >= s2:
            raise RuntimeError("overlap %d-%d vs %d-%d" % (s1, e1, s2, e2))
    return "\n\n".join("\n".join(lines[s : e + 1]) for s, e in spans) + "\n"


def pub_crate(t):
    return re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)


GROUPS = {
    "logical.rs": ["contains_eq_null", "parse_logical_array_op", "parse_logical_object_op",
                   "parse_obj_array_of_conditions", "try_nor_op"],
    "spatial.rs": ["SpatialOpKind", "parse_bbox_op", "parse_near_op", "parse_between_op",
                   "try_spatial_op"],
    "numeric.rs": ["check_filter_limits", "parse_numeric_op", "try_numeric_ops", "numeric_to_between"],
    "object_ops.rs": ["match_object_operator", "build_simple_op"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
B_PARSE_DEPTH = doc_start(r"^fn parse_filter_depth")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(6, B_TESTS):
    if re.match(r"^(pub(\(\w+\))?\s+)?(fn|enum)\s", lines[i]):
        if not any(s <= i <= e for s, e in covered) and "fn parse_filter(" not in lines[i] and "fn parse_filter_depth" not in lines[i]:
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏项: %s" % uncovered[:8])
print("对账通过")

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 901 行单文件按算子族拆出）=====
// 入口（parse_filter/parse_filter_depth）
mod entry;
// 逻辑算子（and/or/not/eq_null 检测）
mod logical;
// 空间算子（bbox/near/between）
mod spatial;
// 数值算子（$gt/$gte/$lt/$lte + between 合并）
mod numeric;
// 对象算子分发（$eq/$ne/$in/$nin 等 + build_simple_op）
mod object_ops;

pub use entry::*;
pub(crate) use logical::*;
pub(crate) use numeric::*;
pub(crate) use object_ops::*;
pub(crate) use spatial::*;
"""

# 入口 = parse_filter + parse_filter_depth
(OUT / "mod.rs").write_text("\n".join(lines[0:5]) + "\n" + DECL, encoding="utf-8")
(OUT / "entry.rs").write_text(HDR + pub_crate(slice_items(["parse_filter", "parse_filter_depth"])), encoding="utf-8")
for gname, anchors in GROUPS.items():
    (OUT / gname).write_text(HDR + pub_crate(slice_items(anchors)), encoding="utf-8")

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
            s = strip_literals(lines[kk])
            if s.strip().startswith("//"):
                kk += 1
                continue
            b = s.count("{") - s.count("}")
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
