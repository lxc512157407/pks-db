# -*- coding: utf-8 -*-
"""arrow_conv.rs → arrow_conv/ 目录模块（锚点自动定位版）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\arrow_conv.rs")
OUT = SRC.parent / "arrow_conv"
lines = SRC.read_text(encoding="utf-8").split("\n")

def find_item(anchor):
    """返回 (起行, 止行) 1-based 闭区间：anchor 前连续 /// 与 #[ 块为起点，花括号配对为止。"""
    pat = re.compile(r"^(pub\s+)?(fn|struct|enum|const|static|type|trait|impl)\s+%s\b" % re.escape(anchor))
    idx = None
    for i, l in enumerate(lines):
        if pat.match(l):
            idx = i
            break
    if idx is None:
        raise RuntimeError("anchor not found: " + anchor)
    start = idx
    while start > 0:
        prev = lines[start - 1].strip()
        if prev.startswith("///") or prev.startswith("#["):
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
    return start + 1, end + 1

def slice_items(anchors):
    """多个项合成一段（按文件顺序），区间之间补空行。"""
    spans = sorted(find_item(a) for a in anchors)
    parts = []
    for a, b in spans:
        parts.append("\n".join(lines[a - 1 : b]))
    return "\n\n".join(parts) + "\n"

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

def pub_super(text):
    return re.sub(r"^(fn|struct|enum|const|static|type|trait) ", r"pub(super) \1 ", text, flags=re.M)

OUT.mkdir(exist_ok=True)

HDR_SCHEMA = """use super::*;
use crate::entity::{EntityDef, FieldDef, FieldType};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
"""
HDR_CHUNK = """use super::*;
use crate::entity::{FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{ChunkColumn, ColumnarChunk, CompactValue, NullMask, Row};
use datafusion::arrow::array::ArrayRef;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;
"""
HDR_PRED = """use super::*;
use crate::storage::pks_backend::{ColumnarChunk, CompactValue};
use std::collections::HashMap;
"""
HDR_ZERO = """use super::*;
use crate::entity::FieldType;
use crate::storage::pks_backend::{ChunkColumn, CompactValue, NullMask};
use datafusion::arrow::array::{
    ArrayDataBuilder, ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array,
    Float32Array, Float64Array, Int64Array, StringArray, Time64MicrosecondArray,
    TimestampMicrosecondArray, UInt16Array, UInt32Array, UInt64Array, UInt8Array, make_array,
};
use datafusion::arrow::buffer::{BooleanBuffer, Buffer, NullBuffer};
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
"""
HDR_ROWS = """use super::*;
use crate::entity::{FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{CompactValue, Row};
use datafusion::arrow::array::{ArrayRef, Date32Array, Decimal128Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field};
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
"""
HDR_JSON = """use super::*;
use datafusion::arrow::array::Array;
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::record_batch::RecordBatch;
"""

MOD_TAIL = """
// ===== 模块拆分（2026-09-26，自原 3938 行单文件按层拆出；测试模块原名单独成文件）=====
// 类型映射：FieldType↔Arrow DataType / EntityDef↔Schema 正反映射
mod schema;
// chunk 合并与裁剪：ColumnarChunk→RecordBatch、多 chunk 合并
mod chunk_merge;
// plan38 C 案谓词下推：ScanPredicate + chunk_live_rows 行级裁剪
mod predicate;
// plan32 G2 零拷贝：干净块共享列 Arc→Arrow 直通包装
mod zero_copy;
// 行路径：Row/CompactValue → RecordBatch
mod rows_batch;
// Arrow → JSON/PKS 行输出（HTTP/外部响应）
mod to_json;

pub use chunk_merge::*;
pub use predicate::*;
pub use rows_batch::*;
pub use schema::*;
pub use to_json::*;
pub use zero_copy::*;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:22]) + "\n" + MOD_TAIL, encoding="utf-8")
(OUT / "schema.rs").write_text(
    HDR_SCHEMA + slice_items(["field_type_to_arrow", "fields_to_schema", "entity_to_arrow_schema",
                              "arrow_to_pks", "arrow_schema_to_entity"]), encoding="utf-8")
(OUT / "chunk_merge.rs").write_text(
    HDR_CHUNK + pub_super(slice_items(["columnar_chunk_to_record_batch", "merge_columnar_chunks",
                                       "concat_chunk_column"])), encoding="utf-8")
(OUT / "predicate.rs").write_text(
    HDR_PRED + pub_super(slice_items(["ScanPredicate", "PredicateOp", "PredValue", "chunk_live_rows",
                                      "cmp_f64", "prune_chunk_by_rows"])), encoding="utf-8")
(OUT / "zero_copy.rs").write_text(
    HDR_ZERO + pub_super(slice_items(["columnar_chunk_into_record_batch", "primitive_data_builder",
                                      "nullmask_to_validity", "primitive_i64_from_parts",
                                      "primitive_i32_from_parts", "primitive_f64_from_parts",
                                      "SharedNative", "primitive_shared", "utf8_shared_from_parts",
                                      "shared_varstr_to_borrowed", "boolean_from_parts",
                                      "utf8_from_parts", "decimal_from_parts",
                                      "build_column_from_chunk"])), encoding="utf-8")
(OUT / "rows_batch.rs").write_text(
    HDR_ROWS + pub_super(slice_items(["rows_to_record_batch", "format_decimal_from_i128", "build_column"])),
    encoding="utf-8")
(OUT / "to_json.rs").write_text(
    HDR_JSON + pub_super(slice_items(["iso_to_days", "civil_from_days", "time_parts_from_us",
                                      "record_batches_to_rows", "record_batches_to_pk_rows",
                                      "record_batches_to_pk_rows_allow_null_pk",
                                      "record_batches_to_pk_rows_nopk", "NULL_PK_SENTINEL",
                                      "extract_i64", "array_value_to_json"])), encoding="utf-8")

# ---- 测试模块自动定位 ----
i = 0
test_count = 0
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]") or lines[i].startswith("#[cfg(all(test"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        if m:
            depth = 0
            started = False
            k = j
            while k < len(lines):
                depth += lines[k].count("{") - lines[k].count("}")
                if "{" in lines[k]:
                    started = True
                if started and depth <= 0:
                    break
                k += 1
            body = strip_mod(m.group(1), "\n".join(lines[i : k + 1]))
            (OUT / ("%s.rs" % m.group(1))).write_text(body, encoding="utf-8")
            test_count += 1
            i = k + 1
            continue
    i += 1

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ") tests:", test_count)
