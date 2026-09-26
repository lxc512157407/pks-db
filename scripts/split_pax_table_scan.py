# -*- coding: utf-8 -*-
"""pax_table_scan.rs (1413) → pax_table_scan/ 目录（词法感知版）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_backend\pax_table_scan.rs")
OUT = SRC.parent / "pax_table_scan"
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


def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    t = re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)
    t = re.sub(r"^    pub\(super\) fn ", r"    pub(crate) fn ", t, flags=re.M)
    t = t.replace("super::utils::", "crate::pax_backend::utils::")
    t = t.replace("super::pax_blocks::", "crate::pax_backend::pax_blocks::")
    t = t.replace("super::pax_scan_filter::", "crate::pax_backend::pax_scan_filter::")
    return t


def seg(a, b):
    return "\n".join(lines[a:b])


IMPL_OPEN = doc_start(r"^impl super::PaxTable")
B_GATHER = doc_start(r"^fn gather_typed_column")
B_LAZY = doc_start(r"^pub fn lazy_block_chunk")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))

depth = 0
started = False
i = IMPL_OPEN
while i < len(lines):
    depth += balance(lines[i])
    if balance(lines[i]) != 0:
        started = True
    if started and depth <= 0:
        break
    i += 1
IMPL_CLOSE = i
print("bounds: impl=%d close=%d gather=%d lazy=%d tests=%d" % (
    IMPL_OPEN, IMPL_CLOSE, B_GATHER, B_LAZY, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
LVL_FIX = "pub(super) use super::PaxTable;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1413 行单文件按层拆出）=====
// PaxTable 扫描方法族（impl super::PaxTable：scan_all/scan_projected/scan_filtered...）
mod scan_impl;
// shared_chunk_column 共享列快路径
mod shared_column;
// gather_typed_column typed 列收集
mod gather;
// lazy 块切片/投影/gather 泛型族
mod lazy;

pub use lazy::*;
pub(crate) use gather::*;
pub(crate) use scan_impl::*;
pub(crate) use shared_column::*;
"""

(OUT / "mod.rs").write_text(seg(0, IMPL_OPEN) + LVL_FIX + DECL, encoding="utf-8")
(OUT / "scan_impl.rs").write_text(HDR + LVL_FIX + "impl super::PaxTable {\n" + pub_crate(seg(IMPL_OPEN + 1, IMPL_CLOSE)) + "}\n", encoding="utf-8")
(OUT / "shared_column.rs").write_text(HDR + pub_crate(seg(IMPL_CLOSE + 1, B_GATHER)) + "\n", encoding="utf-8")
(OUT / "gather.rs").write_text(HDR + pub_crate(seg(B_GATHER, B_LAZY)) + "\n", encoding="utf-8")
(OUT / "lazy.rs").write_text(HDR + pub_crate(seg(B_LAZY, B_TESTS)) + "\n", encoding="utf-8")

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
        k = i
        while k < len(lines):
            b = balance(lines[k])
            depth += b
            if b != 0:
                started = True
            if started and depth <= 0:
                break
            k += 1
        body = []
        for l in lines[i : k + 1]:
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
        i = k + 1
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
        bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced; total files:", len(list(OUT.iterdir())))
