# -*- coding: utf-8 -*-
"""pax_table_write.rs → pax_table_write/ 目录（方法级锚点切分版）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_backend\pax_table_write.rs")
OUT = SRC.parent / "pax_table_write"
lines = SRC.read_text(encoding="utf-8").split("\n")

def find_item(anchor, indent=""):
    """锚点项（含前导 /// 与 #[）起止行。indent 为 '    ' 时匹配 impl 方法。"""
    pat = re.compile(
        r"^%s(pub(\(\w+\))?\s+)?(fn|struct|enum|const|static|type|trait)\s+%s\b" % (indent, re.escape(anchor))
    )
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
        if started and depth <= 0:
            break
        end += 1
    return start, end  # 0-based 闭

def span_text(s, e):
    return "\n".join(lines[s : e + 1])

def slice_items(anchors, indent=""):
    spans = sorted(find_item(a, indent) for a in anchors)
    # 重叠检测
    for (s1, e1), (s2, e2) in zip(spans, spans[1:]):
        if e1 >= s2:
            raise RuntimeError("overlap: %d-%d vs %d-%d" % (s1, e1, s2, e2))
    return "\n\n".join(span_text(s, e) for s, e in spans) + "\n"

def pub_super_methods(text):
    text = re.sub(r"^    fn ", r"    pub(crate) fn ", text, flags=re.M)
    # 原 pub(super) 在子模块中少一层可见性，提升为 pub(crate)
    return re.sub(r"^    pub\(super\) fn ", r"    pub(crate) fn ", text, flags=re.M)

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

OUT.mkdir(exist_ok=True)

MOD_TAIL = """
// ===== 模块拆分（2026-09-26，自原 3738 行单文件按层拆出；测试模块原名单独成文件）=====
// 值列构建器：Vec<Value> → typed buffer（schema 驱动）
mod value_columns;
mod value_columns_str;
// PaxBlock 构建：CompactValue 直建主入口
mod block_build;
// build_gen_col_* 按类型分族
mod gen_cols_f64;
mod gen_cols_i64;
mod gen_cols_str_misc;
mod gen_cols_temporal;
// raw 字节路径 + 累加器/finalize
mod raw_build;
// 解码族：快路径 / 慢路径 / 字符串慢路径
mod fast_decode;
mod decode_slow;
mod decode_str;
// 写缓冲与重聚簇
mod write_buffer;

// 层级修正：拆分后子模块的 super 少一层，re-export 父模块符号
pub(super) use super::PaxTable;
pub(super) use super::pax_blocks;
pub(super) use super::TypedColumnSlice;
pub(super) use value_columns::*;
pub(super) use value_columns_str::*;


#[cfg(test)]
mod pax_write_buffer_tests;
#[cfg(test)]
mod pax_write_block_build_tests;
#[cfg(test)]
mod pax_write_d9_typed_column_tests;
#[cfg(test)]
mod pax_recluster_with_key_tests;
#[cfg(test)]
mod pax_write_deep_value_column_tests;
#[cfg(test)]
mod slow_decode_lib_tests;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:109]) + "\n" + MOD_TAIL, encoding="utf-8")

HDR = "use super::*;\n"

(OUT / "value_columns.rs").write_text(
    HDR + re.sub(r"^fn ", "pub(super) fn ",
                 slice_items(["build_value_column", "build_i64_value_column", "build_i64_temporal_value_column",
                              "build_typed_temporal_value_column", "build_uuid_value_column",
                              "build_vector_value_column", "build_f64_value_column", "build_bool_value_column"]),
                 flags=re.M),
    encoding="utf-8")
(OUT / "value_columns_str.rs").write_text(
    HDR + re.sub(r"^fn ", "pub(super) fn ",
                 slice_items(["build_str_value_column", "build_decimal_value_column",
                              "build_typed_i64_column", "build_typed_f64_column", "build_typed_str_column"]),
                 flags=re.M),
    encoding="utf-8")

def span_list(spans):
    return "\n\n".join(span_text(s, e) for s, e in spans)

GROUPS = [
    ("block_build.rs", ["build_block_only", "build_block_from_values", "build_block_from_compact_values",
                        "build_block_generic"]),
    ("gen_cols_f64.rs", ["build_gen_col_decimal", "build_gen_col_f64", "build_gen_f64_fast", "build_gen_f64_slow"]),
    ("gen_cols_i64.rs", ["build_gen_col_i64", "build_gen_i64_fast", "build_gen_i64_slow"]),
    ("gen_cols_str_misc.rs", ["build_gen_col_str", "build_gen_col_bool"]),
    ("gen_cols_temporal.rs", ["build_gen_col_temporal", "build_gen_col_vector", "build_gen_col_uuid"]),
    ("raw_build.rs", ["build_block_from_typed", "build_block_from_raw_v2", "build_block_from_raw_v3",
                      "build_block_from_raw", "compute_col_kinds", "alloc_accs", "fill_null_row",
                      "push_null", "finalize_column"]),
    ("fast_decode.rs", ["try_fast_path_decode", "fast_decode_i64", "fast_decode_f64", "fast_decode_bool"]),
    ("decode_slow.rs", ["decode_slow_path_field", "decode_slow_i64", "decode_i64_from_compact",
                        "decode_slow_f64", "decode_f64_from_compact", "decode_slow_bool"]),
    ("decode_str.rs", ["decode_slow_str"]),
    ("write_buffer.rs", ["register_block", "register_blocks_batch", "flush_buffer_compact",
                         "insert_compact_batch", "flush_buffer", "recluster_sorted"]),
]

# 全局连续性校验：全部方法 spans 合并排序，相邻间隙 >2 行 = 有方法被遗漏
all_spans = []
for _, anchors in GROUPS:
    for a in anchors:
        all_spans.append(find_item(a, indent="    "))
all_spans.sort()
for (s1, e1), (s2, e2) in zip(all_spans, all_spans[1:]):
    if s2 - e1 > 3:
        raise RuntimeError("漏方法：span %d-%d 与 %d-%d 之间有 %d 行未覆盖" % (s1, e1, s2, e2, s2 - e1 - 1))
print("覆盖校验通过：%d..%d 无遗漏" % (all_spans[0][0], all_spans[-1][1]))

for name, anchors in GROUPS:
    spans = sorted(find_item(a, indent="    ") for a in anchors)
    body = pub_super_methods(span_list(spans))
    (OUT / name).write_text(HDR + "impl super::PaxTable {\n" + body + "}\n", encoding="utf-8")

# 测试模块
def find_item_end(i):
    depth = 0
    started = False
    j = i
    while j < len(lines):
        depth += lines[j].count("{") - lines[j].count("}")
        if "{" in lines[j]:
            started = True
        if started and depth <= 0:
            return j
        j += 1
    raise RuntimeError("unbalanced")

count = 0
i = 0
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        if m:
            end = find_item_end(i)
            body = strip_mod(m.group(1), "\n".join(lines[i : end + 1]))
            (OUT / ("%s.rs" % m.group(1))).write_text(body, encoding="utf-8")
            count += 1
            i = end + 1
            continue
    i += 1

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ") tests:", count)
