# -*- coding: utf-8 -*-
"""backend_helpers.rs (1176) → backend_helpers/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_backend\backend_helpers.rs")
OUT = SRC.parent / "backend_helpers"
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


def span_end(start):
    depth = 0
    started = False
    k = start
    while k < len(lines):
        b = balance(lines[k])
        depth += b
        if b != 0:
            started = True
        if started and depth <= 0:
            break
        k += 1
    return k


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
    t = t.replace("super::pax_blocks::", "crate::pax_backend::pax_blocks::")
    t = t.replace("super::TypedColumnSlice", "crate::pax_backend::TypedColumnSlice")
    t = t.replace("super::pax_backend::", "crate::pax_backend::")
    return t


def seg(a, b):
    return "\n".join(lines[a:b])


IMPL_OPEN = doc_start(r"^impl PaxBackend")
B_SPLIT = doc_start(r"^fn split_raw_rows_by_fmt")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
IMPL_CLOSE = span_end(IMPL_OPEN)
print("bounds: impl=%d close=%d split=%d tests=%d" % (IMPL_OPEN, IMPL_CLOSE, B_SPLIT, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
LVL_FIX = "pub(super) use super::PaxTable;\npub(super) use super::pax_blocks;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1176 行单文件按层拆出）=====
// 自由函数族（row_snapshot/compact_values/atomic update）
mod row_utils;
// PaxBackend 方法族（rotate 消费/写路径辅助）
mod backend_methods;
// raw 行按格式拆分（自由函数）
mod split_raw;

pub(crate) use backend_methods::*;
pub(crate) use split_raw::*;
pub(crate) use row_utils::*;
"""

(OUT / "mod.rs").write_text(seg(0, 11) + chr(10) + LVL_FIX + DECL, encoding="utf-8")
(OUT / "row_utils.rs").write_text(HDR + pub_crate(seg(11, IMPL_OPEN)) + "\n", encoding="utf-8")
(OUT / "backend_methods.rs").write_text(HDR + LVL_FIX + "impl PaxBackend {\n" + pub_crate(seg(IMPL_OPEN + 1, IMPL_CLOSE)) + "}\n", encoding="utf-8")
(OUT / "split_raw.rs").write_text(HDR + pub_crate(seg(IMPL_CLOSE + 1, B_TESTS)) + "\n", encoding="utf-8")

i = B_TESTS
names = []
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else ("tests_%d" % i)
        k = span_end(i)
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
        if ln.strip():
            bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced")
