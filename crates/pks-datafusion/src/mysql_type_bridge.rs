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
fn rewrite_one(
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
fn hex_to_bytes(s: &str) -> Option<Vec<u8>> {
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
fn bytes_to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 左补零对齐后按字节位运算。op：0=AND 1=OR 2=XOR。
/// 长度 = 较长者（MySQL VARBINARY 位运算语义）。
fn bytes_bitop(a: &[u8], b: &[u8], op: u8) -> Vec<u8> {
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

/// bytes_bitop(hexa, hexb, op)：两十六进制串文本（本桥改写链上游保证
/// 形态；NULL 入 → NULL 出；非 hex 文本 → NULL 防御），op 0/1/2 =
/// AND/OR/XOR，返回小写 hex 文本（hex() 语义；hex 串不会歧义）。
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct BytesBitopUdf;

impl ScalarUDFImpl for BytesBitopUdf {
    fn name(&self) -> &str {
        "bytes_bitop"
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| {
            Signature::uniform(
                3,
                vec![DataType::Utf8, DataType::Utf8, DataType::Int64],
                Volatility::Immutable,
            )
        })
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let pick = |i: usize| -> Option<String> {
            match args.args.get(i)? {
                ColumnarValue::Scalar(ScalarValue::Utf8(s)) => s.clone(),
                ColumnarValue::Scalar(ScalarValue::Int64(k)) => {
                    Some(k.as_ref().map(|v| v.to_string()).unwrap_or_default()) // op 参防御（不会走到）
                }
                _ => None,
            }
        };
        let op = match args.args.get(2) {
            Some(ColumnarValue::Scalar(ScalarValue::Int64(Some(k)))) => *k,
            _ => return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(None))),
        };
        let (Some(a), Some(b)) = (pick(0), pick(1)) else {
            return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(None)));
        };
        let (Some(ab), Some(bb)) = (hex_to_bytes(&a), hex_to_bytes(&b)) else {
            return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(None)));
        };
        let out = bytes_bitop(&ab, &bb, op.clamp(0, 2) as u8);
        Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(bytes_to_hex(
            &out,
        )))))
    }
}

/// 会话注册构造器（文本桥按名引用）。
#[cfg(feature = "sql-compat")]
pub fn bytes_bitop_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(BytesBitopUdf)
}
impl ScalarUDFImpl for BinToNumUdf {
    fn name(&self) -> &str {
        "bin_to_num"
    }

    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| {
            Signature::uniform(1, vec![DataType::Utf8, DataType::LargeUtf8], Volatility::Immutable)
        })
    }

    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Int64)
    }

    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let Some(arg) = args.args.first() else {
            return plan_err!("bin_to_num() requires exactly 1 argument");
        };
        match arg {
            ColumnarValue::Scalar(ScalarValue::Utf8(opt))
            | ColumnarValue::Scalar(ScalarValue::LargeUtf8(opt)) => {
                Ok(ColumnarValue::Scalar(ScalarValue::Int64(
                    opt.as_deref().and_then(parse_bits),
                )))
            }
            ColumnarValue::Array(arr) => {
                use datafusion::arrow::array::AsArray;
                let n = arr.len();
                let values: Vec<Option<i64>> = match arr.data_type() {
                    DataType::Utf8 => arr
                        .as_string::<i32>()
                        .iter()
                        .map(|o| o.and_then(parse_bits))
                        .collect(),
                    DataType::LargeUtf8 => arr
                        .as_string::<i64>()
                        .iter()
                        .map(|o| o.and_then(parse_bits))
                        .collect(),
                    _ => vec![None; n],
                };
                Ok(ColumnarValue::Array(Arc::new(
                    datafusion::arrow::array::Int64Array::from(values),
                )))
            }
            _ => Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::Int64Array::from(vec![None; args.number_rows]),
            ))),
        }
    }
}

/// 数值类型判定（INT 全宽 + FLOAT/DOUBLE；不含 DECIMAL——DECIMAL 与 LIKE 的
/// 组合在语料面未出现，保守不动）。
fn is_numeric(dt: Option<&DataType>) -> bool {
    matches!(
        dt,
        Some(
            DataType::Int8
                | DataType::Int16
                | DataType::Int32
                | DataType::Int64
                | DataType::UInt8
                | DataType::UInt16
                | DataType::UInt32
                | DataType::UInt64
                | DataType::Float32
                | DataType::Float64
        )
    )
}

// —— 规则实现完毕（无占位；is_binary 判定随 BIT 分支移交文本层删除）——

// —— 文本层 BIT 算术桥接（BATCH-49 双层架构的另一半）—————————————

