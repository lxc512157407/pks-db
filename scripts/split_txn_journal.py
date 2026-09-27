# -*- coding: utf-8 -*-
"""txn_journal/mod.rs (697) → txn_journal/ 目录化。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-bitcask\src\bitcask_backend\txn_journal\mod.rs")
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


# 边界
B_TYPES = doc_start(r"^pub\(crate\) enum WalOp")
B_JIMPL = next(i for i, l in enumerate(lines) if l.startswith("impl TxnJournal {"))
d = 0; started = False; k = B_JIMPL
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0: started = True
    if started and d <= 0: break
    k += 1
JIMPL_END = k
B_FRAME = doc_start(r"^mod frame")
B_TESTS = [i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]")]
B_TESTS_START = B_TESTS[0] if B_TESTS else len(lines)
print("bounds: types=%d jimpl=%d..%d frame=%d tests=%s" % (B_TYPES, B_JIMPL, JIMPL_END, B_FRAME, B_TESTS_START))

# 方法清单
all_methods = []
for i in range(B_JIMPL + 1, JIMPL_END):
    m = re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+(\w+)", lines[i])
    if m:
        spans = _span(m.group(4))
        all_methods.append((m.group(4), spans[0], spans[1]))

covered = sorted(sp for _, s, e in all_methods)
uncovered = []
for i in range(B_JIMPL + 1, JIMPL_END):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过：%d 方法" % len(covered))

# 分组：前半（记录/框架）vs 后半（恢复/清理）
mid = len(covered) // 2
half1 = covered[:mid]
half2 = covered[mid:]

# mod.rs = 头部 + 类型区
(OUT / "mod.rs").write_text(seg(0, B_TYPES) + "\n", encoding="utf-8")

# txn_types.rs = WalOp + UndoEntry + TxnRecord + TxnJournal struct
types_start = doc_start(r"^pub\(crate\) enum WalOp")
jstruct_start = doc_start(r"^pub struct TxnJournal")
jstruct_end = next(i for i, l in enumerate(lines) if l.startswith("impl TxnJournal"))
types_body = seg(types_start, jstruct_start).rstrip()
journal_struct = seg(jstruct_start, jstruct_end).rstrip()
(OUT / "txn_types.rs").write_text(HDR + types_body + "\n\n" + journal_struct + "\n", encoding="utf-8")

# journal_impl_1.rs + journal_impl_2.rs（impl TxnJournal 方法对半分）
def write_impl(fname, spans):
    body = "\n\n".join(
        re.sub(r"^    fn ", r"    pub(crate) fn ", seg(a, b + 1), flags=re.M)
        for a, b in spans)
    (OUT / fname).write_text(HDR + "impl TxnJournal {\n" + body + "\n}\n", encoding="utf-8")

write_impl("journal_impl_1.rs", half1)
write_impl("journal_impl_2.rs", half2)

# frame mod 引用保留在 mod.rs
# 已有 "mod frame;" 在 B_FRAME 附近——不搬动

# 测试提取
i = B_TESTS_START
names = []
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else ("tests_%d" % i)
        depth = 0; started = False; kk = i
        while kk < len(lines):
            b = balance(lines[kk])
            depth += b
            if b != 0: started = True
            if started and depth <= 0: break
            kk += 1
        body = []
        for l in lines[i:kk+1]:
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
