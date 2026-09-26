# -*- coding: utf-8 -*-
"""raft_log/store.rs (860) → raft_log/store/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-distributed\src\raft_log\store.rs")
OUT = SRC.parent / "store"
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
    return chr(10).join(lines[a:b])


def _span_of(anchor):
    if anchor in ("collect_batch_in_window", "notify_pending_waiters"):
        # 顶层自由函数
        s = doc_start(r"^(pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
    else:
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


GROUPS = {
    "store_open.rs": ["open", "open_for_shard", "open_for_shard_with_config", "open_with_config",
                      "finish_open", "update_config", "config"],
    "store_append.rs": ["fsync_loop", "append_entries", "sync"],
    "store_batch.rs": ["collect_batch_in_window", "notify_pending_waiters"],
    "store_index.rs": ["synced_index", "term_for_index", "last_included_index", "set_last_included",
                       "write_snapshot_meta", "read_snapshot_meta", "next_index",
                       "recover_all_entries", "recover_entries_from", "read_all_entries",
                       "read_existing", "truncate"],
    "store_codec.rs": ["encode_entry", "encode_wal_entry", "decode_wal_entry"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl RaftLogStore {"))
B_FREE = doc_start(r"^fn collect_batch_in_window")
B_DROP = doc_start(r"^impl Drop for RaftLogStore")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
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
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过")

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 860 行单文件按层拆出）=====
// 打开/配置
mod store_open;
// 追加/fsync 循环
mod store_append;
mod store_batch;
// 索引/快照元数据
mod store_index;
// 条目编解码
mod store_codec;

pub(crate) use store_append::*;
pub(crate) use store_batch::*;
pub(crate) use store_codec::*;
pub(crate) use store_index::*;
pub(crate) use store_open::*;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:22]).rstrip() + "\n" + DECL, encoding="utf-8")


def span_text(s, e):
    return "\n".join(lines[s : e + 1])


for gname, anchors in GROUPS.items():
    body = "\n\n".join(span_text(s, e) for s, e in sorted(_span_of(a) for a in anchors))
    body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
    (OUT / gname).write_text(HDR + "impl RaftLogStore {\n" + body + "\n}\n", encoding="utf-8")

# Drop impl（store_append 段后）
drop_txt = seg(B_DROP, B_TESTS)
(OUT / "store_open.rs").write_text(
    (OUT / "store_open.rs").read_text(encoding="utf-8").rstrip() + "\n\n" + drop_txt + "\n", encoding="utf-8")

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
