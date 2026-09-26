# -*- coding: utf-8 -*-
"""bitcask_backend/backend_impl.rs (762) → backend_impl/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-bitcask\src\bitcask_backend\backend_impl.rs")
OUT = SRC.parent / "backend_impl"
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


def _span(anchor):
    pat = re.compile(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
    idx = next(i for i, l in enumerate(lines) if pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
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
    "ddl.rs": ["open", "create_table", "drop_table", "rename_table", "alter_rename_column",
               "alter_add_column", "inject_entity_graph", "table_has_field", "set_camal_cache",
               "list_tables"],
    "insert.rs": ["insert_binary", "insert_binary_with_txn", "insert_many_binary", "insert",
                  "insert_with_txn", "insert_many", "insert_many_with_txn"],
    "update.rs": ["get_raw", "get", "update_binary", "update", "update_with_txn",
                  "update_many_with_txn", "update_atomic", "update_atomic_with_txn",
                  "replace_binary", "replace_many_binary", "replace", "replace_with_txn",
                  "replace_many", "replace_many_with_txn", "delete_binary", "delete",
                  "delete_with_txn"],
    "scan.rs": ["scan_raw", "scan", "scan_projected", "scan_filtered", "scan_range",
                "sealed_region_metas", "scan_filtered_in_regions", "find_range_sorted", "count"],
    "config.rs": ["flush", "apply_camal_config", "set_region_size", "set_gc_threshold",
                  "set_region_size_mb", "set_encryption", "get_encryption_enabled",
                  "get_crypto_provider", "set_compression", "get_compression_enabled",
                  "set_flush_interval_ms", "set_batch_buffer_kb", "get_region_size_mb",
                  "get_flush_interval_ms", "get_gc_threshold"],
    "txn.rs": ["begin", "commit", "rollback", "as_any"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span(a) for a in g))
B_IMPL = next(i for i, l in enumerate(lines) if l.startswith("impl StorageBackend for BitcaskBackend {"))
d = 0
started = False
k = B_IMPL
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
IMPL_END = k
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(B_IMPL + 1, IMPL_END):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过：%d 方法" % len(covered))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 762 行单文件按操作族拆出）=====
// DDL/打开/schema
mod ddl;
// 插入族
mod insert;
// 读/更新/替换/删除族
mod update;
// 扫描族
mod scan;
// 配置族
mod config;
// 事务族 + as_any
mod txn;

pub(crate) use config::*;
pub(crate) use ddl::*;
pub(crate) use insert::*;
pub(crate) use scan::*;
pub(crate) use txn::*;
pub(crate) use update::*;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:B_IMPL]).rstrip() + "\n" + DECL, encoding="utf-8")


def span_text(s, e):
    return "\n".join(lines[s : e + 1])


for gname, anchors in GROUPS.items():
    body = "\n\n".join(span_text(s, e) for s, e in sorted(_span(a) for a in anchors))
    body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
    (OUT / gname).write_text(HDR + "impl StorageBackend for BitcaskBackend {\n" + body + "\n}\n", encoding="utf-8")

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
