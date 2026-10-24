//! KNN post-filter 第二阶段的**行级谓词求值器**（2026-10-22）。
//!
//! ## 为什么要有独立的求值器
//! `knn_postfilter` 的两阶段形态是：ANN 出过采样候选 → 候选集内精确求值原 WHERE。
//! 第二阶段的**数据源**决定了它的成本：
//!
//! - 旧实现：把候选 id 拼成 `pk IN (...)` 交给 DataFusion，数据源仍是**整张表**。
//!   `pks_provider::supports_filters_pushdown` 的判定基元 `try_push_filter` 只认
//!   六个二元算子（见 `try_push_filter_with_scalar` 的 `Eq/NotEq/Lt/LtEq/Gt/GtEq`
//!   分支），**`IN` 列表不在其中** → 该谓词被标 `Unsupported` → 优化器不把谓词
//!   交给 scan，scan 也不会据此做主键裁剪 → 第二阶段实为 **O(N) 全表扫 +
//!   逐行 FilterExec**，候选集没有换来任何 I/O 收益。
//! - 新实现：候选 id 走 `knn_fetch_rows`（主键直读，候选数次点查），行读出后在
//!   Rust 侧直接用本模块求值 WHERE。第二阶段从 O(N) 降到 O(候选)。
//!
//! ## 保守正确纪律（与 `knn_postfilter` 同体系）
//! 求值器**只对自己完全有把握的形式**返回 `Some(bool)`；任何拿不准的形式
//! （函数 / 表达式 / NULL 参与比较 / 跨型比较…）一律 `None` → 调用方回落到
//! DataFusion 精确路径。**宁可慢，绝不返回可能不完整或错误的结果。**
//!
//! SQL 三值逻辑里 `NULL` 参与比较的结果为 unknown（不等于 true）；本求值器对此
//! 同样返回 `None`（回落），不用 `Some(false)` 去赌语义。

use serde_json::Value as JsonValue;
use sqlparser::ast::{BinaryOperator, Expr, Ident, UnaryOperator, Value as SqlValue, ValueWithSpan};
use std::cmp::Ordering;
use std::collections::HashMap;

/// 行类型：`knn_fetch_rows` 的产出形态，也是 DSQP 响应的行形态。
pub(crate) type RowMap = HashMap<String, JsonValue>;

/// 求值 `WHERE` 表达式。
///
/// - `Some(true | false)`：本行命中 / 不命中（求值器完全理解该形式）；
/// - `None`：形式不支持，或真值未知 → **调用方必须回落精确路径**。
pub(crate) fn eval_selection(expr: &Expr, row: &RowMap) -> Option<bool> {
    match expr {
        Expr::Nested(inner) => eval_selection(inner, row),
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And => match (eval_selection(left, row), eval_selection(right, row)) {
                (Some(a), Some(b)) => Some(a && b),
                // SQL AND 不能对 unknown 短路：任一侧 None ⇒ 整句 None。
                _ => None,
            },
            BinaryOperator::Or => match (eval_selection(left, row), eval_selection(right, row)) {
                (Some(a), Some(b)) => Some(a || b),
                // `true OR unknown = true` 是合法吸收，但这里不吸收：未知侧
                // 若另行计价可能整体改变结果集，与保守正确相比不值当。
                _ => None,
            },
            BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq => eval_comparison(op, left, row, right),
            _ => None,
        },
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr,
        } => eval_selection(expr, row).map(|v| !v),
        _ => None,
    }
}

/// `列 op 字面量` 形的比较求值。
fn eval_comparison(op: &BinaryOperator, left: &Expr, row: &RowMap, right: &Expr) -> Option<bool> {
    // 形 A：`列 op 字面量`
    if let Some(col) = as_column(left)
        && let Some(lit) = as_literal(right)
    {
        return apply_cmp(op, read_cell(row, &col)?, &lit);
    }
    // 形 B：`字面量 op 列` → 翻转算子后同形 A（PG 支持该写法）。
    if let Some(lit) = as_literal(left)
        && let Some(col) = as_column(right)
    {
        let flipped = match op {
            BinaryOperator::Lt => BinaryOperator::Gt,
            BinaryOperator::LtEq => BinaryOperator::GtEq,
            BinaryOperator::Gt => BinaryOperator::Lt,
            BinaryOperator::GtEq => BinaryOperator::LtEq,
            other => other.clone(),
        };
        return apply_cmp(&flipped, read_cell(row, &col)?, &lit);
    }
    None
}