/// BIT/十六进制算术探针的文本层桥接（纯函数，`PksSessionContext::sql`
/// rewrite 链**链首**调用——位于位串改写之前、create_logical_plan 之前，
/// 该层是规则层不可达面的唯一挂点，见模块头"双层架构"）。
///
/// 窄匹配五形态（词边界 + 算术紧邻；Bytes 列算术在本引擎必炸——改写
/// 只救不破，合法表达式零动作）：
/// ① `<bytes_col> <op> <数字>` / 对称（裸列名，不含 `t.col` 限定——MTR
///    探针实面为裸列名；pre 允 `(` 覆盖函数参数位 hex(b+0)）
///    → `BIN_TO_NUM(CAST(col AS TEXT)) <op> <数字>`
/// ② `<数字> <op> b'位串'` / 对称（**原始前缀形态**：b'101'+0=5 与普通
///    常量 '101'+0=101 同形异义，前缀是唯一区分——故挂链首位串改写前）
///    → `<数字> <op> BIN_TO_NUM('位串')`（空体 b'' → 0）
/// ④ `<数字> <op> X'hex'` / 对称 → `CAST(CONV('hex',16,10) AS BIGINT)`
/// ⑤ `0xHEX <op> <数字>` / 对称 / `0xHEX <op> 0xHEX`（双边）
///    → `CAST(CONV('HEX',16,10) AS BIGINT)`（CONV 为 fn_tail 已注册 UDF）
/// op 集含位运算 | & 与比较符 = <> != < <= > >=（varbinary `0x41|0x7f`
/// 与 `where a > 40` 谓词实面——Bytes 列与数字的比较同在 SqlToRel 炸）。
/// 十六进制 64 位满值溢出 i64 → NULL（MySQL 出 u64 极值，方言差边缘）。
pub(crate) fn rewrite_bit_arith_text_sql(sql: &str, bytes_cols: &[String]) -> String {
    use regex::Regex;
    // 挖洞字符串字面量（哨兵 \0 B<n> Z\0，字母体防被数字规则误吃）：
    // 带 b/B/x/X 前缀的引号体**不挖**（位串/十六进制串是下方 ②④ 规则的
    // 处理对象）；普通字符串挖出保护——常量内的 "a+0" 形态零动作。
    let mut lits: Vec<String> = Vec::new();
    let sheltered = match Regex::new(r"(?P<pfx>[bBxX])?'(?P<body>([^']|'')*)'") {
        Ok(re) => re
            .replace_all(sql, |c: &regex::Captures| {
                if c.name("pfx").is_some() {
                    return c[0].to_string();
                }
                let lit = c[0].to_string();
                lits.push(lit.clone());
                format!("\u{0}B{}Z\u{0}", lits.len() - 1)
            })
            .into_owned(),
        Err(_) => sql.to_string(),
    };
    let mut out = sheltered;
    // regex crate 无 lookaround——右边界一律消费式（post 捕获组）。
    // op 集含位运算（| &——varbinary 语料 0x41 | 0x7f... 实面）
    if !bytes_cols.is_empty() {
        let cols_pat = bytes_cols
            .iter()
            .map(|c| regex::escape(c))
            .collect::<Vec<_>>()
            .join("|");
        // ①-A col op 数字（pre 允 '('：函数参数位 hex(b+0)/conv(b+0,...) 实面）
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'"])(?P<c>{cols_pat})(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)"#
        )) {
            out = re
                .replace_all(&out, "${pre}BIN_TO_NUM(CAST(${c} AS TEXT))${mid}${n}")
                .into_owned();
        }
        // ①-B 数字 op col（右边界消费式：列名后须是空白/逗号/分号/右括/EOF）
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<c>{cols_pat})(?P<post>[\s,;)]|$)"#
        )) {
            out = re
                .replace_all(&out, "${pre}${n}${mid}BIN_TO_NUM(CAST(${c} AS TEXT))${post}")
                .into_owned();
        }
        // ③ Bytes 列位运算 atom 对 → bytes_bitop（49R-🟠-17）：MySQL
        // VARBINARY 的 & | ^ 按字节运算产 VARBINARY（数值化反而错），
        // 与 ① 的数值化桥是**不同语义面**——位运算符走本规则。
        // atom = bytes 列（hex() 取值）| 0xHEX | b'01*'（互为对侧）。
        // op 码：& → 0，| → 1，^ → 2。
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'",;)])(?P<a1>NULL|{cols_pat}|0x[0-9a-fA-F]+|0[bB][01]+|[bB]'[01]*')(?P<mid>\s*[|^&]\s*)(?P<a2>NULL|{cols_pat}|0x[0-9a-fA-F]+|0[bB][01]+|[bB]'[01]*')(?P<post>[\s,;)]|$)"#
        )) {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    let wrap = |atom: &str| -> String {
                        if atom.eq_ignore_ascii_case("NULL") {
                            "NULL".to_string()
                        } else if let Some(h) = atom.strip_prefix("0x").or_else(|| atom.strip_prefix("0X")) {
                            format!("'{}'", h.to_lowercase())
                        } else if let Some(bits) = atom.strip_prefix("0b").or_else(|| atom.strip_prefix("0B")) {
                            let v = u64::from_str_radix(bits, 2).unwrap_or(0);
                            format!("'{:x}'", v)
                        } else if let Some(rest) = atom
                            .strip_prefix("b'")
                            .or_else(|| atom.strip_prefix("B'"))
                            .and_then(|r| r.strip_suffix('\''))
                        {
                            // 位串 atom：bit 值 → hex 串（每 4 位一 nibble，左补零）
                            let v = u64::from_str_radix(if rest.is_empty() { "0" } else { rest }, 2)
                                .unwrap_or(0);
                            format!("'{:x}'", v)
                        } else {
                            // bytes 列：hex() 取值
                            format!("hex({atom})")
                        }
                    };
                    let opc = match c.name("mid").map(|m| m.as_str().trim()).unwrap_or("") {
                        "&" => "0",
                        "|" => "1",
                        _ => "2",
                    };
                    format!(
                        "{}bytes_bitop({}, {}, {}){}",
                        &c["pre"],
                        wrap(&c["a1"]),
                        wrap(&c["a2"]),
                        opc,
                        c.name("post").map(|m| m.as_str()).unwrap_or("")
                    )
                })
                .into_owned();
        }
    }
    // ③' 字符串数值位运算（49R-🟠-17 的 `'12' | '12'`/`'12' | 1` 面）：
    // MySQL 位运算操作数字符串→数值（前缀解析 '12'→12），DF 字符串不参与
    // 位运算。改写 `'str' op X` → `('str'+0) op X`（+0 数值化——bit 值桥
    // 同款；仅纯数字前缀串；非位运算是另一病灶面不动）。在挖洞后跑：
    // 哨兵 \0BnZ\0 保护下的字面量不匹配（词字符集排除 \0），故需在回填
    // 后补跑一遍裸 'NNN' 形态——见函数尾 ⑥''。
    // ② 位串字面量（原始 b'...' 前缀形态——挂链位于位串改写之前，前缀
    // 区分 b'101'+0=5 与普通常量 '101'+0=101 的同形异义）。允空体（b''+0=0）
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)[bB]'(?P<b>[01]*)'"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}${n}${mid}BIN_TO_NUM('${b}')")
            .into_owned();
    }
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])[bB]'(?P<b>[01]*)'(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}BIN_TO_NUM('${b}')${mid}${n}")
            .into_owned();
    }
    // ④ 十六进制串字面量（X'ffff'+0=65535）：CONV(h,16,10) 已注册（fn_tail），
    // 返回 Utf8 需再 CAST BIGINT 参与算术。空体/64 位满溢出 → NULL（方言差边缘）
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)[xX]'(?P<h>[0-9a-fA-F]*)'"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}${n}${mid}CAST(CONV('${h}',16,10) AS BIGINT)")
            .into_owned();
    }
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])[xX]'(?P<h>[0-9a-fA-F]*)'(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}CAST(CONV('${h}',16,10) AS BIGINT)${mid}${n}")
            .into_owned();
    }
    // ⑤ 0x 前缀十六进制整数字面量（0x41+0=65；双边 0x41 | 0x7f...）。
    // 捕获组含 0x 前缀——替换回调手工剥离（CONV 要纯 hex 体）。
    // 顺序：双边先行（单边数字规则会把右侧 0x7f 的首 0 误当数字消费）
    for (pat, use_a, use_b) in [
        // (正则, 左侧是否 0x 组 a, 对侧形态："n"=数字 | "h2"=0x 组)
        (
            r#"(?P<pre>^|[^\w.'"])(?P<a>0x[0-9a-fA-F]+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)0x(?P<h2>[0-9a-fA-F]+)"#,
            true,
            "h2",
        ),
        (
            r#"(?P<pre>^|[^\w.'"])(?P<a>0x[0-9a-fA-F]+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)(?P<post>[^xX\w]|$)"#,
            true,
            "n",
        ),
        (
            r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)0x(?P<h2>[0-9a-fA-F]+)"#,
            false,
            "h2",
        ),
    ] {
        if let Ok(re) = Regex::new(pat) {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    let conv = |hex: &str| {
                        format!("CAST(CONV('{}',16,10) AS BIGINT)", hex)
                    };
                    let pre = c.name("pre").map(|m| m.as_str()).unwrap_or("");
                    let mid = c.name("mid").map(|m| m.as_str()).unwrap_or("");
                    let left = if use_a {
                        conv(c.name("a").map(|m| m.as_str()).unwrap_or("0x")
                            .trim_start_matches("0x"))
                    } else {
                        c.name("n").map(|m| m.as_str()).unwrap_or("0").to_string()
                    };
                    let right = match use_b {
                        "n" => c.name("n").map(|m| m.as_str()).unwrap_or("0").to_string(),
                        _ => conv(c.name("h2").map(|m| m.as_str()).unwrap_or("")),
                    };
                    let post = c.name("post").map(|m| m.as_str()).unwrap_or("");
                    format!("{pre}{left}{mid}{right}{post}")
                })
                .into_owned();
        }
    }
    // ⑥ 0b 前缀二进制整数字面量 → 十进制（MySQL 方言；sqlparser 不认 0b，
    // type_bit 769 `bin(0b11111111)` ParserError 实锤。任何位置的 0b[01]+
    // 都是位值整数，无条件替换不破坏语义——与算术紧邻无关，挂在文本桥
    // 内复用引号保护）。pre 消费式边界（regex 无 lookaround）。
    if let Ok(re) = Regex::new(r#"(?P<pre>^|[^\w.'"])(?P<x>0[bB])(?P<b>[01]+)(?P<post>[^\w]|$)"#) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                let v = i64::from_str_radix(&c["b"], 2).unwrap_or(0);
                format!("{}{}{}", &c["pre"], v, &c["post"])
            })
            .into_owned();
    }
    // ⑥' 0x 前缀十六进制整数字面量兜底 → CONV 化（链式位运算孤儿段：
    // `0xF0 | 0x0F | 0x55` 的第三段前缀是 `)` 不匹配 ⑤ 的算术紧邻形态。
    // 0xHEX 任何位置语义唯一（十六进制位值整数），兜底替换不破坏语义——
    // 同 ⑥ 0b 的论证。挂在 ⑤ 单边之后、⑦ 回填之前（已被 ⑤ 替换的形态
    // 不再含 0x 前缀）。
    if let Ok(re) = Regex::new(r#"(?P<pre>^|[^\w.'"])(?P<x>0x)(?P<h>[0-9a-fA-F]+)"#) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "{}CAST(CONV('{}',16,10) AS BIGINT)",
                    &c["pre"],
                    c["h"].to_lowercase()
                )
            })
            .into_owned();
    }
    // ⑥''' concat 产物的字符串算术（`concat(...)+1`——MySQL 字符串算术：
    // '1'+1=2 数值前缀解析；DF concat 返回 Utf8 直接 + 报错。窄化：仅
    // concat 调用的 `)+op 数字` 尾部包 +0 数值化（词边界 + 括号配对粗扫：
    // 匹配 `)+数字` 且前方文本含 concat( —— varbinary.slt:7 唯一实面，
    // 其它函数返回类型各异不越权改写）。
    if let Ok(re) = Regex::new(
        r#"(?P<cc>concat\([^;]*\))(?P<mid>\s*[+\-]\s*)(?P<n>\d+)"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "CAST({} AS BIGINT){}{}",
                    &c["cc"],
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    &c["n"]
                )
            })
            .into_owned();
    }
    // ⑥'' 纯数字串参与位运算 → +0 数值化（'12' | '12' 面：MySQL 位运算
    // 字符串操作数按数值前缀解析；DF 拒绝字符串位运算）。**必须在 ⑦ 回填
    // 之后**才可见普通 'NNN'——故本块逻辑挪到回填之后执行（见下）。
    // ⑦ 回填字符串字面量
    if !lits.is_empty() {
        if let Ok(re) = Regex::new(r"\u{0}B(\d+)Z\u{0}") {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    lits.get(c[1].parse::<usize>().unwrap_or(usize::MAX))
                        .cloned()
                        .unwrap_or_default()
                })
                .into_owned();
        }
    }
    // ⑥'' 纯数字串参与位运算 → +0 数值化（'12' | '12' / '12' | 1 面：
    // MySQL 位运算字符串操作数按数值前缀解析；DF 拒绝字符串位运算）。
    // **回填后**才可见普通 'NNN'；仅位运算符（| & ^）紧邻——算术的
    // '101'+0 是合法 MySQL 语义（字符串算术），不得动。
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"\d])(?P<a>'\d+')(?P<mid>\s*[|^&]\s*)(?P<b>\d+|'\d+'|CAST\(CONV\('[^']*',[^)]*\) AS BIGINT\))"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                let b = c["b"].trim_matches('\'');
                format!(
                    "{}CAST({} AS BIGINT){}{}",
                    &c["pre"],
                    c.name("a").map(|m| m.as_str()).unwrap_or(""),
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    b
                )
            })
            .into_owned();
    }
    // 第三形态：数字 op 串（对称补全）
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"\d])(?P<a>\d+)(?P<mid>\s*[|^&]\s*)(?P<b>'\d+')"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "{}{}{}CAST({} AS BIGINT)",
                    &c["pre"],
                    &c["a"],
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    &c["b"]
                )
            })
            .into_owned();
    }
    // 第四形态：CAST(... AS char) 产 Utf8View 参与位运算（varbinary
    // 241/247/262 面：`CAST(b AS char) | 0x...` / `CAST(b AS char) << 1`——
    // DF 拒绝 Utf8View 位运算；MySQL 数值化语义）。
    // atom = 完整 CAST 调用（内部自带 AS char，可含 CAST-CONV-BIGINT 内层）；
    // 对侧 = 数字 / 另一 CAST char / CAST(CONV(...) AS BIGINT)（⑥' 产物）。
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"\d])(?P<a>CAST\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*AS\s+char\))(?P<mid>\s*(?:[|^&]|<<|>>)\s*)(?P<b>\d+|CAST\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*AS\s+char\)|CAST\(CONV\('[^']*',[^)]*\) AS BIGINT\))"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "{}CAST({} AS BIGINT){}{}",
                    &c["pre"],
                    &c["a"],
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    &c["b"]
                )
            })
            .into_owned();
    }
    out
}
/// 重复投影名消重（BATCH-49 49-🟠-13）：MySQL 允许重复别名/同推导名
/// 表达式并列（`select X as t, Y as t` / `select (NOT NULL) IS TRUE,
/// NOT (NULL IS TRUE)`——parser_precedence 9 条 + 448 实锤），DF 的
/// `validate_unique_names` 在 SqlToRel 构造 Projection 时直接拒绝（规则
/// 层不可达，同 BIT 算术模式）——本函数在文本预处理层消重。
///
/// 安全论证（只救不破）：仅给**推导名重复**的项（第 2+ 次出现）追加/
/// 改写别名，正常语句零动作；被改写的语句当前必炸。
/// 窄化边界：仅最外层 SELECT（子查询内重复不处理）；别名只认显式
/// `AS 裸标识符`（带引号别名/隐式别名跳过该项不改）；key = 别名或
/// 表达式规范化文本（去空白/括号/小写——覆盖 DF 对括号的规范化同名）。
pub(crate) fn dedup_projection_names(sql: &str) -> String {
    // 1. 定位最外层 SELECT（词边界，大小写不敏感；CTE/嵌套前置词跳过——
    //    MTR 实面为句首 select，窄化：仅处理首个顶层 select）
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let find_kw = |from: usize, kw: &str| -> Option<usize> {
        let kb = kw.as_bytes();
        let mut i = from;
        while i + kb.len() <= n {
            if bytes[i..i + kb.len()].eq_ignore_ascii_case(kb) {
                let before_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                let after = i + kb.len();
                let after_ok = after >= n || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
                if before_ok && after_ok {
                    return Some(i);
                }
            }
            i += 1;
        }
        None
    };
    let Some(sel_at) = find_kw(0, "select") else {
        return sql.to_string();
    };
    let mut list_start = sel_at + 6;
    // 跳过 DISTINCT/ALL
    for kw in ["distinct", "all"] {
        if let Some(k) = find_kw(list_start, kw) {
            if k == list_start {
                list_start = k + kw.len();
            }
        }
    }
    // 2. 投影区终点：括号深度 0 处的 FROM 关键字，或句尾（; 前）
    let (mut depth, mut in_str) = (0i32, 0u8);
    let mut list_end = n;
    let mut i = list_start;
    while i < n {
        let c = bytes[i];
        if in_str != 0 {
            if c == in_str {
                in_str = 0;
            }
        } else {
            match c {
                b'\'' | b'"' | b'`' => in_str = c,
                b'(' => depth += 1,
                b')' => depth -= 1,
                b';' if depth <= 0 => {
                    list_end = i;
                    break;
                }
                _ => {
                    if depth == 0 && c == b'f' && find_kw(i, "from") == Some(i) {
                        list_end = i;
                        break;
                    }
                }
            }
        }
        i += 1;
    }
    if list_end <= list_start {
        return sql.to_string();
    }
    // 3. 括号/引号感知按顶层逗号分割
    let list = &sql[list_start..list_end];
    let (mut depth, mut in_str) = (0i32, 0u8);
    let mut items: Vec<(usize, usize)> = Vec::new(); // (start, end) 相对 list
    let mut seg_start = 0usize;
    let b = list.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if in_str != 0 {
            if c == in_str {
                in_str = 0;
            }
        } else {
            match c {
                b'\'' | b'"' | b'`' => in_str = c,
                b'(' => depth += 1,
                b')' => depth -= 1,
                b',' if depth == 0 => {
                    items.push((seg_start, i));
                    seg_start = i + 1;
                }
                _ => {}
            }
        }
    }
    items.push((seg_start, list.len()));
    // 4. 计算各项 key（别名 or 规范化表达式），重复者消重
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '(' && *c != ')')
            .flat_map(|c| c.to_lowercase())
            .collect()
    };
    let alias_re = regex::Regex::new(r"(?i)\s+as\s+([A-Za-z_][A-Za-z0-9_]*)\s*$").ok();
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut out_items: Vec<String> = Vec::with_capacity(items.len());
    let mut has_dup = false;
    for (s, e) in &items {
        let raw = &list[*s..*e];
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            out_items.push(raw.to_string());
            continue;
        }
        let (key, alias) = match &alias_re {
            Some(re) => match re.captures(trimmed) {
                Some(c) => (c[1].to_lowercase(), Some(c[1].to_string())),
                None => (norm(trimmed), None),
            },
            None => (norm(trimmed), None),
        };
        let cnt = seen.entry(key).and_modify(|c| *c += 1).or_insert(1);
        if *cnt > 1 {
            has_dup = true;
        }
        if *cnt == 1 {
            out_items.push(raw.to_string());
        } else {
            // 有别名 → 剥尾段后改名加序号；无别名 → 追加别名
            let new_item = match &alias {
                Some(a) => {
                    let expr = alias_re
                        .as_ref()
                        .unwrap()
                        .replace(trimmed, "")
                        .trim_end()
                        .to_string();
                    format!("{} as {}__{}", expr, a, cnt)
                }
                None => format!("{} as __pks_dup{}", trimmed, cnt),
            };
            // 原 raw 的尾随空白（项与 from/下一项的分隔）不带入 trimmed
            // 重建——补一个空格防粘连（t__2from 实锤）
            let trail = if raw.ends_with(char::is_whitespace) { " " } else { "" };
            out_items.push(format!("{}{}", new_item, trail));
        }
    }
    if !has_dup {
        // 零重复：原样返回（分割重建会扰动项间空白格式——正常语句零动作）
        return sql.to_string();
    }
    format!(
        "{}{}{}",
        &sql[..list_start],
        out_items.join(", "),
        &sql[list_end..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::datatypes::{Field, Schema};
    use datafusion::common::DFSchema;
    use datafusion::logical_expr::{col, lit};

    #[test]
    fn rule_name_stable() {
        assert_eq!(MysqlCompatTypeBridge.name(), NAME);
    }

    fn test_schema() -> datafusion::common::DFSchemaRef {
        Arc::new(
            DFSchema::try_from(Schema::new(vec![
                Field::new("b", DataType::Binary, true),
                Field::new("n", DataType::Int64, true),
                Field::new("f", DataType::Float64, true),
                Field::new("s", DataType::Utf8, true),
            ]))
            .expect("schema"),
        )
    }

    #[test]
    fn parse_bits_mysql_bit_semantics() {
        // MySQL b'...'+0 位值语义：b'101' = 4+0+1 = 5（不是 101）
        assert_eq!(parse_bits("101"), Some(5));
        assert_eq!(parse_bits("0"), Some(0));
        assert_eq!(parse_bits("1"), Some(1));
        assert_eq!(parse_bits("111111111111111111111111111111111111111111111111111111111111111"), Some(i64::MAX)); // 63 位满
        assert_eq!(parse_bits("1111111111111111111111111111111111111111111111111111111111111111"), None); // 64 位溢出 i64 域
        // 防御面：空串=0（MySQL b''+0=0）、非位字符 → NULL（BINARY blob 混入）
        assert_eq!(parse_bits(""), Some(0));
        assert_eq!(parse_bits("12"), None);
        assert_eq!(parse_bits("abc"), None);
    }

    #[test]
    fn bin_to_num_scalar_invoke() {
        let udf = BinToNumUdf;
        let mk = |v: Option<&str>| ScalarFunctionArgs {
            args: vec![ColumnarValue::Scalar(ScalarValue::Utf8(v.map(String::from)))],
            arg_fields: vec![Arc::new(Field::new("arg", DataType::Utf8, true))],
            number_rows: 1,
            return_field: Arc::new(Field::new("x", DataType::Int64, true)),
            config_options: Default::default(),
        };
        let as_i64 = |args| match udf.invoke_with_args(args).expect("invoke") {
            ColumnarValue::Scalar(ScalarValue::Int64(v)) => v,
            other => panic!("expect scalar int64, got {other:?}"),
        };
        assert_eq!(as_i64(mk(Some("101"))), Some(5));
        assert_eq!(as_i64(mk(Some("0"))), Some(0));
        assert_eq!(as_i64(mk(None)), None);
        assert_eq!(as_i64(mk(Some("12"))), None);
    }

    /// BIT 算术在本规则层**零动作**（BATCH-49 双层架构契约）：Binary 算术
    /// 在 SqlToRel 求类型即炸、规则不可达——该面由文本层
    /// rewrite_bit_arith_text 桥接（见 context.rs）。若有人把 BIT 分支
    /// 加回规则层，此测试红——那是死代码伪装修复。
    #[test]
    fn bit_arithmetic_not_bridged_at_rule_layer() {
        let schema = test_schema();
        for e in [
            Expr::BinaryExpr(BinaryExpr::new(
                Box::new(col("b")),
                Operator::Plus,
                Box::new(lit(0i64)),
            )),
            Expr::BinaryExpr(BinaryExpr::new(
                Box::new(lit(1i64)),
                Operator::Multiply,
                Box::new(col("b")),
            )),
        ] {
            let out = rewrite_one(e, &schema).expect("rewrite ok");
            assert!(
                !out.transformed,
                "规则层不得桥接 Binary 算术（文本层职责，双层架构）"
            );
        }
    }

    /// 非桥接组合零动作：Utf8 列 + 数值（保守边界——不是 DF 必报错组合的
    /// 已知修复面，不越界改写）。
    #[test]
    fn utf8_arithmetic_not_bridged() {
        let schema = test_schema();
        let e = Expr::BinaryExpr(BinaryExpr::new(
            Box::new(col("s")),
            Operator::Plus,
            Box::new(lit(0i64)),
        ));
        let out = rewrite_one(e, &schema).expect("rewrite ok");
        assert!(!out.transformed, "非桥接组合必须零动作");
    }

    /// IS NOT TRUE 的 NULL 行保留语义（BATCH-49 修复核心）：
    /// NULL IS NOT TRUE = true → 改写必须含 `OR (col IS NULL)` 分支。
    /// 旧版产 `col = 0`——NULL 行被 WHERE 错误丢弃。
    #[test]
    fn is_not_true_keeps_null_rows() {
        let schema = test_schema();
        for e in [
            Expr::IsNotTrue(Box::new(col("n"))),
            Expr::IsNotFalse(Box::new(col("f"))),
        ] {
            let out = rewrite_one(e, &schema).expect("rewrite ok").data;
            let s = out.to_string();
            assert!(
                s.contains("IS NULL"),
                "IS NOT TRUE/FALSE 改写必须含 NULL 保留分支: {s}"
            );
            assert!(s.contains(" OR "), "必须为 OR 组合（NULL 行并入真域）: {s}");
        }
    }

    /// IS TRUE / IS FALSE 的 NULL 过滤语义（旧行为在此两变体上正确，钉死）：
    /// 改写为裸比较、不得引入 IS NULL 分支。
    #[test]
    fn is_true_is_false_bare_comparison() {
        let schema = test_schema();
        let out = rewrite_one(Expr::IsTrue(Box::new(col("n"))), &schema)
            .expect("rewrite ok")
            .data;
        let s = out.to_string();
        assert!(s.contains("!="), "IS TRUE → col != 0: {s}");
        assert!(!s.contains("IS NULL"), "IS TRUE 不含 NULL 分支: {s}");

        let out = rewrite_one(Expr::IsFalse(Box::new(col("f"))), &schema)
            .expect("rewrite ok")
            .data;
        let s = out.to_string();
        assert!(s.contains("=") && !s.contains("!="), "IS FALSE → col = 0: {s}");
        assert!(!s.contains("IS NULL"), "IS FALSE 不含 NULL 分支: {s}");
    }

    /// LIKE 数值左操作数 → CAST AS TEXT（原正确行为保持）。
    #[test]
    fn like_numeric_left_casts_to_text() {
        let schema = test_schema();
        let like = Expr::Like(datafusion::logical_expr::expr::Like {
            expr: Box::new(col("n")),
            negated: false,
            pattern: Box::new(lit("1%")),
            escape_char: None,
            case_insensitive: false,
        });
        let out = rewrite_one(like, &schema).expect("rewrite ok").data;
        let s = out.to_string();
        assert!(s.contains("CAST") && s.contains("Utf8"), "{s}");
    }

    /// 重复投影名消重（BATCH-49 49-🟠-13）。
    #[test]
    fn dedup_projection_basic() {
        // 无别名同推导名（括号规范化同名——parser_precedence 实面）
        assert_eq!(
            dedup_projection_names("select (NOT NULL) IS TRUE, NOT (NULL IS TRUE), NOT NULL IS TRUE;"),
            "select (NOT NULL) IS TRUE, NOT (NULL IS TRUE) as __pks_dup2, NOT NULL IS TRUE as __pks_dup3;"
        );
        // 重复别名（448 实面）：后两个加序号
        assert_eq!(
            dedup_projection_names("select hex(b)=hex(n) as t, bin(b)=bin(n) as t from bug15583;"),
            "select hex(b)=hex(n) as t, bin(b)=bin(n) as t__2 from bug15583;"
        );
        // 无重复零动作
        assert_eq!(
            dedup_projection_names("select a, b, a+0 from t1;"),
            "select a, b, a+0 from t1;"
        );
        // 字符串内逗号/括号不误分割
        assert_eq!(
            dedup_projection_names("select 'a,b(c', x from t;"),
            "select 'a,b(c', x from t;"
        );
        // 子查询括号内的 select 不受外层消重破坏（顶层项各异零动作）
        assert_eq!(
            dedup_projection_names("select (select max(v) from s), y from t;"),
            "select (select max(v) from s), y from t;"
        );
    }

    /// 文本层 BIT 算术桥接（BATCH-49 双层架构的文本半层）。
    #[test]
    fn text_bridge_bit_col_arith() {
        let cols = ["a".to_string(), "b".to_string()];
        // MTR 探针主形态：a+0 / a+0, b+0 / 0+a
        assert_eq!(
            rewrite_bit_arith_text_sql("select a+0 from t1", &cols),
            "select BIN_TO_NUM(CAST(a AS TEXT))+0 from t1"
        );
        assert_eq!(
            rewrite_bit_arith_text_sql("select a+0, b+0 from t1", &cols),
            "select BIN_TO_NUM(CAST(a AS TEXT))+0, BIN_TO_NUM(CAST(b AS TEXT))+0 from t1"
        );
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0 + a from t1", &cols),
            "select 0 + BIN_TO_NUM(CAST(a AS TEXT)) from t1"
        );
        // 词边界：ab 列不误伤（仅 a/b 在集合，ab 不匹配）
        assert_eq!(
            rewrite_bit_arith_text_sql("select ab+0 from t1", &cols),
            "select ab+0 from t1"
        );
        // 限定形态不桥（窄化声明：MTR 实面为裸列名）
        assert_eq!(
            rewrite_bit_arith_text_sql("select t.a+0 from t1 t", &cols),
            "select t.a+0 from t1 t"
        );
        // 函数参数位桥接（pre 允 '('：hex(b + 0)/conv(b + 0, 10, 2) 实面）
        assert_eq!(
            rewrite_bit_arith_text_sql("select hex(b + 0), bin(b + 0) from t1", &cols),
            "select hex(BIN_TO_NUM(CAST(b AS TEXT)) + 0), bin(BIN_TO_NUM(CAST(b AS TEXT)) + 0) from t1"
        );
        // 非算术不桥（hex(a) 等合法面零动作）
        assert_eq!(
            rewrite_bit_arith_text_sql("select hex(a) from t1", &cols),
            "select hex(a) from t1"
        );
        // 非 Bytes 列（集合外）零动作
        assert_eq!(
            rewrite_bit_arith_text_sql("select c+0 from t1", &cols),
            "select c+0 from t1"
        );
        // WHERE 谓词比较（op 集含比较符——Bytes 列与数字比较同炸面）
        assert_eq!(
            rewrite_bit_arith_text_sql(
                "select a+0, b+0 from t1 where a > 40 and b >= 200",
                &cols
            ),
            "select BIN_TO_NUM(CAST(a AS TEXT))+0, BIN_TO_NUM(CAST(b AS TEXT))+0 from t1 where BIN_TO_NUM(CAST(a AS TEXT)) > 40 and BIN_TO_NUM(CAST(b AS TEXT)) >= 200"
        );
    }

    #[test]
    fn text_bridge_bit_string_literal_arith() {
        let cols: Vec<String> = vec![];
        // ② 原始位串前缀形态（挂链在位串改写之前——b'101' 前缀保留）
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0 + b'101'", &cols),
            "select 0 + BIN_TO_NUM('101')"
        );
        assert_eq!(
            rewrite_bit_arith_text_sql("select b'101' + 0", &cols),
            "select BIN_TO_NUM('101') + 0"
        );
        // 空位串：b''+0 = 0（MySQL 语义）
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0 + b''", &cols),
            "select 0 + BIN_TO_NUM('')"
        );
        // **同形异义防误伤**：普通字符串常量 '101'+0 是合法 MySQL 语义
        //（=101，字符串数字转换），不得按位串桥成 5
        assert_eq!(
            rewrite_bit_arith_text_sql("select '101' + 0", &cols),
            "select '101' + 0"
        );
        // 非 01 体不桥（普通字符串算术是另一病灶面，窄化不动）
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0 + 'abc'", &cols),
            "select 0 + 'abc'"
        );
        // 字符串字面量内部的 "a+0" 形态不被列规则误伤
        assert_eq!(
            rewrite_bit_arith_text_sql("select 'say a+0 ok'", &["a".to_string()]),
            "select 'say a+0 ok'"
        );
    }

    /// ④⑤ 十六进制字面量算术（varbinary 语料实面）。
    #[test]
    fn text_bridge_hex_literal_arith() {
        let cols: Vec<String> = vec![];
        // ⑥ 0b 前缀二进制整数字面量 → 十进制（type_bit 769 实锤）
        assert_eq!(
            rewrite_bit_arith_text_sql("select bin(0b11111111)", &cols),
            "select bin(255)"
        );
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0b101", &cols),
            "select 5"
        );
        // 0b 后非 01 体不误伤（如 0bx 标识符形态）
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0bx", &cols),
            "select 0bx"
        );
        // ⑥' 链式位运算孤儿段兜底（parser_precedence 154 实锤：
        // 0xF0 | 0x0F | 0x55 第三段前缀是 ')' 非 ⑤ 算术紧邻形态）
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0x55", &cols),
            "select CAST(CONV('55',16,10) AS BIGINT)"
        );
    }

    /// bytes_bitop UDF 值语义（49R-🟠-17）：按字节 & | ^、左补零对齐、
    /// NULL 传播。
    #[test]
    fn bytes_bitop_udf_semantics() {
        use super::hex_to_bytes;
        // 左补零对齐：0x31 & 0x3139 → 0x0031（MySQL VARBINARY 语义）
        let a = hex_to_bytes("31").expect("a");
        let b = hex_to_bytes("3139").expect("b");
        assert_eq!(super::bytes_bitop(&a, &b, 0), vec![0x00, 0x31], "AND 左补零");
        assert_eq!(super::bytes_bitop(&a, &b, 1), vec![0x31, 0x39], "OR 左补零");
        assert_eq!(super::bytes_bitop(&a, &b, 2), vec![0x31, 0x08], "XOR 左补零");
        assert_eq!(hex_to_bytes(""), Some(Vec::new()), "空串合法");
        assert_eq!(hex_to_bytes("3x"), None, "非 hex → None");
        // UDF 标量端到端
        use datafusion::arrow::datatypes::{DataType, Field};
        use datafusion::common::ScalarValue;
        use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
        let udf = super::BytesBitopUdf;
        let mk = |a: Option<&str>, b: Option<&str>, op: i64| ScalarFunctionArgs {
            args: vec![
                ColumnarValue::Scalar(ScalarValue::Utf8(a.map(String::from))),
                ColumnarValue::Scalar(ScalarValue::Utf8(b.map(String::from))),
                ColumnarValue::Scalar(ScalarValue::Int64(Some(op))),
            ],
            arg_fields: vec![],
            number_rows: 1,
            return_field: Arc::new(Field::new("o", DataType::Utf8, true)),
            config_options: Arc::new(datafusion::config::ConfigOptions::default()),
        };
        match udf.invoke_with_args(mk(Some("31"), Some("3139"), 1)).expect("invoke") {
            ColumnarValue::Scalar(ScalarValue::Utf8(Some(h))) => assert_eq!(h, "3139"),
            o => panic!("hex 文本出参: {o:?}"),
        }
        // NULL 传播
        match udf.invoke_with_args(mk(None, Some("31"), 0)).expect("null") {
            ColumnarValue::Scalar(ScalarValue::Utf8(None)) => {}
            o => panic!("NULL 入 NULL 出: {o:?}"),
        }
    }

    /// ③ atom 对文本规则（b/c 列 & | ^ 0x / 互位运算 → bytes_bitop）。
    #[test]
    fn text_bridge_bytes_bitop_atoms() {
        let cols = ["b".to_string(), "c".to_string()];
        // 列 op hex（varbinary 100 实面）
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT hex(b & 0x31393838) FROM t1", &cols),
            "SELECT hex(bytes_bitop(hex(b), '31393838', 0)) FROM t1"
        );
        // 列 op 列
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT hex(b ^ c) FROM t1", &cols),
            "SELECT hex(bytes_bitop(hex(b), hex(c), 2)) FROM t1"
        );
        // 列 op NULL → NULL 操作数直传
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT b | NULL FROM t1", &cols),
            "SELECT bytes_bitop(hex(b), NULL, 1) FROM t1"
        );
        // b'位串' 对侧 → hex 化（0b1011 → 'b'）
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT hex(b & b'00001011') FROM t1", &cols),
            "SELECT hex(bytes_bitop(hex(b), 'b', 0)) FROM t1"
        );
    }

    /// ⑥'' 字符串数值位运算（'12' | '12' → (12+0)|(12+0)——MySQL 数值
    /// 前缀解析语义；算术面 '101'+0 合法不动）。
    #[test]
    fn text_bridge_strnum_bitop() {
        let cols: Vec<String> = vec![];
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT '12' | '12';", &cols),
            "SELECT CAST('12' AS BIGINT) | 12;"
        );
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT '12' | 1;", &cols),
            "SELECT CAST('12' AS BIGINT) | 1;"
        );
        // 算术不受影响（字符串算术是合法 MySQL 语义）
        assert_eq!(
            rewrite_bit_arith_text_sql("SELECT '101' + 0", &cols),
            "SELECT '101' + 0"
        );
        // X'ffff'+0 = 65535（MySQL 十六进制串）
        assert_eq!(
            rewrite_bit_arith_text_sql("select X'ffff'+0", &cols),
            "select CAST(CONV('ffff',16,10) AS BIGINT)+0"
        );
        // 0+x'41'
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0+x'41'", &cols),
            "select 0+CAST(CONV('41',16,10) AS BIGINT)"
        );
        // 0x 前缀整数：0x41+0
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0x41+0", &cols),
            "select CAST(CONV('41',16,10) AS BIGINT)+0"
        );
        // 双边 0x | 0x（位运算）
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0x41 | 0x7f", &cols),
            "select CAST(CONV('41',16,10) AS BIGINT) | CAST(CONV('7f',16,10) AS BIGINT)"
        );
        // 空十六进制串
        assert_eq!(
            rewrite_bit_arith_text_sql("select 0+x''", &cols),
            "select 0+CAST(CONV('',16,10) AS BIGINT)"
        );
    }
}

