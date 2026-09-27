//! AnalyzerRule 规则（自 mysql_type_bridge.rs 1:1 下沉）：CAST 注入规则 + bin_to_num UDF。

//! MySQL 类型兼容桥接（BATCH-43，语料战役 B41v2 台账三分法定矿；
//! BATCH-49 评审三轮修复：NULL 语义、值语义、挂载架构）。
//!
//! 病灶（101 全量 sweep 台账，2026-09-24）：
//! - `Cannot coerce arithmetic expression Binary + Int64` ×52：BIT 列算术
//!   探针（`a+0`，MTR 惯用）。
//! - 数值列 `IS TRUE/FALSE` 真值断言 ×15；`LIKE` 数值左操作数 ×4。
//!
//! **双层架构（BATCH-49 对拍实证拆定）**——两类病灶在 DF 管线的炸点不同：
//! - BIT/BINARY 算术：`Binary + Int64` 在 **SqlToRel 构造 Projection 求输出
//!   类型时即抛**（`create_logical_plan` 内部，`Expr::get_type` →
//!   `BinaryTypeCoercion::solve`）——analyzer/optimizer **任何规则形态都
//!   见不到该 plan**（三层探针实录：OptimizerRule 挂载位在其后 →
//!   AnalyzerRule 上链但 `analyze` 零触发 → `create_logical_plan` 直接
//!   Err）。该面由 **文本预处理层** 桥接（`PksSessionContext::sql` 的
//!   rewrite 链，`rewrite_bit_arith_text`）：`col+0` →
//!   `BIN_TO_NUM(CAST(col AS TEXT))+0`；位串字面量算术紧邻同理。
//! - 数值列 `IS TRUE/FALSE`、`LIKE` 数值左操作数：SqlToRel 不对谓词求
//!   算术类型（IsTrue/Like 恒 Boolean），**到得了 analyzer**——本规则
//!   （AnalyzerRule，插 type_coercion 之前）在此面生效。
//!
//! 值语义：BIT 列存储 = 位串 ASCII 文本（parser b'101'→'101' + translator
//! `Dt::Bit→FieldType::Bytes`）；MySQL `b'101'+0`=5（二进制位值）——
//! `BIN_TO_NUM`（Oracle 同名同语义）按基数 2 解析，非位串文本 → NULL。
//!
//! IS 谓词 NULL 语义（BATCH-49 修复）：IS TRUE/FALSE 恒不产 NULL
//! （`NULL IS NOT TRUE`=true）——`IS NOT TRUE/FALSE` 改写必须带
//! `OR (col IS NULL)` 分支，裸比较会错丢 NULL 行。
//!
//! 保守边界：规则只改写 DF 必然报错的类型组合；文本桥只匹配 Bytes 列/
//! 位串字面量的算术紧邻形态（词边界）——Bytes 列算术在本引擎必炸，
//! 改写只救不破。

use datafusion::arrow::datatypes::DataType;
use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{plan_err, Result, ScalarValue};
use datafusion::config::ConfigOptions;
use datafusion::logical_expr::expr::ScalarFunction;
use datafusion::logical_expr::expr_schema::ExprSchemable;
use datafusion::logical_expr::expr::BinaryExpr;
use datafusion::logical_expr::{
    ColumnarValue, Expr, LogicalPlan, Operator, ScalarFunctionArgs, ScalarUDF,
    ScalarUDFImpl, Signature, Volatility,
};
use datafusion::optimizer::analyzer::AnalyzerRule;
use std::sync::Arc;
use super::bytes_bitop::is_numeric;

/// 规则名（`SHOW RULES`/日志可见）。
pub const NAME: &str = "mysql_compat_type_bridge";

#[derive(Debug, Default)]
pub struct MysqlCompatTypeBridge;

/// **挂载阶段 = Analyzer 段（type_coercion 之前）**——BATCH-49 对拍实锤：
/// `Binary + Int64` 的 "Cannot coerce arithmetic expression" 发生在 analyzer
/// 的 type_coercion，OptimizerRule 挂载位在其**之后**，规则永远轮不到
/// （首版 OptimizerRule 形态 68 条原样报错）。故本规则必须以 AnalyzerRule
/// 形态插到 type_coercion 之前，先把 Binary 操作数改写成 Int64 产出，
/// type_coercion 才见到合法的 Int64 + Int64。
impl AnalyzerRule for MysqlCompatTypeBridge {
    fn name(&self) -> &str {
        NAME
    }

