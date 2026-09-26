# -*- coding: utf-8 -*-
"""structures.rs (3417) → structures/ 目录（codec/chunking/zset_tree/pax_persist + StructureIo 按族拆 impl）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-resp\src\structures.rs")
OUT = SRC.parent / "structures"
lines = SRC.read_text(encoding="utf-8").split("\n")

def seg(a, b):
    """1-based 闭区间。"""
    return "\n".join(lines[a - 1 : b])

def find_item(anchor):
    """impl 方法锚点（4 空格缩进）。返回 (start, end) 0-based 闭。"""
    pat = re.compile(r"^    (pub(\(\w+\))?\s+)?fn\s+%s\b" % re.escape(anchor))
    idx = None
    for i, l in enumerate(lines):
        if pat.match(l):
            idx = i
            break
    if idx is None:
        raise RuntimeError("anchor not found: %r" % anchor)
    start = idx
    while start > 0:
        prev = lines[start - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            start -= 1
        else:
            break
    depth = 0
    started = False
    end = idx
    while end < len(lines):
        depth += lines[end].count("{") - lines[end].count("}")
        if "{" in lines[end]:
            started = True
        if not started and lines[end].rstrip().endswith(";"):
            break
        if started and depth <= 0:
            break
        end += 1
    return start, end

def slice_methods(anchors):
    spans = sorted(find_item(a) for a in anchors)
    for (s1, e1), (s2, e2) in zip(spans, spans[1:]):
        if e1 >= s2:
            raise RuntimeError("overlap %d-%d vs %d-%d" % (s1, e1, s2, e2))
    return "\n\n".join("\n".join(lines[s : e + 1]) for s, e in spans) + "\n"

def pub_crate_methods(text):
    # 拆到独立 impl 块的方法一律 pub(crate)（跨文件调用）
    text = re.sub(r"^    fn ", r"    pub(crate) fn ", text, flags=re.M)
    text = re.sub(r"^    pub\(super\) fn ", r"    pub(crate) fn ", text, flags=re.M)
    return text

def strip_mod(name, text):
    ls = text.split("\n")
    idx = next(i for i, l in enumerate(ls) if l.startswith("mod %s {" % name))
    depth = 0
    started = False
    end = idx
    while end < len(ls):
        depth += ls[end].count("{") - ls[end].count("}")
        if "{" in ls[end]:
            started = True
        if started and depth <= 0:
            break
        end += 1
    out = []
    for l in ls[idx + 1 : end]:
        l += "\n"
        stripped = l.lstrip(" ")
        indent = len(l) - len(stripped)
        out.append(" " * max(indent - 4, 0) + stripped)
    return "".join(out)

# 覆盖对账：1126..2330（impl StructureIo 区间）内全部 fn 必须被组覆盖
GROUPS = {
    "io_core.rs": ["shard_load", "shard_store", "clear_stale_shards", "store_raw", "shard_remove",
                   "new", "load", "store", "exists", "counter_get", "counter_set", "counter_is_dirty",
                   "counter_mark_dirty", "counter_adjust_keep_dirty", "clear_counter",
                   "list_load", "list_store", "set_load", "set_store"],
    "hash_io.rs": ["hget_flat", "hset_flat", "hdel_flat", "hash_load", "hash_load_view", "hash_store",
                   "hget_mixed", "hset_mixed", "hdel_mixed", "hlen_mixed", "hexists_mixed",
                   "hincrby_mixed", "hsetnx_mixed"],
    "io_registry.rs": ["registry_append", "registry_remove", "registry_remove_batch",
                       "sync_member_keys_diff", "write_chunk"],
    "zset_io.rs": ["zscore_mixed", "zincrby_mixed", "zadd_mixed", "zadd_flat_locked", "zrem_mixed",
                   "zrem_victims_locked", "zrem_victims_tree", "zset_tree_peek_view", "zcard_mixed",
                   "zset_load", "zset_load_view", "zset_sorted_view", "zset_range_view", "zset_store"],
    "key_ops.rs": ["key_any_exists", "delete_user_key", "rename_user_key", "purge_user_key",
                   "ttl_load", "ttl_store", "ttl_clear", "is_expired", "expire_if_due"],
}
covered = sorted(sp for anchors in GROUPS.values() for sp in (find_item(a) for a in anchors))
uncovered = []
for i in range(1126, 2331):
    if re.match(r"^    (pub(\(\w+\))?\s+)?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:60]))
if uncovered:
    raise RuntimeError("impl 方法未覆盖: %s" % uncovered[:10])
print("对账通过：impl 方法 %d 个全部覆盖" % len(covered))

OUT.mkdir(exist_ok=True)

HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 3417 行单文件按层拆出）=====
// TLV 编解码与 chunk 常量
mod codec;
mod chunking;
// ZSet 分片树（ZsetTree/TreeShard/peek）
mod zset_tree;
// PAX 表持久化通道
mod pax_persist;
// StructureIo：底层分片读写 + 各结构 IO 族（多 impl 块跨文件）
mod io_core;
mod hash_io;
mod io_registry;
mod zset_io;
mod key_ops;

pub(crate) use codec::*;
pub(crate) use chunking::*;
pub(crate) use hash_io::*;
pub(crate) use io_core::*;
pub(crate) use io_registry::*;
pub(crate) use key_ops::*;
pub(crate) use pax_persist::*;
pub(crate) use zset_io::*;
pub(crate) use zset_tree::*;

#[cfg(test)]
mod tests;
"""

