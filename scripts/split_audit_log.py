# -*- coding: utf-8 -*-
"""audit_log.rs (1782) → audit/audit_log/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-executor\src\audit\audit_log.rs")
OUT = SRC.parent / "audit_log"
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
            continue
        depth += lines[e].count("{") - lines[e].count("}")
        if "{" in lines[e]:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e

GROUPS = {
    "manager_init.rs": ["new", "from_config", "retention_from_config", "attach_storage",
                        "attach_storage_schema_only", "attach_storage_with_retention", "default"],
    "manager_write.rs": ["writer_loop", "flush_batch", "audit", "record_access", "record_config_change"],
    "manager_query.rs": ["query_audit_log", "audit_log_count", "verify_audit_chain"],
    "manager_gc.rs": ["start_retention_gc", "purge_expired_now", "purge_expired", "shutdown_gc",
                      "shutdown_writer", "drop"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (method_span(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl AuditLogManager {"))
impl_end = next(i for i, l in enumerate(lines) if l.startswith("impl Drop for AuditLogManager {"))
uncovered = []
for i in range(impl_start, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]) and not lines[i].strip().startswith("//"):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:10])
print("对账通过：%d 方法全覆盖" % len(covered))

def span(a, b):
    return "\n".join(lines[a:b])

def pub_crate_methods(t):
    return re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
B_FUNCS = doc_start(r"^fn entry_to_row_values")

DECL = """
// ===== 模块拆分（2026-09-26，自原 1782 行单文件按族拆出）=====
// 管理器构造/存储挂载
mod manager_init;
// 写入通道（writer_loop/flush_batch/audit/record_*）
mod manager_write;
// 查询与链校验
mod manager_query;
// 保留 GC 与关闭（Drop）
mod manager_gc;
// 序列化与哈希链自由函数族
mod entry_codec;

pub(crate) use entry_codec::*;
pub(crate) use manager_gc::*;
pub(crate) use manager_init::*;
pub(crate) use manager_query::*;
pub(crate) use manager_write::*;

#[cfg(test)]
mod audit_log_tests;
"""
B_NEW_IMPL = doc_start(r"^impl Default for AuditLogManager")
(OUT / "mod.rs").write_text(span(0, B_NEW_IMPL) + DECL, encoding="utf-8")
(OUT / "manager_init.rs").write_text(HDR + "impl Default for AuditLogManager {\n"
    + pub_crate_methods(span(*method_span("default"))) + "\n}\n\n"
    + "impl AuditLogManager {\n" + pub_crate_methods("\n\n".join(span(s, e + 1) for s, e in sorted(method_span(a) for a in GROUPS["manager_init.rs"] if a != "default"))) + "\n}\n", encoding="utf-8")
for name in ["manager_write.rs", "manager_query.rs", "manager_gc.rs"]:
    anchors = GROUPS[name]
    spans = sorted(method_span(a) for a in anchors)
    body = pub_crate_methods("\n\n".join(span(s, e + 1) for s, e in spans))
    (OUT / name).write_text(HDR + "impl AuditLogManager {\n" + body + "\n}\n", encoding="utf-8")
(OUT / "entry_codec.rs").write_text(HDR + pub_crate_methods(span(B_FUNCS, B_TESTS)) + "\n", encoding="utf-8")

# 测试提取（B_TESTS 起全部为测试区，内含 #[cfg(test)] 静态与 mod）
# 顶部还有 cfg(test) 的全局/函数（1259-1280），把它们并进 tests 文件头部
test_part = span(B_TESTS, len(lines))
# 提取 mod audit_log_tests（约 1288-1376 区间的 mod tests?）——先看真实结构再切
# 简化：整个测试区放一个文件，保留原结构
(OUT / "audit_log_tests.rs").write_text(HDR + test_part + "\n", encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