#[cfg(test)]
mod b49r_varbinary_repro_tests {
    use super::rewrite_bit_arith_text_sql;

    /// varbinary.slt 100 行端到端文本桥复现（bitwise 残余 9 条攻坚）。
    #[test]
    fn varbinary_100_repro() {
        let cols = vec!["b".to_string(), "c".to_string()];
        let sql = "SELECT hex(b & c), hex(b & 0x31393838), b & NULL, hex(b & 0b00000000000000000000000000001011), hex(0x31393838 & b), NULL & b, hex(0b00000000000000000000000000001011 & b) FROM t1;";
        let out = rewrite_bit_arith_text_sql(sql, &cols);
        eprintln!("V100={out}");
        assert!(!out.contains('&'), "位运算必须全部改写到 bytes_bitop: {out}");
    }
}

#[cfg(test)]
mod b49r_line7_repro_tests {
    use super::rewrite_bit_arith_text_sql;

    /// varbinary.slt 7 行复现（无 FROM 语句 hex 算术）。
    #[test]
    fn varbinary_7_repro() {
        let cols: Vec<String> = vec![];
        let out = rewrite_bit_arith_text_sql("select 0x31+1,concat(0x31)+1,-0xf;", &cols);
        eprintln!("L7={out}");
        assert!(!out.contains("0x"), "hex 必须全部 CONV 化: {out}");
    }
}