fn apply_cmp(op: &BinaryOperator, cell: &JsonValue, lit: &JsonValue) -> Option<bool> {
    let ord = compare_json(cell, lit)?;
    Some(match op {
        BinaryOperator::Eq => ord == Ordering::Equal,
        BinaryOperator::NotEq => ord != Ordering::Equal,
        BinaryOperator::Lt => ord == Ordering::Less,
        BinaryOperator::LtEq => ord != Ordering::Greater,
        BinaryOperator::Gt => ord == Ordering::Greater,
        BinaryOperator::GtEq => ord != Ordering::Less,
        _ => return None,
    })
}

/// 按列名取行值。
///
/// SQL 标识符的大小写规则（不带引号一律折叠小写）在各存储路径上可能有差异，这里
/// 做「精确 → 小写 → 大写」三级查找；**列不存在返回 None**（缺失列按 SQL NULL
/// 参与比较、真值未知 → 回落）。
fn read_cell<'a>(row: &'a RowMap, col: &str) -> Option<&'a JsonValue> {
    if let Some(v) = row.get(col) {
        return Some(v);
    }
    // 未精确命中时再按「忽略大小写」扫一遍：行键可能保留建列时的混合大小写
    // （只试全小写/全大写两档，匹配不到 `Cat` 这样的键）。
    row.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(col))
        .map(|(_, v)| v)
}

/// 表达式 → 列名：支持单段列名与限定名（`t.cat` 取末段）。
fn as_column(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Identifier(Ident { value, .. }) => Some(value.clone()),
        Expr::CompoundIdentifier(idents) => idents.last().map(|i| i.value.clone()),
        _ => None,
    }
}

/// 表达式 → JSON 字面量。**仅**接受可直接比较的标量类型；其余返回 None
/// （含 NULL —— NULL 参与比较真值未知，走保守回落）。
fn as_literal(expr: &Expr) -> Option<JsonValue> {
    let Expr::Value(ValueWithSpan { value, span: _ }) = expr else {
        return None;
    };
    match value {
        SqlValue::Number(n, _) => {
            // 先整数后浮点：整数形态走 i128，避免 f64 精度把大整数的差别抹平。
            if let Ok(i) = n.parse::<i128>()
                && let Some(v) = serde_json::Number::from_i128(i)
            {
                return Some(JsonValue::Number(v));
            }
            n.parse::<f64>().ok().map(JsonValue::from)
        }
        SqlValue::SingleQuotedString(s) => Some(JsonValue::String(s.clone())),
        SqlValue::Boolean(b) => Some(JsonValue::Bool(*b)),
        _ => None,
    }
}

/// 两个 JSON 标量的全序比较。
///
/// 跨型（`1 < 'a'`）返回 None —— 交 DataFusion 精确路径去仲裁，不在标量层猜
/// 隐式转换语义。两侧都是整数时走 i128 精确比较。
fn compare_json(a: &JsonValue, b: &JsonValue) -> Option<Ordering> {
    match (a, b) {
        (JsonValue::Null, _) | (_, JsonValue::Null) => None,
        (JsonValue::Bool(x), JsonValue::Bool(y)) => Some(x.cmp(y)),
        (JsonValue::String(x), JsonValue::String(y)) => Some(x.cmp(y)),
        (JsonValue::Number(x), JsonValue::Number(y)) => match x.as_i128_checked().zip(y.as_i128_checked()) {
            Some((xi, yi)) => Some(xi.cmp(&yi)),
            None => x.as_f64()?.partial_cmp(&y.as_f64()?),
        },
        // 其余跨型组合（数字 vs 数字字符串等）：PgQL 的类型系统说了算，这里不猜。
        _ => None,
    }
}

/// `serde_json::Number` 的精确整数获取（非整数形态返回 None）。
trait AsI128 {
    fn as_i128_checked(&self) -> Option<i128>;
}

impl AsI128 for serde_json::Number {
    fn as_i128_checked(&self) -> Option<i128> {
        if !self.is_i64() && !self.is_u64() {
            return None;
        }
        self.as_i64()
            .map(i128::from)
            .or_else(|| self.as_u64().map(i128::from))
    }
}

/// 静态能力判定：该谓词的形式**能否**被本求值器完整求值（与行数据无关）。
///
/// EXPLAIN 用它决定第二阶段的实际形态文案（快路径 vs SQL 二次查），保证
/// 「计划所标示的路径 = 实际执行的路径」这一不允许漂移的纪律。
/// 结构判据与 `eval_selection` 同形：唯一差别是这里不看行值，故「列不
/// 存在」不会把 supported 打下来（属于 schema 异常，执行期由 None 兜住）。
pub(crate) fn statically_supported(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(inner) => statically_supported(inner),
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And | BinaryOperator::Or => {
                statically_supported(left) && statically_supported(right)
            }
            BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq => comparison_supported(op, left, right),
            _ => false,
        },
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr,
        } => statically_supported(expr),
        _ => false,
    }
}

