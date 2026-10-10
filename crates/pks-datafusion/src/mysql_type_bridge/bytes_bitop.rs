//! 字节串位运算 UDF（B49R，自 mysql_type_bridge.rs 1:1 下沉）：bytes_bitop/hex 互转。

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
use super::analyzer::{bytes_bitop, bytes_to_hex, hex_to_bytes, parse_bits, BinToNumUdf};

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
            // plan62 F-02① 修正：uniform(3, [Utf8, Utf8, Int64]) 是「三参同型」
            // 语义——('hex','hex',0) 混合型永不匹配 → 规划期被常量折叠为 NULL
            //（EXPLAIN 实锤 Projection: Utf8(NULL)，49R 首版只断言改写文本
            // 未跑执行，死代码冒充修复）。改 one_of：前两参 Utf8、第三参 Int64。
            Signature::one_of(
                vec![datafusion::logical_expr::TypeSignature::Exact(vec![
                    DataType::Utf8,
                    DataType::Utf8,
                    DataType::Int64,
                ])],
                Volatility::Immutable,
            )
        })
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        // plan62 F-02①：字节串出参（Binary）——HEX() 消费字节串产 hex 文本，
        // 裸位运算输出=字节串本体（MySQL VARBINARY 语义）。
        Ok(DataType::Binary)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        // plan62 F-02① 补列形态：hex(col) 作为参数是 Array（标量-only 首版
        // 对列值直出 NULL——dbg_column_hex_feed 实锤）。逐行求值后统一产出。
        let utf8_inner =
            |v: ScalarValue| -> Option<String> {
                match v {
                    ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s),
                    _ => None,
                }
            };
        let text_at = |i: usize| -> (usize, Box<dyn Fn(usize) -> Option<String> + '_>) {
            match args.args.get(i) {
                Some(ColumnarValue::Array(arr)) => {
                    let n = arr.len();
                    let arr2 = Arc::clone(arr);
                    (n, Box::new(move |r: usize| {
                        ScalarValue::try_from_array(arr2.as_ref(), r)
                            .ok()
                            .and_then(utf8_inner)
                    }))
                }
                Some(ColumnarValue::Scalar(s)) => {
                    let sv = utf8_inner(s.clone());
                    (1usize, Box::new(move |_r: usize| sv.clone()))
                }
                None => (1usize, Box::new(|_r: usize| None)),
            }
        };
        let (len_a, at_a) = text_at(0);
        let (len_b, at_b) = text_at(1);
        let len = len_a.max(len_b);
        let op = match args.args.get(2) {
            Some(ColumnarValue::Scalar(ScalarValue::Int64(Some(k)))) => *k,
            _ => return Ok(ColumnarValue::Scalar(ScalarValue::Binary(None))),
        };
        // plan62 F-02① 出参改 Binary（MySQL 字节串语义）：HEX(bytes_bitop(...))
        // 消费字节串产 hex 文本（hex.rs ScalarValue::Binary 分支）——首版产
        // hex 文本被外层 HEX 再编码（ATOM=30303036，期望 0F；49R 只断言改写
        // 文本未跑执行的双重编码实锤）。
        let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
        for i in 0..len {
            let out = at_a(i)
                .and_then(|a| hex_to_bytes(&a))
                .zip(at_b(i).and_then(|b| hex_to_bytes(&b)))
                .map(|(ab, bb)| bytes_bitop(&ab, &bb, op.clamp(0, 2) as u8));
            outs.push(out);
        }
        if len == 1 {
            return Ok(ColumnarValue::Scalar(ScalarValue::Binary(outs.remove(0))));
        }
        let vals: Vec<ScalarValue> = outs.into_iter().map(ScalarValue::Binary).collect();
        let arr = ScalarValue::iter_to_array(vals)?;
        Ok(ColumnarValue::Array(arr))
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
pub(crate) fn is_numeric(dt: Option<&DataType>) -> bool {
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

// ── 位非 UDF 对（plan62 F-02①，mysql-mtr func_bitwise_ops 语料 ~ 面 15 条
// + Bytes 列 ~vbin coercion 面）—————————————————————————————
// DF 55 无 BitwiseNot 一元（"Unsupported SQL unary operator BitwiseNot"），
// 文本桥把 `~atom` 改写为本 UDF 调用：
// - bit_not(x)：整数域。MySQL `~x` = 64 位取反（u64 语义），i64 解释下
//   = Rust `!x`（-x-1）；NULL 入 → NULL 出。
// - bytes_bitnot(hex)：字节串域。按字节取反（VARBINARY 语义），hex 文本
//   入 → hex 文本出；非 hex 文本 → NULL（防御面，与 bytes_bitop 同口径）。

/// 整数域位非（`~x` 改写目标）。
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct BitNotUdf;

impl ScalarUDFImpl for BitNotUdf {
    fn name(&self) -> &str {
        "bit_not"
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::numeric(1, Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Int64)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let Some(arg) = args.args.first() else {
            return plan_err!("bit_not() requires exactly 1 argument");
        };
        let len = match arg {
            ColumnarValue::Array(arr) => arr.len(),
            ColumnarValue::Scalar(_) => 1,
        };
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let v = match arg {
                ColumnarValue::Scalar(s) => s.clone(),
                ColumnarValue::Array(arr) => ScalarValue::try_from_array(arr, i)?,
            };
            let n = match &v {
                ScalarValue::Int8(Some(x)) => Some(*x as i64),
                ScalarValue::Int16(Some(x)) => Some(*x as i64),
                ScalarValue::Int32(Some(x)) => Some(*x as i64),
                ScalarValue::Int64(Some(x)) => Some(*x),
                ScalarValue::UInt8(Some(x)) => Some(*x as i64),
                ScalarValue::UInt16(Some(x)) => Some(*x as i64),
                ScalarValue::UInt32(Some(x)) => Some(*x as i64),
                ScalarValue::UInt64(Some(x)) => Some(*x as i64),
                _ => None,
            };
            out.push(ScalarValue::Int64(n.map(|x| !x)));
        }
        if len == 1 {
            Ok(ColumnarValue::Scalar(out.remove(0)))
        } else {
            let arr = ScalarValue::iter_to_array(out.into_iter())?;
            Ok(ColumnarValue::Array(arr))
        }
    }
}