    fn analyze(&self, plan: LogicalPlan, _config: &ConfigOptions) -> Result<LogicalPlan> {
        // schema 口径对齐 DF TypeCoercion（analyze_internal）：**输入 schema
        // 合并**（merge_schema(inputs) + TableScan 的 source 特例），而非
        // plan.schema()——后者是输出 schema，Projection 表达式里的列引用
        // 解析不到类型（dtype=None → 零动作）。这是首版 68 条原样报错的
        // 第二个根因（第一个是挂载阶段）。
        let mut schema = datafusion::logical_expr::utils::merge_schema(&plan.inputs());
        if let LogicalPlan::TableScan(ts) = &plan {
            let source_schema = datafusion::common::DFSchema::try_from_qualified_schema(
                ts.table_name.clone(),
                &ts.source.schema(),
            )?;
            schema.merge(&source_schema);
        }
        if schema.fields().is_empty() {
            // 零输入节点（无列引用可解析）——表达式只会是字面量形态，桥接
            // 判定天然不命中，跳过遍历
            return Ok(plan);
        }
        let schema = Arc::new(schema);
        // map_expressions 的 Transformed 标志在此接口无意义（analyze 返回
        // 整计划），取 .data 即可
        Ok(plan
            .map_expressions(|e| {
                let schema = Arc::clone(&schema);
                e.transform_up(move |expr| rewrite_one(expr, &schema))
            })?
            .data)
    }
}

/// 单表达式改写（闭包形态，对齐 projection_in_subquery 先例；schema 感知
/// 的类型判定走 `ExprSchemable::get_type`）。
pub(crate) fn rewrite_one(
    expr: Expr,
    schema: &datafusion::common::DFSchemaRef,
) -> Result<Transformed<Expr>> {
    let dtype = |e: &Expr| e.get_type(schema).ok();
    match &expr {
        // （BIT/BINARY 算术桥接不在此层——SqlToRel 求类型即炸、规则不可达，
        // 见模块头"双层架构"；该面由 PksSessionContext::sql 文本层
        // rewrite_bit_arith_text 桥接，共用下方 BinToNumUdf。）
        // ① 数值列 IS TRUE → col != 0；IS NOT TRUE → (col = 0) OR (col IS NULL)。
        // NULL 语义见模块头：IS NOT TRUE 对 NULL 行必须为 true（旧行为丢行）。
        Expr::IsTrue(e) | Expr::IsNotTrue(e) if is_numeric(dtype(e).as_ref()) => {
            let out = if matches!(expr, Expr::IsTrue(_)) {
                Expr::BinaryExpr(BinaryExpr::new(
                    (*e).clone(),
                    Operator::NotEq,
                    Box::new(zero_lit()),
                ))
            } else {
                Expr::BinaryExpr(BinaryExpr::new(
                    Box::new(Expr::BinaryExpr(BinaryExpr::new(
                        (*e).clone(),
                        Operator::Eq,
                        Box::new(zero_lit()),
                    ))),
                    Operator::Or,
                    Box::new(Expr::IsNull((*e).clone())),
                ))
            };
            Ok(Transformed::yes(out))
        }
        // ③ 数值列 IS FALSE → col = 0；IS NOT FALSE → (col != 0) OR (col IS NULL)。
        Expr::IsFalse(e) | Expr::IsNotFalse(e) if is_numeric(dtype(e).as_ref()) => {
            let out = if matches!(expr, Expr::IsFalse(_)) {
                Expr::BinaryExpr(BinaryExpr::new(
                    (*e).clone(),
                    Operator::Eq,
                    Box::new(zero_lit()),
                ))
            } else {
                Expr::BinaryExpr(BinaryExpr::new(
                    Box::new(Expr::BinaryExpr(BinaryExpr::new(
                        (*e).clone(),
                        Operator::NotEq,
                        Box::new(zero_lit()),
                    ))),
                    Operator::Or,
                    Box::new(Expr::IsNull((*e).clone())),
                ))
            };
            Ok(Transformed::yes(out))
        }
        // ④ LIKE 数值左操作数 → CAST(col AS TEXT)（右侧 Utf8 不动）。
        // DF55：LIKE 是 Expr::Like(expr, pattern, escape, case_insensitive)
        // 独立节点（不是 Operator 二元式）。
        Expr::Like(like) if is_numeric(dtype(&like.expr).as_ref()) => {
            let l = like.expr.clone().cast_to(&DataType::Utf8, schema)?;
            Ok(Transformed::yes(Expr::Like(datafusion::logical_expr::expr::Like {
                expr: Box::new(l),
                negated: like.negated,
                pattern: like.pattern.clone(),
                escape_char: like.escape_char,
                case_insensitive: like.case_insensitive,
            })))
        }
        Expr::SimilarTo(sim) if is_numeric(dtype(&sim.expr).as_ref()) => {
            let l = sim.expr.clone().cast_to(&DataType::Utf8, schema)?;
            Ok(Transformed::yes(Expr::SimilarTo(
                datafusion::logical_expr::expr::Like {
                    expr: Box::new(l),
                    negated: sim.negated,
                    pattern: sim.pattern.clone(),
                    escape_char: sim.escape_char,
                    case_insensitive: false,
                },
            )))
        }
        _ => Ok(Transformed::no(expr)),
    }
}

