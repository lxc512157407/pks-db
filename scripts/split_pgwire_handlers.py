# -*- coding: utf-8 -*-
"""pgwire handlers.rs (1353) → handlers/ 目录（词法感知通用拆分版）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-pgwire\src\handlers.rs")
OUT = SRC.parent / "handlers"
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


def span_end(start):
    """从项起点（含 doc 前导）配对到闭。"""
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
    return t


def seg(a, b):
    return "\n".join(lines[a:b])


# 边界（0-based 半开区间 [start, end)）
B_ENTRY = doc_start(r"^pub struct PksPgWireHandlers")
B_QUERY = doc_start(r"^pub\(crate\) struct PksPrepared\b")
if B_QUERY == 0:
    B_QUERY = doc_start(r"^struct PksPrepared\b")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
B_SQL = doc_start(r"^pub fn count_placeholders\b")
print("bounds: entry=%d query=%d sql=%d tests=%d" % (B_ENTRY, B_QUERY, B_SQL, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1353 行单文件按层拆出）=====
// 错误构造/SQL 分类/execute_write/plan_and_execute/query_response
mod core_exec;
// PksPgWireHandlers + PgWireServerHandlers + SimpleQueryHandler + route_and_execute
mod handlers_impl;
// catalog gateway / session 命令
mod catalog_gateway;
// QueryParser/ExtendedQueryHandler trait 实现 + PksPrepared
mod prepared;
// 占位符计数/替换/二进制解码
mod placeholder;

pub use handlers_impl::*;
pub use placeholder::*;
pub(crate) use catalog_gateway::*;
pub(crate) use core_exec::*;
pub(crate) use prepared::*;
"""

(OUT / "mod.rs").write_text(seg(0, 26) + DECL, encoding="utf-8")
(OUT / "core_exec.rs").write_text(HDR + pub_crate(seg(26, B_ENTRY)) + "\n", encoding="utf-8")
(OUT / "handlers_impl.rs").write_text(HDR + seg(B_ENTRY, B_SQL) + "\n", encoding="utf-8")
(OUT / "catalog_gateway.rs").write_text(HDR + pub_crate(seg(B_SQL, B_QUERY)) + "\n", encoding="utf-8")
(OUT / "prepared.rs").write_text(HDR + pub_crate(seg(B_QUERY, B_SQL)) + "\n", encoding="utf-8")
(OUT / "placeholder.rs").write_text(HDR + pub_crate(seg(B_SQL, B_TESTS)) + "\n", encoding="utf-8")
# handlers_impl 重复包含了 B_SQL 段——修正：handlers_impl 只到 B_SQL？不，626-891 属 prepared/placeholder。
# 重新分配：B_ENTRY(270) → B_QUERY(626) = handlers_impl；B_QUERY(626) → B_SQL(778) = prepared；
# B_SQL(778) → B_TESTS(891) = placeholder；catalog_gateway 取消。

(OUT / "handlers_impl.rs").write_text(HDR + seg(B_ENTRY, B_QUERY) + "\n", encoding="utf-8")
(OUT / "prepared.rs").write_text(HDR + pub_crate(seg(B_QUERY, B_SQL)) + "\n", encoding="utf-8")
(OUT / "placeholder.rs").write_text(HDR + pub_crate(seg(B_SQL, B_TESTS)) + "\n", encoding="utf-8")
(OUT / "catalog_gateway.rs").unlink()

mt = (OUT / "mod.rs").read_text(encoding="utf-8")
mt = mt.replace("pub(crate) use catalog_gateway::*;\n", "")
(OUT / "mod.rs").write_text(mt, encoding="utf-8")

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
        bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced")