/// 字节串域位非（`~vbin` 改写目标）：hex 文本入 → 按字节取反 → hex 文本出。
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct BytesBitnotUdf;

impl ScalarUDFImpl for BytesBitnotUdf {
    fn name(&self) -> &str {
        "bytes_bitnot"
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        // plan62 F-02①：字节串出参（与 bytes_bitop 同改——HEX() 消费字节串）。
        Ok(DataType::Binary)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        // 列形态（hex(col) 产出数组）逐行求值；标量形态直出。
        // Box<dyn Fn> 统一两分支闭包类型；Utf8 变体解双层 Option。
        let utf8_inner =
            |v: ScalarValue| -> Option<String> {
                match v {
                    ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s),
                    _ => None,
                }
            };
        let (len, at): (usize, Box<dyn Fn(usize) -> Option<String> + '_>) = match args.args.first()
        {
            Some(ColumnarValue::Array(arr)) => {
                let n = arr.len();
                let arr2 = Arc::clone(arr);
                (
                    n,
                    Box::new(move |i: usize| {
                        ScalarValue::try_from_array(arr2.as_ref(), i)
                            .ok()
                            .and_then(utf8_inner)
                    }),
                )
            }
            Some(ColumnarValue::Scalar(s)) => {
                let sv = utf8_inner(s.clone());
                (1usize, Box::new(move |_i: usize| sv.clone()))
            }
            None => return Ok(ColumnarValue::Scalar(ScalarValue::Binary(None))),
        };
        let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
        for i in 0..len {
            let flipped = at(i)
                .and_then(|h| hex_to_bytes(&h))
                .map(|h| h.iter().map(|b| !b).collect::<Vec<u8>>());
            outs.push(flipped);
        }
        if len == 1 {
            return Ok(ColumnarValue::Scalar(ScalarValue::Binary(outs.remove(0))));
        }
        let vals: Vec<ScalarValue> = outs.into_iter().map(ScalarValue::Binary).collect();
        let arr = ScalarValue::iter_to_array(vals)?;
        Ok(ColumnarValue::Array(arr))
    }
}

/// 会话注册构造器（plan62 F-02①：文本桥 `~atom` 改写按名引用）。
#[cfg(feature = "sql-compat")]
pub fn bit_not_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(BitNotUdf)
}

/// 会话注册构造器（plan62 F-02①：Bytes 列 `~col` 改写按名引用）。
#[cfg(feature = "sql-compat")]
pub fn bytes_bitnot_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(BytesBitnotUdf)
}
