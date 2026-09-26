# -*- coding: utf-8 -*-
"""pks_provider.rs (2953) → pks_provider/ 目录。

trait impl 单块约束下，四个巨型方法（scan/insert_into/delete_from/update）
抽壳：方法体 → 自由 async fn（self→provider），trait impl 留薄壳。
"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\pks_provider.rs")
OUT = SRC.parent / "pks_provider"
lines = SRC.read_text(encoding="utf-8").split("\n")

def seg(a, b):
    return "\n".join(lines[a - 1 : b])

def body_of(start, end):
    """方法区间（1-based 闭）→ (签名头含'{', 体文本, 缩进)。体 = 首{行之后..尾}行之前。"""
    head = []
    i = start - 1
    while i < end:
        head.append(lines[i])
        if "{" in lines[i]:
            break
        i += 1
    # 体：{ 行之后到 end-1（尾 } 行是 end-1 0-based）
    body = lines[i + 1 : end - 1]
    # 去一级缩进（4 空格）
    out = []
    for l in body:
        l2 = l.rstrip("\n")
        st = l2.lstrip(" ")
        ind = len(l2) - len(st)
        out.append(" " * max(ind - 4, 0) + st)
    return "\n".join(head), "\n".join(out)

def shell(head, call):
    return head + "\n" + call + "\n    }\n"

OUT.mkdir(exist_ok=True)

HDR = "use super::*;\n"

# ---- 壳方法体 ----
BIG = [
    ("scan", 99, 374, "scan_impl(self, state, projection, filters, limit).await"),
    ("insert_into", 477, 609, "insert_into_impl(self, state, input, insert_op).await"),
    ("delete_from", 619, 808, "delete_from_impl(self, state, filters).await"),
    ("update", 814, 991, "update_impl(self, state, assignments, filters).await"),
]
shells = {}
impl_bodies = []
for name, a, b, call in BIG:
    head, body = body_of(a, b)
    shells[name] = shell(head, call)
    impl_bodies.append((name, body))

# ---- 自由函数区间组（1-based 闭）----
GROUPS = {
    "expr_eval.rs": (1148, 1500),
    "pushdown_range.rs": (1596, 1827),
}
fn_pushdown_filters = [(1505, 1595), (1828, 2075)]

# 修 self→provider（词边界）
def self_to_provider(t):
    t = re.sub(r"\bSelf::", "PksTableProvider::", t)
    return re.sub(r"\bself\b", "provider", t)

DECL = """
// ===== 模块拆分（2026-09-26，自原 2953 行单文件按层拆出）=====
// TableProvider trait impl（scan/DML 巨型方法体抽壳至 *_impl）
mod provider_trait;
// 表达式行内求值族（row_matches_expr/eval_expr_with_row/值转换）
mod expr_eval;
// 谓词下推：等值/范围提示两族
mod pushdown_filters;
mod pushdown_range;
// 巨型方法体（自由 async fn，self→provider）
mod scan_impl;
mod dml_impls;

