# -*- coding: utf-8 -*-
"""pks-engine/lib.rs (1507) → lib.rs 瘦身 + db_*.rs impl 分族文件。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-engine\src\lib.rs")
lines = SRC.read_text(encoding="utf-8").split("\n")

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


def method_span(anchor):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        if lines[e].strip().startswith("//"):
            e += 1
            continue
        depth += lines[e].count("{") - lines[e].count("}")
        if "{" in lines[e]:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e

GROUPS = {
    "db_construct.rs": ["from_components", "open_memory", "open_path", "open_path_lazy",
                        "recover_from_disk", "open_pax_memory"],
    "db_distributed.rs": ["sql_txn_registry_slot", "distributed", "compute_node", "hook_registry",
                          "split_shards", "rebalance_shards", "merge_shards", "is_distributed",
                          "shared_wal", "cxl_pool", "cdc_manager", "cdc_stream",
                          "wire_cdc_peer_observers"],
    "db_ddl.rs": ["has_ttl", "create_table", "drop_table", "clear_all_schemas"],
    "db_api.rs": ["execute", "execute_batch", "cache_stats", "query_audit_log", "audit_log_count",
                  "storage_handle", "entity_graph_handle", "relation_graph", "clear_cache",
                  "list_tables", "get_entity", "table_exists", "storage", "role_registry",
                  "link_identity", "unlink_identity", "set_identity_attr", "clear_identity_attr",
                  "registry", "entity_graph", "try_start_localizing", "finish_localizing", "flush"],
    "db_backup.rs": ["backup", "restore", "cluster_backup", "cluster_restore"],
    "db_async.rs": ["execute_async", "execute_batch_async", "error_response", "collect_batch_results",
                    "execute_batch_transaction_async"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (method_span(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl PksDb {"))
impl_end = next(i for i, l in enumerate(lines) if l.startswith("impl Drop for PksDb {"))
uncovered = []
for i in range(impl_start, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:10])
print("对账通过：%d 方法全覆盖" % len(covered))

def span(a, b):
    return "\n".join(lines[a:b])

OUT = SRC.parent
HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1507 行 lib.rs 拆出 impl 分族）=====
mod db_backup;
mod db_construct;
mod db_ddl;
mod db_distributed;
mod db_api;
mod db_async;
mod db_drop;

pub(crate) use db_api::*;
pub(crate) use db_async::*;
pub(crate) use db_backup::*;
pub(crate) use db_construct::*;
pub(crate) use db_ddl::*;
pub(crate) use db_distributed::*;
"""
(OUT / "db_drop.rs").write_text(
    HDR + seg(impl_end, doc_start(r"^#\[cfg\(test\)\]", impl_end)) + "\n", encoding="utf-8")
for name, anchors in GROUPS.items():
    spans = sorted(method_span(a) for a in anchors)
    body = "\n\n".join(span(s, e + 1) for s, e in spans)
    (OUT / name).write_text(HDR + "impl PksDb {\n" + body + "\n}\n", encoding="utf-8")
SRC.write_text(seg(0, impl_start) + DECL + "\n", encoding="utf-8")
print("lib.rs new lines:", len((SRC.read_text(encoding='utf-8')).split("\n")))
total = 0
for name in list(GROUPS.keys()) + ["db_drop.rs"]:
    f = OUT / name
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, name))
