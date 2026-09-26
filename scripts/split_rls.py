# -*- coding: utf-8 -*-
"""rls.rs (1181) → rls/ 目录（按 hook/类型分层）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-engine\src\hooks\adapters\rls.rs")
OUT = SRC.parent / "rls"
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
            # 'static/'a 生命周期：后跟字母不闭合——原样保留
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
    return t


def seg(a, b):
    return "\n".join(lines[a:b])


B_RLSHOOK = doc_start(r"^pub struct RlsHook")
B_RESOLVER = doc_start(r"^pub struct StorageRowOwnerResolver")
B_OWNERSHIP = doc_start(r"^pub struct OwnershipGateHook")
B_POLICY = doc_start(r"^pub enum RlsPolicy")
B_NOOP = doc_start(r"^pub struct NoopRowOwnerResolver")
B_CACHE = doc_start(r"^pub struct CompiledPolicyCache")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
print("bounds: rls=%d resolver=%d ownership=%d policy=%d noop=%d cache=%d tests=%d" % (
    B_RLSHOOK, B_RESOLVER, B_OWNERSHIP, B_POLICY, B_NOOP, B_CACHE, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1181 行单文件按层拆出）=====
// RlsHook（读写路径行级安全主钩子）
mod rls_hook;
// StorageRowOwnerResolver（存储侧归属解析）
mod resolver;
// OwnershipGateHook（DML 归属闸门钩子）
mod ownership_hook;
// 策略类型族：RlsPolicy/RlsDecision/RowOwnerLookup/Noop/OwnerEquals/CompiledPolicyCache
mod policy_types;

pub use ownership_hook::*;
pub use policy_types::*;
pub use resolver::*;
pub use rls_hook::*;

#[cfg(test)]
mod tests;
"""

(OUT / "mod.rs").write_text(seg(0, B_RLSHOOK) + DECL, encoding="utf-8")
(OUT / "rls_hook.rs").write_text(HDR + seg(B_RLSHOOK, B_RESOLVER) + "\n", encoding="utf-8")
(OUT / "resolver.rs").write_text(HDR + seg(B_RESOLVER, B_OWNERSHIP) + "\n", encoding="utf-8")
_own_end = B_POLICY
while lines[_own_end - 1].strip() == "" or lines[_own_end - 1].strip().startswith("//"):
    _own_end -= 1
(OUT / "ownership_hook.rs").write_text(HDR + seg(B_OWNERSHIP, _own_end) + "\n", encoding="utf-8")
(OUT / "policy_types.rs").write_text(HDR + seg(B_POLICY, B_TESTS) + "\n", encoding="utf-8")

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