pub(crate) use dml_impls::*;
pub(crate) use expr_eval::*;
pub(crate) use provider_trait::*;
pub(crate) use pushdown_filters::*;
pub(crate) use pushdown_range::*;
pub(crate) use scan_impl::*;
"""

# mod.rs：1-89 + impl#2（1020-1147）+ 声明（测试声明延后动态拼接）
TEST_MODS = []
(OUT / "mod.rs").write_text(seg(1, 87) + "\n" + seg(1020, 1147) + "\n" + DECL, encoding="utf-8")

# provider_trait.rs：impl TableProvider（90-1019，巨型方法替换为壳）
parts = []
i = 90
repl = {a: shells[n] for n, a, b, c in BIG}
cuts = sorted([(a, b) for n, a, b, c in BIG])
for a, b in cuts:
    if i < a:
        parts.append(seg(i, a - 1))
    parts.append(repl[a])
    i = b + 1
if i <= 1019:
    parts.append(seg(i, 1019))
trait_body = "\n".join(parts)
TRAIT_HDR = """use super::*;
use datafusion::arrow::datatypes::{Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::datasource::MemTable;
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::{Expr, Operator, TableProviderFilterPushDown, TableType};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::collections::HashMap;
use std::sync::Arc;

"""
(OUT / "provider_trait.rs").write_text(TRAIT_HDR + "#[async_trait]\n" + trait_body + "\n", encoding="utf-8")

# *_impl 文件
fn_hdr = """use super::*;
use datafusion::arrow::datatypes::{Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::{DataFusionError, Result};
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::Expr;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::collections::HashMap;
use std::sync::Arc;
"""
(OUT / "scan_impl.rs").write_text(
    fn_hdr + "pub(crate) async fn scan_impl(\n    provider: &PksTableProvider,\n    state: &dyn datafusion::catalog::Session,\n    projection: Option<&Vec<usize>>,\n    filters: &[Expr],\n    limit: Option<usize>,\n) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {\n"
    + self_to_provider(impl_bodies[0][1]) + "\n}\n", encoding="utf-8")
(OUT / "dml_impls.rs").write_text(
    fn_hdr + "\n".join(
        "pub(crate) async fn %s(\n    provider: &PksTableProvider,\n%s) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {\n%s\n}\n" % (
            nm + "_impl",
            {"insert_into": "    state: &dyn datafusion::catalog::Session,\n    input: Arc<dyn ExecutionPlan>,\n    insert_op: datafusion::logical_expr::dml::InsertOp,\n",
             "delete_from": "    state: &dyn datafusion::catalog::Session,\n    filters: Vec<Expr>,\n",
             "update": "    state: &dyn datafusion::catalog::Session,\n    assignments: Vec<(String, Expr)>,\n    filters: Vec<Expr>,\n"}[nm],
            self_to_provider(body))
        for nm, body in impl_bodies[1:]
    ), encoding="utf-8")

# 自由函数组
def pub_crate(t):
    return re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)

(OUT / "expr_eval.rs").write_text(HDR + pub_crate(seg(*GROUPS["expr_eval.rs"])) + "\n", encoding="utf-8")
(OUT / "pushdown_range.rs").write_text(HDR + pub_crate(seg(*GROUPS["pushdown_range.rs"])) + "\n", encoding="utf-8")
(OUT / "pushdown_filters.rs").write_text(HDR + pub_crate("\n\n".join(seg(a, b) for a, b in fn_pushdown_filters)) + "\n", encoding="utf-8")

# 测试模块自动提取（2076 起）
count = 0
i = 2075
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
        name = m.group(1) if m else ("tests%d" % count)
        ls = "\n".join(lines[i : k + 1]).split("\n")
        # 剥 #[cfg]/mod 行/尾 }
        body_lines = []
        for l in ls:
            if l.startswith("#[cfg(test)]") or l.startswith("mod "):
                continue
            body_lines.append(l)
        # 去尾多余 }
        while body_lines and body_lines[-1].strip() == "":
            body_lines.pop()
        if body_lines and body_lines[-1].strip() == "}":
            body_lines.pop()
        ded = []
        for l in body_lines:
            st = l.lstrip(" ")
            ind = len(l) - len(st)
            ded.append(" " * max(ind - 4, 0) + st + "\n")
        (OUT / ("%s.rs" % name)).write_text("".join(ded), encoding="utf-8")
        TEST_MODS.append(name)
        count += 1
        i = k + 1
        continue
    i += 1

# mod.rs 重写：追加动态测试声明
dyn_decl = "\n".join("#[cfg(test)]\nmod %s;" % m for m in TEST_MODS)
(OUT / "mod.rs").write_text(seg(1, 87) + "\n" + seg(1020, 1147) + "\n" + DECL + dyn_decl + "\n", encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ") tests:", count)
