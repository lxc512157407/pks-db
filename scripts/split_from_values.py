# -*- coding: utf-8 -*-
"""from_values.rs (1103) → from_values/ 目录（fill_* 按类型族分组）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-common\src\columnar_types\typed_column\from_values.rs")
OUT = SRC.parent / "from_values"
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
    "fill_numeric.rs": ["fill_scalar", "fill_i4", "fill_u64", "fill_decimal128"],
    "fill_temporal.rs": ["fill_date", "fill_time", "fill_timestamp"],
    "fill_binary.rs": ["fill_bytes", "fill_json", "fill_str", "fill_uuid", "fill_ipv4", "fill_ipv6",
                       "fill_macaddr", "fill_point", "fill_rect", "fill_vector", "fill_list",
                       "fill_struct"],
}
HEAD = ["from_values"]
covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl TypedColumn {"))
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
# impl 闭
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
        if not any(s <= i <= e for s, e in covered) and not any(s <= i <= e for s, e in [_span_of(a) for a in HEAD]):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过")

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 1103 行单文件按类型族拆出）=====
// from_values 主入口（类型分派）
mod fill_entry;
// 数值族 fill_*
mod fill_numeric;
// 时间族 fill_*
mod fill_temporal;
// 二进制/网络/几何/复合族 fill_*
mod fill_binary;

pub(crate) use fill_binary::*;
pub(crate) use fill_entry::*;
pub(crate) use fill_numeric::*;
pub(crate) use fill_temporal::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests2;
"""

(OUT / "mod.rs").write_text(seg(0, impl_start) + DECL, encoding="utf-8")
(OUT / "fill_entry.rs").write_text(HDR + "impl TypedColumn {\n" + "\n\n".join(seg(s, e + 1) for s, e in sorted(_span_of(a) for a in HEAD)) + "\n}\n", encoding="utf-8")
for gname, anchors in GROUPS.items():
    body = "\n\n".join(seg(s, e + 1) for s, e in sorted(_span_of(a) for a in anchors))
    body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
    (OUT / gname).write_text(HDR + "impl TypedColumn {\n" + body + "\n}\n", encoding="utf-8")

# 测试提取（词法感知）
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

# DECL 测试声明动态化
actual = names
dyn = "\n".join("#[cfg(test)]\nmod %s;" % n for n in actual)
mp = OUT / "mod.rs"
mt = mp.read_text(encoding="utf-8")
mt = mt.replace("#[cfg(test)]\nmod tests;\n#[cfg(test)]\nmod tests2;", dyn)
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