#[cfg(test)]
mod b49r_df_exec_repro_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDb;
    use std::sync::Arc;

    /// 7 行改写后 SQL 的 DF 执行复现（CONV CAST 链是否真报 Utf8+Int64）。
    #[tokio::test]
    async fn line7_df_exec() {
        let db = Arc::new(PksDb::open_memory().expect("open"));
        let c = PksSessionContext::new(&db);
        let r = c
            .sql("select CAST(CONV('31',16,10) AS BIGINT)+1,CAST(concat(CAST(CONV('31',16,10) AS BIGINT)) AS BIGINT)+1,-CAST(CONV('f',16,10) AS BIGINT);")
            .await;
        eprintln!("L7EXEC={:?}", r.as_ref().map(|b| b.len()).map_err(|e| e.to_string()));
        let _ = r;
    }
}

#[cfg(test)]
mod b49r_cast_bisect_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDb;
    use std::sync::Arc;

    #[tokio::test]
    async fn cast_bisect() {
        let db = Arc::new(PksDb::open_memory().expect("open"));
        let c = PksSessionContext::new(&db);
        for sql in [
            "select CAST('31' AS BIGINT)+1;",
            "select CONV('31',16,10)+0;",
            "select CAST(CONV('31',16,10) AS BIGINT);",
        ] {
            let r = c.sql(sql).await;
            eprintln!("BISECT [{sql}] => {:?}", r.as_ref().map(|b| b.len()).map_err(|e| e.to_string().chars().take(90).collect::<String>()));
        }
    }
}

#[cfg(test)]
mod b49r_cast_bisect2_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDb;
    use std::sync::Arc;

    #[tokio::test]
    async fn cast_bisect2() {
        let db = Arc::new(PksDb::open_memory().expect("open"));
        let c = PksSessionContext::new(&db);
        for sql in [
            "select CAST(CONV('31',16,10) AS BIGINT)+1;",
            "select CAST(CONV('31', 16, 10) AS BIGINT)+1;",
        ] {
            let r = c.sql(sql).await;
            eprintln!("B2 [{sql}] => {:?}", r.as_ref().map(|b| b.len()).map_err(|e| e.to_string().chars().take(100).collect::<String>()));
        }
    }
}

