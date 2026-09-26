# -*- coding: utf-8 -*-
"""remote_backend/storage_impl.rs (953) → storage_impl/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-distributed\src\remote_backend\storage_impl.rs")
OUT = SRC.parent / "storage_impl"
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


def seg(a, b):
    return "\n".join(lines[a:b])


B_IMPL2 = doc_start(r"^impl RemoteShardBackend \{")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
# impl1（trait StorageBackend）闭
d = 0
started = False
k = 8
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
impl1_end = k
# impl2 闭
d = 0
started = False
k = B_IMPL2
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
impl2_end = k
print("bounds: impl1_close=%d impl2=%d..%d tests=%d" % (impl1_end, B_IMPL2, impl2_end, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 953 行单文件按层拆出）=====
// StorageBackend trait 实现（Raft 复制通道）
mod trait_impl;
// RemoteShardBackend 固有方法（expand_named/insert_many_with_txn）
mod native_impl;

pub(crate) use native_impl::*;
pub(crate) use trait_impl::*;
"""

(OUT / "mod.rs").write_text(seg(0, 8) + DECL, encoding="utf-8")
(OUT / "trait_impl.rs").write_text(HDR + seg(8, impl1_end + 1) + "\n", encoding="utf-8")
(OUT / "native_impl.rs").write_text(HDR + seg(B_IMPL2, impl2_end + 1) + "\n", encoding="utf-8")

# mod 间注释段（impl1_end+1..B_IMPL2）并入 native_impl 头部？可能空——检查
mid = seg(impl1_end + 1, B_IMPL2).strip()
if mid:
    ni = (OUT / "native_impl.rs").read_text(encoding="utf-8")
    (OUT / "native_impl.rs").write_text(HDR + mid + "\n\n" + seg(B_IMPL2, impl2_end + 1) + "\n", encoding="utf-8")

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
