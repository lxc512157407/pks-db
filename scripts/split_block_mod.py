# -*- coding: utf-8 -*-
"""columnar_store/block/mod.rs (1051) → 拆 impl ColumnBlock 分族 + 内嵌测试外移。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\columnar_store\block\mod.rs")
OUT = SRC.parent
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
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?fn\s+%s\b" % re.escape(anchor))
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
    "block_lifecycle.rs": ["estimated_bytes", "new", "empty", "from_values", "from_slice",
                           "push", "finalize", "is_full", "is_finalized"],
    "block_zonemap.rs": ["compute_zone_map", "update_min_max", "auto_encode",
                         "compute_zone_map_and_encode"],
    "block_encode.rs": ["try_fused_i64", "try_fused_f64", "try_fused_str", "try_rle_encoding",
                        "try_dictionary_encoding", "try_bitpacked_encoding", "try_set_bitpacked",
                        "is_integer_column", "scan_integer_minmax"],
    "block_query.rs": ["get", "scan_range", "filter", "set", "count_non_null", "sum_numeric",
                       "min_value", "max_value", "extreme_value"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl ColumnBlock {"))
d = 0
started = False
k = impl_start
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
impl_end = k
uncovered = []
for i in range(impl_start + 1, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过：%d 方法" % len(covered))

HDR = "use super::*;\n"
for gname, anchors in GROUPS.items():
    body = "\n\n".join(seg(s, e + 1) for s, e in sorted(_span_of(a) for a in anchors))
    body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
    (OUT / gname).write_text(HDR + "impl ColumnBlock {\n" + body + "\n}\n", encoding="utf-8")

# mod.rs 重写：头部(0..54) + 内嵌 r25 测试 mod(54..247) 外移 + impl 声明 + 尾部测试声明
B_IMPL = impl_start
# r25 内嵌测试 mod 区间（1-based 54-246 → 0-based 53..246）
r25_start = 53
# 找其结束：从 55 行配对
depth = 0
started = False
kk = 54
while kk < len(lines):
    b = balance(lines[kk])
    depth += b
    if b != 0:
        started = True
    if started and depth <= 0:
        break
    kk += 1
r25_end = kk
body_r25 = []
for l in lines[r25_start : r25_end + 1]:
    if l.startswith("#[cfg(test)]") or l.startswith("mod r25_column_block_lifecycle_tests {"):
        continue
    l2 = l.rstrip("\r\n") + "\n"
    st = l2.lstrip(" ")
    ind = len(l2) - len(st)
    body_r25.append(" " * max(ind - 4, 0) + st)
while body_r25 and body_r25[-1].strip() == "":
    body_r25.pop()
if body_r25 and body_r25[-1].strip() == "}":
    body_r25.pop()
(OUT / "r25_column_block_lifecycle_tests.rs").write_text("".join(body_r25), encoding="utf-8")

DECL = """
// ===== 模块拆分（2026-09-26，自原 1051 行 mod.rs 拆出 impl 分族）=====
mod block_lifecycle;
mod block_zonemap;
mod block_encode;
mod block_query;

pub(crate) use block_encode::*;
pub(crate) use block_lifecycle::*;
pub(crate) use block_query::*;
pub(crate) use block_zonemap::*;

#[cfg(test)]
mod r25_column_block_lifecycle_tests;
"""
mod_rs = seg(0, r25_start) + DECL + "\n" + seg(impl_end + 1, len(lines))
SRC.write_text(mod_rs, encoding="utf-8")

for f in [OUT / g for g in GROUPS]:
    txt = f.read_text(encoding="utf-8")
    bal = 0
    for ln in txt.split("\n"):
        if ln.strip():
            bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("mod.rs:", mod_rs.count("\n"))