/// 谓词引用的列名集合 —— 供第二阶段「按谓词列窄读」（列裁剪）使用。
///
/// **安全契约**：仅当 `statically_supported(expr)` 为真才返回 `Some`，且本函数
/// 的遍历形与 `statically_supported` **逐 node 对齐** ⇒「认得」⟺「能提全」。
/// 万一漏提一列，窄读出的行就没有该列 ⇒ `eval_selection` 返回 `None` ⇒ 整句
/// 回落 SQL 精确路径。也就是漂移的代价是**变慢**，不会**算错**。
pub(crate) fn selection_columns(expr: &Expr) -> Option<Vec<String>> {
    if !statically_supported(expr) {
        return None;
    }
    let mut out = Vec::new();
    collect_columns(expr, &mut out);
    Some(out)
}

/// A③（2026-10-24）：谓词整体分解为「列 = 标量字面量」的 AND 合取 → 等值对映射。
///
/// 供图遍历元数据过滤（`knn_graph_filtered_search_meta`）使用——二进制 meta 的
/// 等值匹配（`match_binary_meta`）只认这种形态。任何非等值算子（范围/NotEq）、
/// OR / NOT、非标量字面量、列对列比较 → `None`，调用方回落 live-row 闭包
/// （`eval_selection` 逐节点读行求值，语义不变，仅失去内存判定加速）。
/// 同列多次等值（`cat=1 AND cat=2`）取后值——矛盾谓词本就匹配空集，最终
/// `knn_filter_candidates` 仍按完整 selection 精确复核，不会错返。
pub(crate) fn selection_eq_pairs(expr: &Expr) -> Option<HashMap<String, JsonValue>> {
    fn go(expr: &Expr, out: &mut HashMap<String, JsonValue>) -> Option<()> {
        match expr {
            Expr::Nested(inner) => go(inner, out),
            Expr::BinaryOp { left, op, right } => match op {
                BinaryOperator::And => {
                    go(left, out)?;
                    go(right, out)
                }
                BinaryOperator::Eq => {
                    // 形 A：`列 = 字面量`；形 B：`字面量 = 列`（PG 支持的写法）。
                    let pair =
                        if let (Some(col), Some(lit)) = (as_column(left), as_literal(right)) {
                            Some((col, lit))
                        } else if let (Some(lit), Some(col)) =
                            (as_literal(left), as_column(right))
                        {
                            Some((col, lit))
                        } else {
                            None
                        };
                    match pair {
                        Some((col, lit)) => {
                            out.insert(col, lit);
                            Some(())
                        }
                        None => None,
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }
    let mut out = HashMap::new();
    go(expr, &mut out)?;
    out.is_empty().then_some(out)
}

fn collect_columns(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Nested(inner) => collect_columns(inner, out),
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And | BinaryOperator::Or => {
                collect_columns(left, out);
                collect_columns(right, out);
            }
            BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq => {
                // 形 A `列 op 字面量` 与形 B `字面量 op 列` 两侧都可能含列，
                // `as_literal` 命中的一侧自然返回 None，无需额外区分。
                if let Some(c) = as_column(left) {
                    out.push(c);
                }
                if let Some(c) = as_column(right) {
                    out.push(c);
                }
            }
            _ => {}
        },
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr,
        } => collect_columns(expr, out),
        _ => {}
    }
}

fn comparison_supported(op: &BinaryOperator, left: &Expr, right: &Expr) -> bool {
    let shape_ok = |c: &Expr, l: &Expr| {
        as_column(c).is_some() && matches!(as_literal(l), Some(v) if !v.is_null())
    };
    shape_ok(left, right) || shape_ok(right, left) && matches!(
        op,
        BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq
    )
}

#[cfg(test)]
#[path = "knn_predicate_tests.rs"]
mod tests;

/// 向量 meta 镜像开关的无门控转发（plan70 前哨，2026-10-25）。
///
/// `DsqpExecutor::vector_meta_mirror_enabled` 定义在 `vector_ops`
/// 模块，后者挂 `#[cfg(feature = "vector-search")]`——route.rs 两处
/// 调用点（knn_postfilter 体内）自身无门控，在不含 vector-search 的
/// feature 组合（如 sql-compat）下 E0599 挡全部跑批。本包装编译在
/// 所有组合：门控组合转发真开关，其余恒 false（= 关闭，零行为）。
pub(crate) fn mirror_enabled() -> bool {
    #[cfg(feature = "vector-search")]
    {
        pks_executor::DsqpExecutor::vector_meta_mirror_enabled()
    }
    #[cfg(not(feature = "vector-search"))]
    {
        false
    }
}