/// `Int64 0` 字面量（数值全宽与 BIT/整型/浮点列的比较由 DF coercion 收口）。
fn zero_lit() -> Expr {
    Expr::Literal(ScalarValue::Int64(Some(0)), None)
}

/// 位串文本 → 整数：全 '0'/'1' 字符按基数 2 解析（MSB 在左，与 b'...'
/// 字面量书写序一致）；空串/含其他字符/超 63 位（i64 域）→ None。
pub(crate) fn parse_bits(s: &str) -> Option<i64> {
    if s.is_empty() {
        // MySQL b''+0 = 0（空位串零值），非 NULL
        return Some(0);
    }
    if !s.bytes().all(|b| b == b'0' || b == b'1') {
        return None;
    }
    i64::from_str_radix(s, 2).ok()
}

/// BIN_TO_NUM(bit_str)：Oracle 同名同语义（位串 → 数值），MySQL 无同名
/// 函数故不侵占兼容面。Utf8 入参，Int64 出参；NULL 入 → NULL 出，
/// 非位串文本 → NULL（防御面，见模块头）。**双面共用**：文本层
/// rewrite_bit_arith_text 经会话注册名调用（`bin_to_num_udf()`），
/// 值语义单点维护在此。
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct BinToNumUdf;

/// 会话注册构造器（PksSessionContext::register_custom_functions 挂载——
/// 文本层桥接产出的 SQL 引用名字 `bin_to_num`，必须可解析）。
#[cfg(feature = "sql-compat")]
pub fn bin_to_num_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(BinToNumUdf)
}

// —— Bytes 字节串位运算 UDF（BATCH-49R 49R-🟠-17）—————————————
// MySQL 语义：VARBINARY 的 & | ^ 是**按字节**位运算（结果 VARBINARY，
// 长度=两操作数较长者，短侧左补零字节）。DF 的位运算只认整数——
// Bytes 列混入即 "Cannot infer common type for bitwise operation"
//（varbinary 100/103/106/190-196 语料实锤），规则层不可达（同 BIT 算术
// 的 SqlToRel 炸点），文本桥改写到本 UDF。
// NULL 语义：任一参 NULL → NULL（MySQL 三值）。

/// 十六进制串文本（如 "31393838"，可空）→ 大端字节序列。
pub(crate) fn hex_to_bytes(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return Some(Vec::new());
    }
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// 字节序列 → 小写十六进制串（hex() 语义一致；空 → ""）。
pub(crate) fn bytes_to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 左补零对齐后按字节位运算。op：0=AND 1=OR 2=XOR。
/// 长度 = 较长者（MySQL VARBINARY 位运算语义）。
pub(crate) fn bytes_bitop(a: &[u8], b: &[u8], op: u8) -> Vec<u8> {
    let n = a.len().max(b.len());
    (0..n)
        .map(|i| {
            let x = if i >= n - a.len() { a[i - (n - a.len())] } else { 0 };
            let y = if i >= n - b.len() { b[i - (n - b.len())] } else { 0 };
            match op {
                0 => x & y,
                1 => x | y,
                _ => x ^ y,
            }
        })
        .collect()
}
