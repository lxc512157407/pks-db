# -*- coding: utf-8 -*-
"""journal/core.rs (829) → journal/core/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-bitcask\src\bitcask\journal\core.rs")
OUT = SRC.parent / "core"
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
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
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
    "journal_open.rs": ["open", "open_memory", "open_ephemeral", "is_ephemeral"],
    "journal_append.rs": ["append", "append_writethrough", "append_batch",
                          "append_batch_writethrough", "auto_flush", "async_flush",
                          "async_flush_from_tx", "wait_io_task", "sync"],
    "journal_swap.rs": ["swap_file", "write_pos", "path", "file_size",
                        "advise_access_pattern"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span(a) for a in g))
B_ASYNC_START = doc_start(r"^impl AsyncIoWorker \{")
B_JOURNAL_IMPL = next(i for i, l in enumerate(lines) if l.startswith("impl Journal {"))
B_DROP = next(i for i, l in enumerate(lines) if l.startswith("impl Drop for Journal"))
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
d = 0
started = False
k = B_JOURNAL_IMPL
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
JOURNAL_IMPL_END = k
uncovered = []
for i in range(B_JOURNAL_IMPL + 1, JOURNAL_IMPL_END):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过")

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 829 行单文件按层拆出）=====
// 异步 IO worker（后台线程）
mod async_io;
// Journal 打开族
mod journal_open;
// Journal 追加族
mod journal_append;
// Journal swap/访问器族 + Drop
mod journal_swap;

pub(crate) use journal_append::*;
pub(crate) use journal_open::*;
pub(crate) use journal_swap::*;
"""

# mod.rs = 头部 doc+use（0..IoLoopControl doc 前）+ IoLoopControl enum + AsyncIoWorker impl + mod 声明
B_IOC = doc_start(r"^enum IoLoopControl")
(OUT / "mod.rs").write_text(seg(0, B_ASYNC_START) + DECL, encoding="utf-8")


def span_text(s, e):
    return "\n".join(lines[s : e + 1])


# async_io.rs = enum IoLoopControl + impl AsyncIoWorker
ioc_s = doc_start(r"^enum IoLoopControl")
aw_e = next(i for i, l in enumerate(lines) if l.startswith("impl Journal {"))
aw_e -= 1
while aw_e > 0 and (not lines[aw_e].strip() or lines[aw_e].strip().startswith("//")):
    aw_e -= 1
(OUT / "async_io.rs").write_text(HDR + seg(ioc_s, aw_e + 1) + "\n", encoding="utf-8")

# Journal 分族 impl
for gname, anchors in GROUPS.items():
    spans = sorted(_span(a) for a in anchors)
    body = "\n\n".join(
        re.sub(r"^    fn ", r"    pub(crate) fn ", span_text(a, b + 1), flags=re.M)
        for a, b in spans)
    (OUT / gname).write_text(HDR + "impl Journal {\n" + body + "\n}\n", encoding="utf-8")

# Drop impl
(OUT / "journal_swap.rs").write_text(
    (OUT / "journal_swap.rs").read_text(encoding="utf-8").rstrip() + "\n\n" +
    seg(B_DROP, B_TESTS) + "\n", encoding="utf-8")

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
