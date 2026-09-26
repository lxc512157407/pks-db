# -*- coding: utf-8 -*-
"""copy_engine.rs (2041) → copy_engine/ 目录（方法级锚点切分）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\copy_engine.rs")
OUT = SRC.parent / "copy_engine"
lines = SRC.read_text(encoding="utf-8").split("\n")

def top_doc_start(anchor):
    pat = re.compile(r"^(pub(\(\w+\))?\s+)?(async\s+)?(fn|struct|enum|const|static|type|trait|impl)\s+%s\b" % re.escape(anchor))
    idx = next(i for i, l in enumerate(lines) if pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s

def find_method(anchor):
    pat = re.compile(r"^    (pub(\(\w+\))?\s+)?(async\s+)?fn\s+%s\b" % re.escape(anchor))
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
    e = idx
    while e < len(lines):
        depth += lines[e].count("{") - lines[e].count("}")
        if "{" in lines[e]:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e

def span(a, b):
    return "\n".join(lines[a:b])

def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    t = re.sub(r"^async fn ", r"pub(crate) async fn ", t, flags=re.M)
    t = re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)
    t = re.sub(r"^    async fn ", r"    pub(crate) async fn ", t, flags=re.M)
    t = re.sub(r"^    pub\(super\) (fn|async fn) ", r"    pub(crate) \1 ", t, flags=re.M)
    return t

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

# 方法分组（方法名 → 组）
GROUPS = {
    "engine_builders.rs": ["new", "with_batch_size", "with_parallelism", "with_buffer_mb",
                           "with_memory_limit_mb", "with_compression", "with_vectorized_write",
                           "with_encryption", "with_checksum"],
    "engine_copy.rs": ["copy", "copy_cancellable"],
    "engine_progress.rs": ["write_batch_isolating_errors", "copy_with_progress"],
    "engine_introspect.rs": ["table_exists", "count_source_rows", "infer_entity_from_external",
                             "copy_all", "copy_where"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (find_method(a) for a in g))
# 对账：impl 区间（163..1005 行附近）全部方法覆盖
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl<'a> CopyEngine<'a> {"))
impl_end = 1005
uncovered = []
for i in range(impl_start, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过：%d 方法全覆盖" % len(covered))

B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))

DECL = """
// ===== 模块拆分（2026-09-26，自原 2041 行单文件按层拆出）=====
// CopyEngine 构建器与主复制流程
mod engine_head;
mod engine_builders;
mod engine_copy;
mod engine_progress;
// 外部表内省（table_exists/count/infer）
mod engine_introspect;
// 工具函数（quote_col/加密/校验和）
mod engine_utils;
// 外部表元数据持久化（__foreign_tables）
mod foreign_meta;

pub use engine_head::*;
pub use foreign_meta::*;
pub(crate) use engine_builders::*;
pub(crate) use engine_copy::*;
pub(crate) use engine_progress::*;
pub(crate) use engine_introspect::*;
pub(crate) use engine_utils::*;

#[cfg(test)]
mod kind_roundtrip_tests;
#[cfg(test)]
mod copy_engine_deep_tests;
#[cfg(test)]
mod copy_batch_fp_tests;
"""

B_UTILS = top_doc_start("quote_col")
B_FOREIGN = top_doc_start("SYS_FOREIGN_TABLES")
B_STRUCT_END = impl_start  # struct+validate_condition 区间 0..impl_start

(OUT / "mod.rs").write_text(span(0, 51) + "\n" + DECL, encoding="utf-8")
_head = span(49, impl_start)
# CopyEngine struct 字段跨文件方法访问 -> pub(crate)
_head_lines = []
_in_struct = False
for _l in _head.split(chr(10)):
    if _l.startswith("pub struct CopyEngine"):
        _in_struct = True
    elif _in_struct and _l == "}":
        _in_struct = False
    elif _in_struct and re.match(r"^    [a-z_]+: ", _l):
        _l = _l.replace("    ", "    pub(crate) ", 1)
    _head_lines.append(_l)
(OUT / "engine_head.rs").write_text(HDR + chr(10).join(_head_lines) + chr(10), encoding="utf-8")

for name, anchors in GROUPS.items():
    spans = sorted(find_method(a) for a in anchors)
    body = "\n\n".join(span(s, e + 1) for s, e in spans)
    body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
    body = re.sub(r"^    async fn ", r"    pub(crate) async fn ", body, flags=re.M)
    (OUT / name).write_text(HDR + "impl<'a> CopyEngine<'a> {\n" + body + "\n}\n", encoding="utf-8")

(OUT / "engine_utils.rs").write_text(HDR + pub_crate(span(B_UTILS, B_FOREIGN)) + "\n", encoding="utf-8")
(OUT / "foreign_meta.rs").write_text(HDR + pub_crate(span(B_FOREIGN, B_TESTS)) + "\n", encoding="utf-8")

# 测试提取（3 个 mod，按原文件行号直切——字符字面量 '{' 干扰花括号配对）
TESTS = [("kind_roundtrip_tests", 1435, 1493), ("copy_engine_deep_tests", 1494, 1921), ("copy_batch_fp_tests", 1922, 2041)]
for name, a, b in TESTS:
    ls = lines[a - 1 : b]
    body = [l for l in ls if not (l.startswith("#[cfg(test)]") or l.startswith("mod %s {" % name))]
    while body and body[-1].strip() == "":
        body.pop()
    if body and body[-1].strip() == "}":
        body.pop()
    ded = []
    for l in body:
        st = l.lstrip(" ")
        ind = len(l) - len(st)
        ded.append(" " * max(ind - 4, 0) + st + chr(10))
    (OUT / ("%s.rs" % name)).write_text("".join(ded), encoding="utf-8")

total = 0
