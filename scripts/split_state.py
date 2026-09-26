# -*- coding: utf-8 -*-
"""state.rs (1783) → state/ 目录（方法级锚点切分，impl DsqpExecutor 拆分族）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-executor\src\state.rs")
OUT = SRC.parent / "state"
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

def method_span(anchor):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        if lines[e].strip().startswith("//"):
            e += 1
            continue  # 注释行内的花括号不参与配对（doc 示例 {col} 等）
        depth += lines[e].count("{") - lines[e].count("}")
        if "{" in lines[e]:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e

GROUPS = {
    "state_locks.rs": ["acquire_write_lock", "acquire_read_lock", "holds_write_lock", "store_write_guard",
                       "release_all_write_locks", "mark_held_write_table", "unmark_held_write_tables",
                       "held_write_tables_for", "read_generation", "bump_generation",
                       "invalidate_table_external"],
    "state_workspace.rs": ["buffer_insert", "buffer_update", "buffer_delete", "workspace_has_pending_insert",
                           "workspace_is_deleted", "take_workspace", "peek_workspace", "gate_batch_writes"],
    "state_batch.rs": ["execute_batch", "execute_batch_transaction", "remove_batch_txn_start",
                       "discard_batch_txn_buffers", "check_needs_two_phase"],
    "state_accessors.rs": ["vector_stores", "adaptive_state_json", "restore_adaptive_state", "text_indexes",
                           "dedup_indexes", "graph_indexes", "alt_indexes", "camal_tuners",
                           "idempotency_cache", "index_rebuild_lock", "kg_graphs", "graph_rag_engines",
                           "columnar_tables", "embed_manager", "embed_config"],
    "state_builders.rs": ["with_entity_graph", "with_relation_graph", "with_admin_enabled", "with_cache_manager",
                          "with_ttl_manager", "with_audit_manager", "with_rls_config", "with_column_security",
                          "with_authorizer", "with_hook_registry", "with_view_manager", "with_camal_cache",
                          "with_saga_journal_dir", "with_saga_journal_dir_opt", "with_persist_dir",
                          "with_table_locks", "with_table_generations", "with_region_manager",
                          "with_cluster_scaler"],
    "state_ids.rs": ["next_txn_id", "next_auto_id", "recover_auto_id_for_table", "cache_table_key", "get_entity", "with_cdc_manager", "txn_start_times", "txn_finalized", "transql_engine", "workload_tuner"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (method_span(a) for a in g))
covered.append(method_span("new"))
# 对账：impl 区间全部方法
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl DsqpExecutor {"))
impl_end = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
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

def pub_crate_methods(t):
    t = re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)
    return t

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
B_TESTS = impl_end

# mod.rs：头部 + struct + new + 声明
B_NEW = method_span("new")[0]
DECL = """
// ===== 模块拆分（2026-09-26，自原 1783 行单文件按族拆出）=====
// 表锁/世代/缓存失效族
mod state_locks;
// 事务工作缓冲（workspace）族
mod state_workspace;
// 批量执行/事务族
mod state_batch;
// 只读访问器族（各索引/管理器句柄）
mod state_accessors;
// builder 链式配置族
mod state_builders;
// ID/缓存键/实体族
mod state_ids;

#[cfg(test)]
mod executor_state_tests;
#[cfg(test)]
mod executor_state_batch_tests;
#[cfg(test)]
mod executor_state_accessors_tests;
#[cfg(test)]
mod executor_state_tx_tests;
"""
(OUT / "mod.rs").write_text(span(0, B_NEW) + DECL, encoding="utf-8")

for name, anchors in GROUPS.items():
    spans = sorted(method_span(a) for a in anchors)
    body = pub_crate_methods("\n\n".join(span(s, e + 1) for s, e in spans))
    (OUT / name).write_text(HDR + "impl DsqpExecutor {\n" + body + "\n}\n", encoding="utf-8")

# 测试提取（4 mod，区间直切：1651/1740/1770/1775 1-based）
i = B_TESTS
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
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else "tests_%d" % i
        ls = lines[i : k + 1]
        body = [l for l in ls if not (l.startswith("#[cfg(test)]") or l.startswith("mod %s {" % name))]
        while body and body[-1].strip() == "":
            body.pop()
        if body and body[-1].strip() == "}":
            body.pop()
        ded = []
        for l in body:
            st = l.lstrip(" ")
            ind = len(l) - len(st)
            ded.append(" " * max(ind - 4, 0) + st + "\n")
        (OUT / ("%s.rs" % name)).write_text("".join(ded), encoding="utf-8")
        i = k + 1
        continue
    i += 1

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
