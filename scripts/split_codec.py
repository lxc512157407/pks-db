# -*- coding: utf-8 -*-
"""pax_compress/encoding/codec.rs (848) → codec/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_compress\encoding\codec.rs")
OUT = SRC.parent / "codec"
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
    s = doc_start(r"^(pub(\(\w+\))?\s+)?fn\s+%s\b" % re.escape(anchor))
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


GROUPS = {
    "reader_utils.rs": ["get_u32", "get_i64", "get_u16", "get_u64"],
    "column_rw.rs": ["encode_column", "decode_column"],
    "numeric_codecs.rs": ["encode_rle", "decode_rle", "encode_delta", "decode_delta",
                          "encode_bitpack", "decode_bitpack"],
    "dict_fsst.rs": ["encode_dictionary", "decode_dictionary", "encode_fsst_payload",
                     "decode_fsst"],
    "single_value.rs": ["encode_single_value", "decode_single_value"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(6, B_TESTS):
    if re.match(r"^(pub(\(\w+\))?\s+)?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏项: %s" % uncovered[:8])
print("对账通过：%d 项" % len(covered))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 848 行单文件按编码族拆出）=====
// 读取工具（get_u32/i64/u16/u64）
mod reader_utils;
// 列级编解码入口
mod column_rw;
// 数值编码族（RLE/delta/bitpack）
mod numeric_codecs;
// 字典与 FSST
mod dict_fsst;
// 单值编解码
mod single_value;

pub use column_rw::*;
pub(super) use dict_fsst::*;
pub(super) use numeric_codecs::*;
pub(super) use reader_utils::*;
pub(super) use single_value::*;
"""

# mod.rs = 头部（0..6）
(OUT / "mod.rs").write_text("\n".join(lines[0:5]).rstrip() + "\n" + DECL, encoding="utf-8")


def span_text(s, e):
    return "\n".join(lines[s : e + 1])


for gname, anchors in GROUPS.items():
    body = "\n\n".join(span_text(s, e) for s, e in sorted(_span_of(a) for a in anchors))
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