# ---- 顶层锚点 doc 起点动态定界（1-based）----
def top_doc_start(anchor):
    pat = re.compile(r"^(pub(\(\w+\))?\s+)?(fn|struct|enum|const|static|type|trait)\s+%s\b" % re.escape(anchor))
    idx = next(i for i, l in enumerate(lines) if pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s + 1  # 1-based

B_CODEC = 37
B_CHUNK = top_doc_start("CHUNK_SIZE")
B_TREE = top_doc_start("ZsetTree")
B_PAX = top_doc_start("PAX_ZSET_TABLES")
B_MEMBER = top_doc_start("member_key")

def pub_crate_top(text):
    text = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", text, flags=re.M)
    return text

# mod.rs：文件头 1-36 + member_key/dedup 族 + now_ms（impl 后顶层工具）+ 声明
B_NOW = top_doc_start("now_ms")
B_TESTS = next(i + 1 for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
(OUT / "mod.rs").write_text(
    seg(1, 36) + "\n" + seg(B_MEMBER, 1120) + "\n" + seg(B_NOW, B_TESTS - 1) + "\n" + DECL,
    encoding="utf-8")
(OUT / "codec.rs").write_text(HDR + pub_crate_top(seg(B_CODEC, B_CHUNK - 1)) + "\n", encoding="utf-8")
(OUT / "chunking.rs").write_text(HDR + pub_crate_top(seg(B_CHUNK, B_TREE - 1)) + "\n", encoding="utf-8")
(OUT / "zset_tree.rs").write_text(HDR + pub_crate_top(seg(B_TREE, B_PAX - 1)) + "\n", encoding="utf-8")
(OUT / "pax_persist.rs").write_text(HDR + pub_crate_top(seg(B_PAX, B_MEMBER - 1)) + "\n", encoding="utf-8")
print("boundaries:", B_CODEC, B_CHUNK, B_TREE, B_PAX, B_MEMBER)

# StructureIo struct 只在 io_core.rs 定义一次；其余 io_* 只写 impl 分族
struct_span = seg(1121, 1125)  # pub struct StructureIo<'a> { ... }
for name, anchors in GROUPS.items():
    body = pub_crate_methods(slice_methods(anchors))
    head = (HDR + struct_span + "\n\n") if name == "io_core.rs" else HDR
    (OUT / name).write_text(head + "impl<'a> StructureIo<'a> {\n" + body + "}\n", encoding="utf-8")

# tests mod（2331-末尾）自动提取
count = 0
i = 2330
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        depth = 0
        started = False
        k = i
        while k < len(lines):
            depth += lines[k].count("{") - lines[k].count("}")
            if "{" in lines[k]:
                started = True
            if started and depth <= 0:
                break
            k += 1
        (OUT / "tests.rs").write_text(strip_mod("tests", "\n".join(lines[i : k + 1])), encoding="utf-8")
        count += 1
        i = k + 1
        continue
    i += 1

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ") tests:", count)
