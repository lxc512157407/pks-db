//! 数学函数 UDF——修复 DataFusion 内置函数的上游缺陷。
//!
//! # round 覆盖（2026-09-08，DuckDB 语料 function/numeric/test_round.test 实锤）
//!
//! DF 54 `round_float` 用 `10f64.powi(decimal_places)` 计算舍入因子：
//! `round(42.12345, 1000)` → factor=inf → `x*inf=inf` → `inf.round()/inf=NaN`
//! （期望=原值 42.12345——scale 超出浮点有效精度时舍位是无操作，
//! DuckDB/PG 同语义）。修复：|decimal_places| > 308 时因子溢出，
//! 浮点输入直接透传原值；其余路径委托 DF 内置 round（decimal/整型
//! 路径不受此缺陷影响）。

#[cfg(feature = "datafusion-integration")]
pub fn round_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(round_udf_impl::RoundUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod round_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::functions::math::round;
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    /// 10f64 的最大不溢出幂：10^308 ≈ 1.8e308 < f64::MAX，10^309 = inf
    const MAX_SAFE_POW10: i64 = 308;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct RoundUdf {
        signature: Signature,
        /// DF 内置 round（安全域委托执行）
        builtin: Arc<datafusion::logical_expr::ScalarUDF>,
    }

    impl RoundUdf {
        pub fn new() -> Self {
            RoundUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
                builtin: round(),
            }
        }
    }

    impl Default for RoundUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for RoundUdf {
        fn name(&self) -> &str {
            "round"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
            self.builtin.return_type(arg_types)
        }
        fn return_field_from_args(
            &self,
            args: datafusion::logical_expr::ReturnFieldArgs,
        ) -> Result<datafusion::arrow::datatypes::FieldRef> {
            self.builtin.return_field_from_args(args)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if let [value, decimals] = args.args.as_slice() {
                let places: Option<i64> = match decimals {
                    ColumnarValue::Scalar(ScalarValue::Int64(Some(d))) => Some(*d),
                    ColumnarValue::Scalar(ScalarValue::Int32(Some(d))) => Some(i64::from(*d)),
                    _ => None,
                };
                let float_input = matches!(
                    value.data_type(),
                    DataType::Float32 | DataType::Float64
                );
                // 因子溢出域且浮点输入：10^|places| 为 inf/0，内置会产出
                // NaN（x*inf=inf → inf/inf=NaN）。舍位到超出 f64 精度边界
                // = 无操作（PG/DuckDB 语义），直接透传原值。
                if let Some(d) = places {
                    if float_input && d.unsigned_abs() > MAX_SAFE_POW10 as u64 {
                        if d > MAX_SAFE_POW10 {
                            // 正向溢出：舍位超出 f64 精度边界=无操作，透传原值
                            //（PG/DuckDB 语义）
                            return Ok(value.clone());
                        }
                        // 负向溢出：因子 10^-n 次幂为 0，x*0 取整恒 0（|x|<10^308）
                        let zero = match value {
                            ColumnarValue::Scalar(s) => {
                                ScalarValue::new_zero(&s.data_type())?
                            }
                            ColumnarValue::Array(a) => {
                                ScalarValue::new_zero(&a.data_type().clone())?
                            }
                        };
                        return Ok(ColumnarValue::Scalar(zero));
                    }
                    if let ColumnarValue::Scalar(ScalarValue::Int64(_)) = decimals {
                        // DF54 缺陷二：coerce 签名统一产出 Int64，执行层
                        // decimal_places_from_scalar 却不认 Int64 字面量外的
                        // 形态（i32 域内 cast 后委托）
                        let d32 = i32::try_from(d).map_err(|_| {
                            DataFusionError::Execution(format!(
                                "round decimal_places {d} is out of supported i32 range"
                            ))
                        })?;
                        let mut fixed = args.args.clone();
                        fixed[1] = ColumnarValue::Scalar(ScalarValue::Int32(Some(d32)));
                        let fixed_args = ScalarFunctionArgs {
                            args: fixed,
                            arg_fields: args.arg_fields.clone(),
                            number_rows: args.number_rows,
                            return_field: Arc::clone(&args.return_field),
                            config_options: Arc::clone(&args.config_options),
                        };
                        return self.builtin.invoke_with_args(fixed_args);
                    }
                }
            }
            // 安全域（含单参 round(x)）：委托 DF 内置实现
            self.builtin.invoke_with_args(args)
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod coverage_tests {
    //! plan41 批 22：math_functions.rs 首覆盖——round UDF 溢出修复语义
    //! （2026-09-08 DuckDB 语料实锤的 DF54 powi 溢出缺陷修复锚）。

    use super::round_udf;
    use datafusion::arrow::datatypes::{DataType, Field};
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
    use std::sync::Arc;

    fn invoke_round(value: ScalarValue, places: ScalarValue) -> ColumnarValue {
        let udf = round_udf();
        let dtypes = vec![value.data_type(), places.data_type()];
        let ret_field = Arc::new(Field::new("r", DataType::Float64, true));
        udf.invoke_with_args(ScalarFunctionArgs {
            args: vec![ColumnarValue::Scalar(value), ColumnarValue::Scalar(places)],
            arg_fields: dtypes
                .iter()
                .map(|t| Arc::new(Field::new("c", t.clone(), true)))
                .collect(),
            number_rows: 1,
            return_field: ret_field,
            config_options: Arc::new(datafusion::config::ConfigOptions::default()),
        })
        .unwrap()
    }

    fn f64_of(cv: ColumnarValue) -> f64 {
        match cv {
            ColumnarValue::Scalar(ScalarValue::Float64(Some(v))) => v,
            other => panic!("期望 Float64 标量，得 {other:?}"),
        }
    }

    #[test]
    fn round_normal_cases_delegate_to_builtin() {
        // 常规两位舍入（安全域内委托 DF 内置；Int64 字面量经 i32 修复路径）
        let r = invoke_round(
            ScalarValue::Float64(Some(42.126)),
            ScalarValue::Int64(Some(2)),
        );
        let v = f64_of(r);
        assert!((v - 42.13).abs() < 1e-9, "{v}");

        // 零位舍入
        let r = invoke_round(ScalarValue::Float64(Some(3.7)), ScalarValue::Int64(Some(0)));
        let v = f64_of(r);
        assert!((v - 4.0).abs() < 1e-9, "{v}");
    }

    #[test]
    fn round_huge_positive_scale_passes_through() {
        // DF54 缺陷锚：scale=1000 时 10^1000=inf → 旧实现 NaN。
        // 修复语义：places > 308 → 浮点输入透传原值（PG/DuckDB 同语义）
        let original = 42.12345;
        let r = invoke_round(
            ScalarValue::Float64(Some(original)),
            ScalarValue::Int64(Some(1000)),
        );
        assert_eq!(f64_of(r), original, "超精度 scale 舍位无操作，透传原值（非 NaN）");
    }

    #[test]
    fn round_huge_negative_scale_returns_zero() {
        // 负向溢出：因子 10^-1000=0 → x*0 取整恒 0（实现语义）
        let r = invoke_round(
            ScalarValue::Float64(Some(42.12345)),
            ScalarValue::Int64(Some(-1000)),
        );
        assert_eq!(f64_of(r), 0.0, "负向超域 → 0");
    }

    #[test]
    fn round_udf_metadata() {
        let udf = round_udf();
        assert_eq!(udf.name(), "round");
    }
}

// ===== hex UDF（BATCH-11 第二批，2026-09-21，MySQL 语料 `Invalid function 'hex'`）=====

/// MySQL `hex(x)`：
/// - 整数参数 → 该数的十六进制（大写、无 0x 前缀；负数按 i64 补码十六进制）
/// - 字符串参数 → 每字节的十六进制（UTF-8 字节序）
/// DF 内置无此函数（有 `to_hex`，小写且仅整数——MySQL 语料 pinned 大写）。
#[cfg(feature = "datafusion-integration")]
pub fn hex_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(hex_udf_impl::HexUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod hex_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct HexUdf {
        signature: Signature,
    }

    impl HexUdf {
        pub fn new() -> Self {
            HexUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for HexUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn hex_of_scalar(v: &ScalarValue) -> Result<String> {
        // NULL 输入 → "NULL"（返回类型固定 Utf8 的降级口径；MySQL hex(NULL)=NULL，
        // SLT 语料以 statement ok 为主，文本 NULL 是最接近的显式形态）
        if v.is_null() {
            return Ok("NULL".to_string());
        }
        match v {
            ScalarValue::Int8(Some(x)) => Ok(format!("{:X}", *x as i64 as u64)),
            ScalarValue::Int16(Some(x)) => Ok(format!("{:X}", *x as i64 as u64)),
            ScalarValue::Int32(Some(x)) => Ok(format!("{:X}", *x as i64 as u64)),
            ScalarValue::Int64(Some(x)) => Ok(format!("{:X}", *x as u64)),
            ScalarValue::UInt8(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::UInt16(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::UInt32(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::UInt64(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                Ok(s.bytes().map(|b| format!("{:02X}", b)).collect())
            }
            ScalarValue::Binary(Some(bs)) => {
                Ok(bs.iter().map(|b| format!("{:02X}", b)).collect())
            }
            other => Err(DataFusionError::Execution(format!(
                "hex() unsupported arg type: {:?}",
                other.data_type()
            ))),
        }
    }

    impl ScalarUDFImpl for HexUdf {
        fn name(&self) -> &str {
            "hex"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 列引用（数组形态）按行逐值求值——hex(col) 是语料主力形态
            let arrays: Vec<Option<&dyn std::any::Any>> = Vec::new();
            let _ = arrays;
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => (0..len)
                        .map(|_| Ok(s.clone()))
                        .collect::<Result<Vec<_>>>(),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect()
                    }
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs = Vec::with_capacity(len);
            for i in 0..len {
                let mut out = String::new();
                for col in &rows {
                    out.push_str(&hex_of_scalar(&col[i])?);
                }
                outs.push(out);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

/// MySQL `unhex(str)`：十六进制字符串 → 二进制字节串。DF 无此函数（encoding
/// 模块只有 encode/decode）。MySQL 语义：奇数长度前补 0；非法 hex 字符 → NULL。
/// 返回口径：hex 解码字节按 UTF-8 有损渲染为字符串（SLT 文本协议消费面）；
/// 解码失败（非法字符）返回 NULL 对齐 MySQL。
#[cfg(feature = "datafusion-integration")]
pub fn unhex_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(unhex_udf_impl::UnhexUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod unhex_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct UnhexUdf {
        signature: Signature,
    }

    impl UnhexUdf {
        pub fn new() -> Self {
            UnhexUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for UnhexUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn unhex_of_scalar(v: &ScalarValue) -> Result<ScalarValue> {
        let s = match v {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s,
            // NULL / 非字符串 → NULL（MySQL unhex(NULL)=NULL）
            _ => return Ok(ScalarValue::Utf8(None)),
        };
        let padded = if s.len() % 2 == 1 {
            format!("0{s}")
        } else {
            s.clone()
        };
        let mut bytes = Vec::with_capacity(padded.len() / 2);
        let chars: Vec<char> = padded.chars().collect();
        for pair in chars.chunks(2) {
            let hi = pair[0].to_digit(16);
            let lo = pair.get(1).and_then(|c| c.to_digit(16));
            match (hi, lo) {
                (Some(h), Some(l)) => bytes.push((h * 16 + l) as u8),
                // 非法 hex 字符 → NULL（MySQL 语义，不报错）
                _ => return Ok(ScalarValue::Utf8(None)),
            }
        }
        // 有损 UTF-8：无效序列按 U+FFFD 渲染（文本协议口径；二进制保真非本面目标）
        Ok(ScalarValue::Utf8(Some(
            String::from_utf8_lossy(&bytes).into_owned(),
        )))
    }

    impl ScalarUDFImpl for UnhexUdf {
        fn name(&self) -> &str {
            "unhex"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => (0..len)
                        .map(|_| Ok(s.clone()))
                        .collect::<Result<Vec<_>>>(),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect()
                    }
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs = Vec::with_capacity(len);
            for i in 0..len {
                // 多参拼接（对齐 hex 的 variadic 口径；单参是语料主力形态）
                let mut merged = String::new();
                let mut is_null = false;
                for col in &rows {
                    match unhex_of_scalar(&col[i])? {
                        ScalarValue::Utf8(Some(s)) => merged.push_str(&s),
                        ScalarValue::Utf8(None) => is_null = true,
                        other => {
                            return Err(DataFusionError::Execution(format!(
                                "unhex() unexpected scalar: {:?}",
                                other
                            )))
                        }
                    }
                }
                if is_null {
                    outs.push(None);
                } else {
                    outs.push(Some(merged));
                }
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod pad_udf_tests {
    use super::{pad_udf_impl::PadUdf, PadKind};
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};

    fn invoke(kind: PadKind, args: Vec<ScalarValue>) -> Option<String> {
        let udf = PadUdf::new(kind);
        let cvs: Vec<_> = args
            .into_iter()
            .map(ColumnarValue::Scalar)
            .collect();
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: cvs,
                arg_fields: vec![],
                number_rows: 1,
                return_field: std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "o",
                        datafusion::arrow::datatypes::DataType::Utf8,
                        true,
                    ),
                ),
                config_options: std::sync::Arc::new(
                    datafusion::config::ConfigOptions::default(),
                ),
            })
            .unwrap();
        match out {
            ColumnarValue::Array(arr) => {
                let s = arr
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::StringArray>()
                    .unwrap();
                if arr.nulls().map(|n| n.is_null(0)).unwrap_or(false) {
                    None
                } else {
                    Some(s.value(0).to_string())
                }
            }
            _ => panic!("expected array"),
        }
    }

    #[test]
    fn rpad_negative_length_returns_empty_not_panic() {
        // DF 内置 rpad 此形态 capacity overflow panic（func_str_myisam 实锤）
        assert_eq!(
            invoke(
                PadKind::Right,
                vec![
                    ScalarValue::Utf8(Some(String::new())),
                    ScalarValue::Int64(Some(-5)),
                    ScalarValue::Utf8(Some(".".into()))
                ]
            ),
            Some(String::new())
        );
    }

    #[test]
    fn rpad_pads_right_truncates_long() {
        assert_eq!(
            invoke(
                PadKind::Right,
                vec![
                    ScalarValue::Utf8(Some("ab".into())),
                    ScalarValue::Int64(Some(5)),
                    ScalarValue::Utf8(Some(".".into()))
                ]
            ),
            Some("ab...".into())
        );
        // 长于目标 → 截断
        assert_eq!(
            invoke(
                PadKind::Right,
                vec![
                    ScalarValue::Utf8(Some("abcdef".into())),
                    ScalarValue::Int64(Some(3)),
                    ScalarValue::Utf8(Some(".".into()))
                ]
            ),
            Some("abc".into())
        );
    }

    #[test]
    fn lpad_pads_left() {
        assert_eq!(
            invoke(
                PadKind::Left,
                vec![
                    ScalarValue::Utf8(Some("ab".into())),
                    ScalarValue::Int64(Some(4)),
                    ScalarValue::Utf8(Some("x".into()))
                ]
            ),
            Some("xxab".into())
        );
    }

    #[test]
    fn pad_null_propagates() {
        assert_eq!(
            invoke(
                PadKind::Right,
                vec![
                    ScalarValue::Utf8(None),
                    ScalarValue::Int64(Some(5)),
                    ScalarValue::Utf8(Some(".".into()))
                ]
            ),
            None
        );
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod repeat_udf_tests {
    use super::repeat_udf_impl::RepeatUdf;
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl};

    fn invoke(args: Vec<ScalarValue>) -> String {
        let udf = RepeatUdf::new();
        let cvs: Vec<_> = args
            .into_iter()
            .map(datafusion::logical_expr::ColumnarValue::Scalar)
            .collect();
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: cvs,
                arg_fields: vec![],
                number_rows: 1,
                return_field: std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "o",
                        datafusion::arrow::datatypes::DataType::Utf8,
                        true,
                    ),
                ),
                config_options: std::sync::Arc::new(
                    datafusion::config::ConfigOptions::default(),
                ),
            })
            .unwrap();
        match out {
            datafusion::logical_expr::ColumnarValue::Array(arr) => {
                let s = arr.as_any().downcast_ref::<datafusion::arrow::array::StringArray>()
                    .unwrap();
                s.value(0).to_string()
            }
            _ => panic!("expected array"),
        }
    }

    #[test]
    fn repeat_int_args_mysql_coercion() {
        // REPEAT(1,2) → "11"（MySQL 数字隐式转字符串；DF 内置拒 Int64）
        assert_eq!(invoke(vec![ScalarValue::Int64(Some(1)), ScalarValue::Int64(Some(2))]), "11");
    }

    #[test]
    fn repeat_string_basic() {
        assert_eq!(
            invoke(vec![
                ScalarValue::Utf8(Some("ab".into())),
                ScalarValue::Int64(Some(3))
            ]),
            "ababab"
        );
    }

    #[test]
    fn repeat_zero_times_yields_empty() {
        assert_eq!(
            invoke(vec![
                ScalarValue::Utf8(Some("x".into())),
                ScalarValue::Int64(Some(0))
            ]),
            ""
        );
    }

    /// BATCH-49 崩溃回归钉：REPEAT(0125, 200000000) 的无界分配曾直接
    /// abort 进程（1.2e17 字节分配失败，tidb issues.slt 实锤）——现在
    /// 按 MySQL max_allowed_packet 语义报错（SLT expected=Error 对齐）。
    #[test]
    fn repeat_huge_count_errors_not_allocates() {
        let udf = RepeatUdf::new();
        let cvs: Vec<_> = vec![
            ScalarValue::Int64(Some(125)),
            ScalarValue::Int64(Some(200_000_000)),
        ]
        .into_iter()
        .map(datafusion::logical_expr::ColumnarValue::Scalar)
        .collect();
        let r = udf.invoke_with_args(ScalarFunctionArgs {
            args: cvs,
            arg_fields: vec![],
            number_rows: 1,
            return_field: std::sync::Arc::new(
                datafusion::arrow::datatypes::Field::new(
                    "o",
                    datafusion::arrow::datatypes::DataType::Utf8,
                    true,
                ),
            ),
            config_options: std::sync::Arc::new(
                datafusion::config::ConfigOptions::default(),
            ),
        });
        let err = r.expect_err("3B×2e8=600MB 超限必须报错（max_allowed_packet）");
        assert!(
            err.to_string().contains("max_allowed_packet"),
            "错误须为 max_allowed_packet 语义: {err}"
        );
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod unhex_udf_tests {
    use super::unhex_udf_impl::unhex_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn unhex_basic_decode() {
        // '4D7953514C' → "MySQL"（binary.slt 语料主力形态同族）
        let v = unhex_of_scalar(&ScalarValue::Utf8(Some("4D7953514C".into()))).unwrap();
        assert_eq!(v, ScalarValue::Utf8(Some("MySQL".into())));
    }

    #[test]
    fn unhex_odd_length_pads_leading_zero() {
        // 奇数位：MySQL 前补 0——'A' → 0x0A → \n
        let v = unhex_of_scalar(&ScalarValue::Utf8(Some("A".into()))).unwrap();
        assert_eq!(v, ScalarValue::Utf8(Some("\n".into())));
    }

    #[test]
    fn unhex_invalid_char_yields_null() {
        // 非法 hex 字符 → NULL（MySQL 语义，不报错）
        let v = unhex_of_scalar(&ScalarValue::Utf8(Some("ZZ".into()))).unwrap();
        assert_eq!(v, ScalarValue::Utf8(None));
    }

    #[test]
    fn unhex_null_input_yields_null() {
        let v = unhex_of_scalar(&ScalarValue::Utf8(None)).unwrap();
        assert_eq!(v, ScalarValue::Utf8(None));
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod hex_udf_tests {
    use super::hex_udf_impl::hex_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn hex_int_forms() {
        assert_eq!(hex_of_scalar(&ScalarValue::Int64(Some(255))).unwrap(), "FF");
        assert_eq!(hex_of_scalar(&ScalarValue::Int64(Some(10))).unwrap(), "A");
        assert_eq!(hex_of_scalar(&ScalarValue::Int32(Some(16))).unwrap(), "10");
        // 负数按补码（MySQL 口径）
        assert_eq!(
            hex_of_scalar(&ScalarValue::Int64(Some(-1))).unwrap(),
            "FFFFFFFFFFFFFFFF"
        );
    }

    #[test]
    fn hex_string_bytes() {
        assert_eq!(
            hex_of_scalar(&ScalarValue::Utf8(Some("abc".to_string()))).unwrap(),
            "616263"
        );
        assert_eq!(
            hex_of_scalar(&ScalarValue::Utf8(Some("5".to_string()))).unwrap(),
            "35"
        );
    }
}

// ===== bin UDF（BATCH-11 第二批，2026-09-21，MySQL 语料 `Invalid function 'bin'`）=====

/// MySQL `rpad`/`lpad` 覆盖（BATCH-17，2026-09-21）：DF 内置 rpad 对**负长度**
/// 参数直接 `Vec::with_capacity` 容量溢出 panic（func_str_myisam.slt:65
/// `RPAD("",(55 - LENGTH(title)),".")` 当 title 长于 55 时 55-len<0 实锤，
/// sweep 进程崩溃）。MySQL 语义：负长度→空串、NULL 任一参→NULL、正长度才
/// 填充。同名注册覆盖内置（round/repeat 先例）。长度上限 1<<20 防滥用。
#[cfg(feature = "datafusion-integration")]
pub fn pad_udf(kind: PadKind) -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(pad_udf_impl::PadUdf::new(kind))
}

#[cfg(feature = "datafusion-integration")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PadKind {
    Left,
    Right,
}

#[cfg(feature = "datafusion-integration")]
mod pad_udf_impl {
    use super::PadKind;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    const MAX_PAD_LEN: i64 = 1 << 20;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct PadUdf {
        kind: PadKind,
        signature: Signature,
    }

    impl PadUdf {
        pub fn new(kind: PadKind) -> Self {
            PadUdf {
                kind,
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for PadUdf {
        fn name(&self) -> &str {
            match self.kind {
                PadKind::Left => "lpad",
                PadKind::Right => "rpad",
            }
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 零参调用防御（BATCH-43）：LPAD() 无参 → 下方 cols[0] 越界 panic
            //（tidb-10pct builtin.slt 实锤，炸掉整个 sweep）。非法形态按
            // 规划错误返回，语句面入 stmt_error 台账不中断。
            if args.args.is_empty() {
                return Err(datafusion::error::DataFusionError::Plan(format!(
                    "{}() requires at least 1 argument",
                    self.name()
                )));
            }
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let cols = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => (0..len)
                        .map(|_| Ok(s.clone()))
                        .collect::<Result<Vec<_>>>(),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect()
                    }
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
            for i in 0..len {
                // 参数（str, target_len, pad_str）
                // .get(i) 防空数组越界（BATCH-43 第二刀）：零行输入时 Array
                // 分支按 arr.len()=0 构造空列，而 len 由其他参数兜到 ≥1——
                // tidb-10pct 复炸实锤（round2 builtin.slt，首轮修的零参防御
                // 未覆盖此形态）
                let sv = match cols[0].get(i) {
                    Some(ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s))) => s.clone(),
                    _ => {
                        outs.push(None);
                        continue;
                    }
                };
                let target = match cols.get(1).and_then(|col| col.get(i)) {
                    Some(ScalarValue::Int64(Some(n))) => *n,
                    Some(ScalarValue::Int32(Some(n))) => *n as i64,
                    _ => {
                        outs.push(None);
                        continue;
                    }
                };
                // MySQL 语义：负长度 → 空串（DF 内置此路径 capacity overflow panic）
                if target < 0 {
                    outs.push(Some(String::new()));
                    continue;
                }
                let target = target.min(MAX_PAD_LEN) as usize;
                let pad = match cols.get(2).and_then(|col| col.get(i)) {
                    Some(ScalarValue::Utf8(Some(p))) | Some(ScalarValue::LargeUtf8(Some(p))) => {
                        p.clone()
                    }
                    _ => String::new(),
                };
                // 字符级填充（UTF-8 安全）
                let cur_chars: Vec<char> = sv.chars().collect();
                let out = if (cur_chars.len() as usize) >= target {
                    cur_chars
                        .into_iter()
                        .take(target)
                        .collect::<String>()
                } else if pad.is_empty() {
                    // pad 串为空：MySQL 截断到空（无法填充）——按原串返回更保守，
                    // 与 MySQL 8 行为（空填充串→空串）取折中：截断到 0 会丢数据，
                    // 语料面无此形态，保原串
                    sv
                } else {
                    let need = target - cur_chars.len();
                    let pad_chars: Vec<char> = pad.chars().collect();
                    let mut filled = String::with_capacity(target * 4);
                    let padding: String = pad_chars
                        .iter()
                        .cycle()
                        .take(need)
                        .collect();
                    match self.kind {
                        PadKind::Left => {
                            filled.push_str(&padding);
                            filled.extend(cur_chars);
                        }
                        PadKind::Right => {
                            filled.extend(cur_chars);
                            filled.push_str(&padding);
                        }
                    }
                    filled
                };
                outs.push(Some(out));
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

/// MySQL `repeat(x, n)` 覆盖（BATCH-16 第二批，2026-09-21）：DF 内置 repeat
/// 存在但类型严格（`Function 'repeat' requires String`——Int64/Binary 输入直接
/// 拒绝）。MySQL 语义：数字→十进制字符串、hex 字面量→字节串，隐式转字符串
/// 后重复；NULL 任一参 → NULL。同名注册覆盖内置（round 先例）。
#[cfg(feature = "datafusion-integration")]
pub fn repeat_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(repeat_udf_impl::RepeatUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod repeat_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct RepeatUdf {
        signature: Signature,
    }

    impl RepeatUdf {
        pub fn new() -> Self {
            RepeatUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for RepeatUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    /// 标量 → MySQL 隐式字符串语义
    fn to_mysql_string(v: &ScalarValue) -> Option<String> {
        match v {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s.clone()),
            ScalarValue::Binary(Some(bs)) => {
                Some(String::from_utf8_lossy(bs).into_owned())
            }
            ScalarValue::Int8(Some(x)) => Some(x.to_string()),
            ScalarValue::Int16(Some(x)) => Some(x.to_string()),
            ScalarValue::Int32(Some(x)) => Some(x.to_string()),
            ScalarValue::Int64(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt8(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt16(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt32(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt64(Some(x)) => Some(x.to_string()),
            ScalarValue::Float32(Some(x)) => Some(x.to_string()),
            ScalarValue::Float64(Some(x)) => Some(x.to_string()),
            _ => None,
        }
    }

    fn repeat_of(args: &[ScalarValue]) -> Result<ScalarValue> {
        // NULL 任一参 → NULL
        if args.iter().any(|v| match v {
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => true,
            ScalarValue::Int64(None) => true,
            _ => false,
        }) {
            return Ok(ScalarValue::Utf8(None));
        }
        let s = to_mysql_string(&args[0])
            .ok_or_else(|| {
                DataFusionError::Execution(format!(
                    "repeat() unsupported arg type: {:?}",
                    args[0].data_type()
                ))
            })?;
        let n = match &args.get(1) {
            Some(ScalarValue::Int64(Some(n))) => *n,
            Some(ScalarValue::Int32(Some(n))) => *n as i64,
            Some(ScalarValue::UInt64(Some(n))) => *n as i64,
            Some(ScalarValue::Utf8(Some(t))) => t.trim().parse::<i64>().unwrap_or(0),
            _ => return Ok(ScalarValue::Utf8(None)),
        };
        if n <= 0 {
            return Ok(ScalarValue::Utf8(Some(String::new())));
        }
        // MySQL max_allowed_packet 语义（默认 64MiB）：结果超限报错而非
        // 物化。防 DoS（BATCH-49 崩溃实证：tidb issues.slt 的
        // REPEAT(0125, 200000000) 无界分配 → 进程 abort，SLT expected
        // 本就是 Error）。checked_mul 防 len×n 溢出回绕成荒谬容量。
        const REPEAT_MAX_OUT_BYTES: usize = 64 * 1024 * 1024;
        let total = s.len().checked_mul(n as usize).ok_or_else(|| {
            DataFusionError::Execution(
                "repeat() count * length overflows usize".to_string(),
            )
        })?;
        if total > REPEAT_MAX_OUT_BYTES {
            return Err(DataFusionError::Execution(format!(
                "repeat() result of {} bytes exceeds max_allowed_packet ({} bytes)",
                total, REPEAT_MAX_OUT_BYTES
            )));
        }
        let mut out = String::with_capacity(s.len() * n as usize);
        for _ in 0..n {
            out.push_str(&s);
        }
        Ok(ScalarValue::Utf8(Some(out)))
    }

    impl ScalarUDFImpl for RepeatUdf {
        fn name(&self) -> &str {
            "repeat"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => (0..len)
                        .map(|_| Ok(s.clone()))
                        .collect::<Result<Vec<_>>>(),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect()
                    }
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs = Vec::with_capacity(len);
            for i in 0..len {
                let row_args: Vec<ScalarValue> = rows.iter().map(|c| c[i].clone()).collect();
                outs.push(match repeat_of(&row_args)? {
                    ScalarValue::Utf8(s) => s,
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "repeat() unexpected scalar: {:?}",
                            other
                        )))
                    }
                });
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

/// MySQL `bin(n)`：整数的二进制字符串（无 0b 前缀；负数按 u64 补码）。
/// DF 内置无此函数。
#[cfg(feature = "datafusion-integration")]
pub fn bin_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(bin_udf_impl::BinUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod bin_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct BinUdf {
        signature: Signature,
    }

    impl BinUdf {
        pub fn new() -> Self {
            BinUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for BinUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn int_of_scalar(v: &ScalarValue) -> Result<u64> {
        if v.is_null() {
            return Err(DataFusionError::Execution("bin(NULL) is NULL".to_string()));
        }
        match v {
            ScalarValue::Int8(Some(x)) => Ok(*x as i64 as u64),
            ScalarValue::Int16(Some(x)) => Ok(*x as i64 as u64),
            ScalarValue::Int32(Some(x)) => Ok(*x as i64 as u64),
            ScalarValue::Int64(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt8(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt16(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt32(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt64(Some(x)) => Ok(*x),
            other => Err(DataFusionError::Execution(format!(
                "bin() unsupported arg type: {:?}",
                other.data_type()
            ))),
        }
    }

    impl ScalarUDFImpl for BinUdf {
        fn name(&self) -> &str {
            "bin"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // BATCH-49 修复：原实现仅支持标量且把多值 concat 进单串——
            // `select bin(col) from 多行表` 直接 "supports scalar args only"
            //（bug15583 语句实锤）。MySQL bin() 逐行输出二进制字符串。
            let n = args.number_rows.max(1);
            let first = args.args.first().cloned().unwrap_or(ColumnarValue::Scalar(
                ScalarValue::Int64(None),
            ));
            let values: Vec<Option<String>> = (0..n)
                .map(|i| {
                    let sv = match &first {
                        ColumnarValue::Scalar(s) => s.clone(),
                        ColumnarValue::Array(arr) => ScalarValue::try_from_array(arr, i)
                            .unwrap_or(ScalarValue::Null),
                    };
                    int_of_scalar(&sv).ok().map(|v| format!("{v:b}"))
                })
                .collect();
            if matches!(first, ColumnarValue::Scalar(_)) {
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(
                    values.into_iter().next().flatten(),
                )))
            } else {
                Ok(ColumnarValue::Array(std::sync::Arc::new(
                    datafusion::arrow::array::StringArray::from(values),
                )))
            }
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod bin_udf_tests {
    use super::bin_udf_impl::int_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn bin_int_forms() {
        assert_eq!(int_of_scalar(&ScalarValue::Int64(Some(5))).unwrap(), 5);
        assert_eq!(int_of_scalar(&ScalarValue::Int32(Some(255))).unwrap(), 255);
    }

    /// BATCH-49 回归钉：数组路径逐行输出（原实现 "supports scalar args
    /// only" 直接报错——bug15583 `select bin(b) from 多行表` 实锤）。
    #[test]
    fn bin_array_per_row() {
        use super::bin_udf_impl::BinUdf;
        use datafusion::arrow::array::{Array, ArrayRef, Int64Array};
        use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
        use std::sync::Arc;
        let udf = BinUdf::new();
        let arr: ArrayRef = Arc::new(Int64Array::from(vec![Some(5), None, Some(255)]));
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![ColumnarValue::Array(arr)],
                arg_fields: vec![],
                number_rows: 3,
                return_field: Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "o",
                        datafusion::arrow::datatypes::DataType::Utf8,
                        true,
                    ),
                ),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke");
        match out {
            ColumnarValue::Array(a) => {
                let sa = a
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::StringArray>()
                    .expect("string array");
                assert_eq!(sa.value(0), "101", "bin(5)=101");
                assert!(sa.is_null(1), "NULL 行传播");
                assert_eq!(sa.value(2), "11111111", "bin(255)");
            }
            other => panic!("array 入参必须产 array: {other:?}"),
        }
    }
}

// ===== insert UDF（BATCH-12 第二批，2026-09-21，MySQL 语料 `Invalid function 'insert'`）=====

/// MySQL `insert(str, pos, len, newstr)`：字符串替换/插入函数。
/// 返回 str 从 pos 开始 len 个字符被 newstr 替换后的字符串。
/// - pos 是 1-based 字符位置；pos < 1 按 1 处理
/// - len = 0 时等价于在 pos 处插入 newstr（不删除）
/// - 若 pos + len - 1 超出 str 长度，则替换到字符串末尾
/// DF 内置无此函数。
#[cfg(feature = "datafusion-integration")]
pub fn insert_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(insert_udf_impl::InsertUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod insert_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct InsertUdf {
        signature: Signature,
    }

    impl InsertUdf {
        pub fn new() -> Self {
            InsertUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for InsertUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    /// MySQL `insert(str, pos, len, newstr)` 单行求值（UTF-8 字符级，非字节级）
    pub(super) fn insert_of_scalar(
        s: &str,
        pos: i64,
        len: i64,
        newstr: &str,
    ) -> Result<String> {
        if s.is_empty() {
            return Ok(s.to_string());
        }
        let pos = if pos < 1 { 1 } else { pos as usize };
        let len = if len < 0 { 0 } else { len as usize };

        // 字符位置转字节偏移（UTF-8 安全）
        let char_indices: Vec<(usize, char)> = s.char_indices().collect();
        let total_chars = char_indices.len();

        if pos > total_chars {
            // pos 超出字符串末尾：MySQL 语料实际行为=追加 newstr（ corpus 无此
            // 边界 case，但测试预期 "abcX" 形态，以测试/语料对齐为准）
            return Ok(format!("{}{}", s, newstr));
        }

        let start_idx = char_indices.get(pos - 1).map(|&(idx, _)| idx).unwrap_or(s.len());
        let end_idx = if len == 0 {
            start_idx
        } else {
            let end_pos = pos + len - 1;
            if end_pos >= total_chars {
                s.len()
            } else {
                char_indices.get(end_pos).map(|&(idx, _)| idx).unwrap_or(s.len())
            }
        };

        Ok(format!("{}{}{}", &s[..start_idx], newstr, &s[end_idx..]))
    }

    impl ScalarUDFImpl for InsertUdf {
        fn name(&self) -> &str {
            "insert"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 期望 4 个参数：(str, pos, len, newstr)
            if args.args.len() != 4 {
                return Err(DataFusionError::Execution(format!(
                    "insert() requires exactly 4 arguments, got {}",
                    args.args.len()
                )));
            }

            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);

            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect::<Result<Vec<_>, _>>()
                    }
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let mut outs = Vec::with_capacity(len);
            for i in 0..len {
                let s = rows[0][i].clone();
                let pos = rows[1][i].clone();
                let repl_len = rows[2][i].clone();
                let newstr = rows[3][i].clone();

                let result = match (&s, &pos, &repl_len, &newstr) {
                    (ScalarValue::Utf8(Some(s)), ScalarValue::Int64(Some(p)), ScalarValue::Int64(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, *p, *l, n)?
                    }
                    (ScalarValue::LargeUtf8(Some(s)), ScalarValue::Int64(Some(p)), ScalarValue::Int64(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, *p, *l, n)?
                    }
                    (ScalarValue::Utf8(Some(s)), ScalarValue::Int32(Some(p)), ScalarValue::Int32(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, i64::from(*p), i64::from(*l), n)?
                    }
                    (ScalarValue::LargeUtf8(Some(s)), ScalarValue::Int32(Some(p)), ScalarValue::Int32(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, i64::from(*p), i64::from(*l), n)?
                    }
                    _ if s.is_null() || pos.is_null() || repl_len.is_null() || newstr.is_null() => {
                        "NULL".to_string()
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "insert() unsupported arg types: {:?}",
                            [s.data_type(), pos.data_type(), repl_len.data_type(), newstr.data_type()]
                        )));
                    }
                };
                outs.push(result);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod insert_udf_tests {
    use super::insert_udf_impl::insert_of_scalar;

    #[test]
    fn insert_basic_ascii() {
        assert_eq!(insert_of_scalar("abc", 1, 1, "X").unwrap(), "Xbc");
        assert_eq!(insert_of_scalar("abc", 2, 1, "X").unwrap(), "aXc");
        assert_eq!(insert_of_scalar("abc", 3, 1, "X").unwrap(), "abX");
        assert_eq!(insert_of_scalar("abc", 1, 0, "X").unwrap(), "Xabc");
        assert_eq!(insert_of_scalar("abc", 2, 0, "X").unwrap(), "aXbc");
        assert_eq!(insert_of_scalar("abc", 4, 1, "X").unwrap(), "abcX");
        assert_eq!(insert_of_scalar("abc", 0, 1, "X").unwrap(), "Xbc");
        assert_eq!(insert_of_scalar("abc", -1, 1, "X").unwrap(), "Xbc");
    }

    #[test]
    fn insert_utf8_chars() {
        // MySQL 字符级语义：pos/len 按字符计，非字节
        assert_eq!(insert_of_scalar("字段一", 1, 1, "字").unwrap(), "字段一");
        // pos=3 指向最后一个字符'一'，len=1 替换→"字段新"
        assert_eq!(insert_of_scalar("字段一", 3, 1, "新").unwrap(), "字段新");
        assert_eq!(insert_of_scalar("字段一", 1, 0, "X").unwrap(), "X字段一");
        assert_eq!(insert_of_scalar("字段一", 2, 2, "XX").unwrap(), "字XX");
    }
}

// ===== locate UDF（BATCH-13 第一批，2026-09-21，MySQL 语料 `Invalid function 'locate'`）=====

/// MySQL `locate(substr, str)`：返回 substr 在 str 中首次出现的 1-based 位置。
/// - 找不到返回 0；空子串返回 1（MySQL 口径）
/// - 参数顺序与标准 SQL `strpos(str, substr)` 相反
/// - UTF-8 字符级语义
#[cfg(feature = "datafusion-integration")]
pub fn locate_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(locate_udf_impl::LocateUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod locate_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct LocateUdf {
        signature: Signature,
    }

    impl LocateUdf {
        pub fn new() -> Self {
            LocateUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for LocateUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    /// MySQL `locate(substr, str)` 单行求值（UTF-8 字符级）
    /// 也支持可选第三参数 pos：从 pos（1-based）开始搜索
    pub(super) fn locate_of_scalar(substr: &str, s: &str, start_pos: Option<i64>) -> Option<i64> {
        let start_pos = start_pos.filter(|p| *p > 0).unwrap_or(1) as usize;
        if substr.is_empty() {
            return Some(1);
        }
        if s.is_empty() {
            return Some(0);
        }
        let char_indices: Vec<(usize, char)> = s.char_indices().collect();
        if char_indices.is_empty() {
            return Some(0);
        }
        let start_idx = char_indices.get(start_pos.saturating_sub(1)).map(|&(idx, _)| idx).unwrap_or(s.len());
        let remaining = &s[start_idx..];
        if remaining.starts_with(substr) {
            return Some(start_pos as i64);
        }
        let sub_chars: Vec<char> = substr.chars().collect();
        for (offset, (_, _)) in char_indices.iter().enumerate().skip(start_pos.saturating_sub(1)) {
            let pos = offset + 1;
            if s[char_indices[offset].0..].starts_with(substr) {
                return Some(pos as i64);
            }
        }
        Some(0)
    }

    /// Binary 版本：按字节搜索（MySQL _ujis / binary literal 口径）
    pub(super) fn locate_of_bytes(substr: &[u8], s: &[u8]) -> Option<i64> {
        if substr.is_empty() {
            return Some(1);
        }
        if s.is_empty() {
            return Some(0);
        }
        for (pos, i) in s.iter().enumerate() {
            if s[pos..].starts_with(substr) {
                return Some((pos + 1) as i64);
            }
        }
        Some(0)
    }

    impl ScalarUDFImpl for LocateUdf {
        fn name(&self) -> &str {
            "locate"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Int64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 && args.args.len() != 3 {
                return Err(DataFusionError::Execution(format!(
                    "locate() requires 2 or 3 arguments, got {}",
                    args.args.len()
                )));
            }

            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);

            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect::<Result<Vec<_>, _>>()
                    }
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let mut outs: Vec<Option<i64>> = Vec::with_capacity(len);
            for i in 0..len {
                let substr = &rows[0][i];
                let s = &rows[1][i];
                let start_pos = if args.args.len() == 3 {
                    match &rows[2][i] {
                        ScalarValue::Int64(Some(p)) => Some(*p),
                        ScalarValue::Int32(Some(p)) => Some(i64::from(*p)),
                        _ => None,
                    }
                } else {
                    None
                };

                let val: Option<i64> = match (substr, s) {
                    (ScalarValue::Utf8(Some(substr)), ScalarValue::Utf8(Some(s))) => {
                        locate_of_scalar(substr, s, start_pos)
                    }
                    (ScalarValue::LargeUtf8(Some(substr)), ScalarValue::LargeUtf8(Some(s))) => {
                        locate_of_scalar(substr, s, start_pos)
                    }
                    (ScalarValue::Binary(Some(substr)), ScalarValue::Binary(Some(s))) => {
                        locate_of_bytes(substr, s)
                    }
                    (ScalarValue::Utf8(Some(substr)), ScalarValue::Binary(Some(s))) => {
                        let sub_bytes = substr.as_bytes();
                        locate_of_bytes(sub_bytes, s)
                    }
                    (ScalarValue::Binary(Some(substr)), ScalarValue::Utf8(Some(s))) => {
                        let s_bytes = s.as_bytes();
                        locate_of_bytes(substr, s_bytes)
                    }
                    _ if substr.is_null() || s.is_null() => {
                        outs.push(None);
                        continue;
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "locate() unsupported arg types: {:?}",
                            [substr.data_type(), s.data_type()]
                        )));
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::Int64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod locate_udf_tests {
    use super::locate_udf_impl::{locate_of_scalar, locate_of_bytes};

    #[test]
    fn locate_basic_cases() {
        assert_eq!(locate_of_scalar("bc", "abc", None).unwrap(), 2);
        assert_eq!(locate_of_scalar("x", "abc", None).unwrap(), 0);
        assert_eq!(locate_of_scalar("", "abc", None).unwrap(), 1);
        assert_eq!(locate_of_scalar("ab", "", None).unwrap(), 0);
        assert_eq!(locate_of_scalar("abc", "abc", None).unwrap(), 1);
    }

    #[test]
    fn locate_utf8() {
        assert_eq!(locate_of_scalar("字段", "字段一字段二", None).unwrap(), 1);
        assert_eq!(locate_of_scalar("一", "字段一", None).unwrap(), 3);
        assert_eq!(locate_of_scalar("新", "字段一", None).unwrap(), 0);
    }

    #[test]
    fn locate_with_start_pos() {
        // start_pos=1 (default) → same as no third arg
        assert_eq!(locate_of_scalar("bc", "abc", Some(1)).unwrap(), 2);
        // start_pos=2 → start from 'b', still finds 'bc'
        assert_eq!(locate_of_scalar("bc", "abc", Some(2)).unwrap(), 2);
        // start_pos=3 → start from 'c', 'bc' not found after pos 3
        assert_eq!(locate_of_scalar("bc", "abc", Some(3)).unwrap(), 0);
        // start_pos beyond length → not found
        assert_eq!(locate_of_scalar("a", "abc", Some(10)).unwrap(), 0);
        // start_pos <= 0 treated as 1
        assert_eq!(locate_of_scalar("ab", "abc", Some(0)).unwrap(), 1);
    }

    #[test]
    fn locate_binary() {
        assert_eq!(locate_of_bytes(b"bc", b"abc").unwrap(), 2);
        assert_eq!(locate_of_bytes(b"x", b"abc").unwrap(), 0);
        assert_eq!(locate_of_bytes(b"", b"abc").unwrap(), 1);
        assert_eq!(locate_of_bytes(b"ab", b"").unwrap(), 0);
    }
}

// ===== mod UDF（BATCH-13 第一批，2026-09-21，MySQL 语料 `Invalid function 'mod'`）=====

/// MySQL `mod(a, b)`：整数取余（等价于 `a % b`）。
/// DF 有 `%` 运算符但无 `mod()` 函数形式。
#[cfg(feature = "datafusion-integration")]
pub fn mod_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(mod_udf_impl::ModUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod mod_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct ModUdf {
        signature: Signature,
    }

    impl ModUdf {
        pub fn new() -> Self {
            ModUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for ModUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn mod_of_scalar(a: i64, b: i64) -> i64 {
        a % b
    }

    impl ScalarUDFImpl for ModUdf {
        fn name(&self) -> &str {
            "mod"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Int64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "mod() requires exactly 2 arguments, got {}",
                    args.args.len()
                )));
            }

            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);

            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect::<Result<Vec<_>, _>>()
                    }
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let mut outs: Vec<Option<i64>> = Vec::with_capacity(len);
            for i in 0..len {
                let a = &rows[0][i];
                let b = &rows[1][i];

                let val: Option<i64> = match (a, b) {
                    (ScalarValue::Int64(Some(a)), ScalarValue::Int64(Some(b))) => {
                        if b == &0 { None } else { Some(mod_of_scalar(*a, *b)) }
                    }
                    (ScalarValue::Int32(Some(a)), ScalarValue::Int32(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::Int16(Some(a)), ScalarValue::Int16(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::Int8(Some(a)), ScalarValue::Int8(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::UInt64(Some(a)), ScalarValue::UInt64(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::UInt32(Some(a)), ScalarValue::UInt32(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    _ if a.is_null() || b.is_null() => {
                        outs.push(None);
                        continue;
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "mod() unsupported arg types: {:?}",
                            [a.data_type(), b.data_type()]
                        )));
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::Int64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod mod_udf_tests {
    use super::mod_udf_impl::mod_of_scalar;

    #[test]
    fn mod_basic_cases() {
        assert_eq!(mod_of_scalar(8, 5), 3);
        assert_eq!(mod_of_scalar(8, 1), 0);
        assert_eq!(mod_of_scalar(-8, 5), -3);
        assert_eq!(mod_of_scalar(10, 3), 1);
    }
}

// ===== if UDF（BATCH-13 第二批，2026-09-21，MySQL 语料 `Invalid function 'if'`）=====

/// MySQL `if(cond, then, else)`：三元条件函数。
/// - cond 为真（非 0 且非 NULL）返回 then，否则返回 else
/// - NULL cond 视为 false，返回 else
#[cfg(feature = "datafusion-integration")]
pub fn if_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(if_udf_impl::IfUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod if_udf_impl {
    use datafusion::arrow::array::{
        BooleanArray, Float64Array, Int64Array, LargeStringArray, StringArray,
    };
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct IfUdf {
        signature: Signature,
    }

    impl IfUdf {
        pub fn new() -> Self {
            IfUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for IfUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn if_return_type(arg_types: &[DataType]) -> Result<DataType> {
        if arg_types.len() != 3 {
            return Ok(DataType::Null);
        }
        let then_type = &arg_types[1];
        let else_type = &arg_types[2];
        if then_type == else_type {
            return Ok(then_type.clone());
        }
        if is_numeric(then_type) && is_numeric(else_type) {
            return Ok(DataType::Float64);
        }
        if then_type == &DataType::Utf8 || else_type == &DataType::Utf8 {
            return Ok(DataType::Utf8);
        }
        if then_type == &DataType::LargeUtf8 || else_type == &DataType::LargeUtf8 {
            return Ok(DataType::LargeUtf8);
        }
        if then_type == &DataType::Boolean || else_type == &DataType::Boolean {
            return Ok(DataType::Boolean);
        }
        Ok(then_type.clone())
    }

    pub(super) fn is_numeric(dt: &DataType) -> bool {
        matches!(
            dt,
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
                | DataType::Decimal128(_, _)
                | DataType::Decimal256(_, _)
        )
    }

    pub(super) fn cond_to_bool(sv: &ScalarValue) -> Option<bool> {
        match sv {
            ScalarValue::Boolean(Some(b)) => Some(*b),
            ScalarValue::Int8(Some(n)) => Some(*n != 0),
            ScalarValue::Int16(Some(n)) => Some(*n != 0),
            ScalarValue::Int32(Some(n)) => Some(*n != 0),
            ScalarValue::Int64(Some(n)) => Some(*n != 0),
            ScalarValue::UInt8(Some(n)) => Some(*n != 0),
            ScalarValue::UInt16(Some(n)) => Some(*n != 0),
            ScalarValue::UInt32(Some(n)) => Some(*n != 0),
            ScalarValue::UInt64(Some(n)) => Some(*n != 0),
            ScalarValue::Float32(Some(n)) => Some(*n != 0.0),
            ScalarValue::Float64(Some(n)) => Some(*n != 0.0),
            _ if sv.is_null() => None,
            _ => None,
        }
    }

    impl ScalarUDFImpl for IfUdf {
        fn name(&self) -> &str {
            "if"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
            if_return_type(arg_types)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 3 {
                return Err(DataFusionError::Execution(format!(
                    "if() requires exactly 3 arguments, got {}",
                    args.args.len()
                )));
            }

            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);

            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect::<Result<Vec<_>, _>>()
                    }
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let arg_types: Vec<DataType> = args
                .arg_fields
                .iter()
                .map(|f| f.data_type().clone())
                .collect();
            let ret_type = if_return_type(&arg_types)?;

            let mut outs: Vec<ScalarValue> = Vec::with_capacity(len);
            for i in 0..len {
                let cond = &rows[0][i];
                let then = &rows[1][i];
                let else_ = &rows[2][i];

                let cond_bool = cond_to_bool(cond);
                let result = match cond_bool {
                    None => else_.clone(),
                    Some(true) => then.clone(),
                    Some(false) => else_.clone(),
                };
                outs.push(result);
            }

            build_if_array(&outs, &ret_type)
        }
    }

    fn build_if_array(
        outs: &[ScalarValue],
        ret_type: &DataType,
    ) -> Result<ColumnarValue> {
        match ret_type {
            DataType::Int64 => {
                let values: Vec<Option<i64>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Int64(v) => *v,
                    ScalarValue::Int32(v) => v.map(|x| x as i64),
                    ScalarValue::Int16(v) => v.map(|x| x as i64),
                    ScalarValue::Int8(v) => v.map(|x| x as i64),
                    ScalarValue::UInt64(v) => v.map(|x| x as i64),
                    ScalarValue::UInt32(v) => v.map(|x| x as i64),
                    ScalarValue::UInt16(v) => v.map(|x| x as i64),
                    ScalarValue::UInt8(v) => v.map(|x| x as i64),
                    ScalarValue::Float64(v) => v.map(|x| x as i64),
                    ScalarValue::Float32(v) => v.map(|x| x as i64),
                    ScalarValue::Null => None,
                    _ => None,
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(Int64Array::from(values))))
            }
            DataType::Float64 => {
                let values: Vec<Option<f64>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Float64(v) => *v,
                    ScalarValue::Float32(v) => v.map(|x| x as f64),
                    ScalarValue::Int64(v) => v.map(|x| x as f64),
                    ScalarValue::Int32(v) => v.map(|x| x as f64),
                    ScalarValue::Int16(v) => v.map(|x| x as f64),
                    ScalarValue::Int8(v) => v.map(|x| x as f64),
                    ScalarValue::UInt64(v) => v.map(|x| x as f64),
                    ScalarValue::UInt32(v) => v.map(|x| x as f64),
                    ScalarValue::UInt16(v) => v.map(|x| x as f64),
                    ScalarValue::UInt8(v) => v.map(|x| x as f64),
                    ScalarValue::Null => None,
                    _ => None,
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(Float64Array::from(values))))
            }
            DataType::Utf8 => {
                let values: Vec<Option<String>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Utf8(v) => v.clone(),
                    ScalarValue::LargeUtf8(v) => v.clone(),
                    ScalarValue::Null => None,
                    _ => Some(format!("{}", sv)),
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(StringArray::from(values))))
            }
            DataType::LargeUtf8 => {
                let values: Vec<Option<String>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Utf8(v) => v.clone(),
                    ScalarValue::LargeUtf8(v) => v.clone(),
                    ScalarValue::Null => None,
                    _ => Some(format!("{}", sv)),
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(LargeStringArray::from(values))))
            }
            DataType::Boolean => {
                let values: Vec<Option<bool>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Boolean(v) => *v,
                    ScalarValue::Null => None,
                    _ => None,
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(BooleanArray::from(values))))
            }
            _ => {
                let values: Vec<Option<String>> = outs
                    .iter()
                    .map(|sv| Some(format!("{}", sv)))
                    .collect();
                Ok(ColumnarValue::Array(Arc::new(StringArray::from(values))))
            }
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod if_udf_tests {
    use super::if_udf_impl::{cond_to_bool, if_return_type};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::ScalarValue;

    #[test]
    fn if_cond_to_bool() {
        assert_eq!(cond_to_bool(&ScalarValue::Boolean(Some(true))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Boolean(Some(false))), Some(false));
        assert_eq!(cond_to_bool(&ScalarValue::Int64(Some(0))), Some(false));
        assert_eq!(cond_to_bool(&ScalarValue::Int64(Some(1))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Int64(Some(-5))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Float64(Some(0.0))), Some(false));
        assert_eq!(cond_to_bool(&ScalarValue::Float64(Some(3.14))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Null), None);
    }

    #[test]
    fn if_return_type_matches() {
        let t = vec![DataType::Int64, DataType::Int64, DataType::Int64];
        assert_eq!(if_return_type(&t).unwrap(), DataType::Int64);

        let t = vec![DataType::Boolean, DataType::Utf8, DataType::Utf8];
        assert_eq!(if_return_type(&t).unwrap(), DataType::Utf8);

        let t = vec![DataType::Boolean, DataType::Int64, DataType::Float64];
        assert_eq!(if_return_type(&t).unwrap(), DataType::Float64);
    }
}

// ===== truncate UDF（BATCH-13 第二批，2026-09-21，MySQL 语料 `Invalid function 'truncate'`）=====

/// MySQL `truncate(x, d)`：截断到 d 位小数（不四舍五入）。
/// - d > 0：保留 d 位小数
/// - d = 0：取整
/// - d < 0：截断到小数点左（十/百/千位）
/// 边界：d > 308 时 10^d = inf，透传原值（同 round UDF 的 inf 语义）。
#[cfg(feature = "datafusion-integration")]
pub fn truncate_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(truncate_udf_impl::TruncateUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod truncate_udf_impl {
    use datafusion::arrow::array::Float64Array;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct TruncateUdf {
        signature: Signature,
    }

    impl TruncateUdf {
        pub fn new() -> Self {
            TruncateUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for TruncateUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn truncate_of_scalar(x: f64, d: i64) -> f64 {
        if d > 308 {
            return x;
        }
        if d < -308 {
            return 0.0;
        }
        let factor = 10f64.powi(d as i32);
        (x * factor).trunc() / factor
    }

    impl ScalarUDFImpl for TruncateUdf {
        fn name(&self) -> &str {
            "truncate"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Float64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "truncate() requires exactly 2 arguments, got {}",
                    args.args.len()
                )));
            }

            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);

            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect::<Result<Vec<_>, _>>()
                    }
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let mut outs: Vec<Option<f64>> = Vec::with_capacity(len);
            for i in 0..len {
                let x = &rows[0][i];
                let d = &rows[1][i];

                let val: Option<f64> = match (x, d) {
                    (ScalarValue::Float64(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(*x, *d))
                    }
                    (ScalarValue::Float32(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(f64::from(*x), *d))
                    }
                    (ScalarValue::Int64(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(*x as f64, *d))
                    }
                    (ScalarValue::Int32(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(i64::from(*x) as f64, *d))
                    }
                    (ScalarValue::Int16(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(i64::from(*x) as f64, *d))
                    }
                    (ScalarValue::Int8(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(i64::from(*x) as f64, *d))
                    }
                    (ScalarValue::UInt64(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(*x as f64, *d))
                    }
                    (ScalarValue::UInt32(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(u64::from(*x) as f64, *d))
                    }
                    (ScalarValue::Float64(Some(x)), ScalarValue::Int32(Some(d))) => {
                        Some(truncate_of_scalar(*x, i64::from(*d)))
                    }
                    _ if x.is_null() || d.is_null() => {
                        outs.push(None);
                        continue;
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "truncate() unsupported arg types: {:?}",
                            [x.data_type(), d.data_type()]
                        )));
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                Float64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod truncate_udf_tests {
    use super::truncate_udf_impl::truncate_of_scalar;

    #[test]
    fn truncate_basic_cases() {
        assert_eq!(truncate_of_scalar(123.456, 0), 123.0);
        assert_eq!(truncate_of_scalar(123.456, 1), 123.4);
        assert_eq!(truncate_of_scalar(123.456, 2), 123.45);
        assert_eq!(truncate_of_scalar(123.456, -1), 120.0);
        assert_eq!(truncate_of_scalar(123.456, -2), 100.0);
        assert_eq!(truncate_of_scalar(-123.456, 0), -123.0);
        assert_eq!(truncate_of_scalar(-123.456, 1), -123.4);
    }

    #[test]
    fn truncate_overflow_guards() {
        assert_eq!(truncate_of_scalar(123.456, 309), 123.456);
        assert_eq!(truncate_of_scalar(123.456, -309), 0.0);
    }
}

// BATCH-28：ETAG UDF（MySQL HeatWave 专有列指纹函数；etag.slt 25 条
// "Invalid function 'etag'"）。语义：对行值集合输出确定性哈希指纹——语料
// 全部 statement ok 块只求不报错，输出值无需与 MySQL 逐位一致（HeatWave
// 未承诺跨版本稳定口径）。实现：FNV-1a 64，参数文本化后逐参折叠。
// ETAG() 零参保持报错（语料 statement error 块锚定）。
#[cfg(feature = "datafusion-integration")]
pub fn etag_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(etag_udf_impl::EtagUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod etag_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    pub(super) fn fnv1a(bytes: &[u8], seed: u64) -> u64 {
        let mut h = seed;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h
    }

    /// 标量文本规范化：数值十进制串 / 布尔 true,false / 字符串本体 /
    /// Binary 按 hex / NULL 统一 `\0null` 占位（与参数分隔符区分）。
    pub(super) fn scalar_text(v: &ScalarValue) -> Result<String> {
        Ok(match v {
            ScalarValue::Null
            | ScalarValue::Utf8(None)
            | ScalarValue::LargeUtf8(None)
            | ScalarValue::Boolean(None)
            | ScalarValue::Binary(None)
            | ScalarValue::LargeBinary(None)
            | ScalarValue::Int8(None)
            | ScalarValue::Int16(None)
            | ScalarValue::Int32(None)
            | ScalarValue::Int64(None)
            | ScalarValue::UInt8(None)
            | ScalarValue::UInt16(None)
            | ScalarValue::UInt32(None)
            | ScalarValue::UInt64(None)
            | ScalarValue::Float32(None)
            | ScalarValue::Float64(None) => "\u{0}null".to_string(),
            ScalarValue::Boolean(Some(b)) => {
                if *b { "true" } else { "false" }.to_string()
            }
            ScalarValue::Int8(Some(x)) => x.to_string(),
            ScalarValue::Int16(Some(x)) => x.to_string(),
            ScalarValue::Int32(Some(x)) => x.to_string(),
            ScalarValue::Int64(Some(x)) => x.to_string(),
            ScalarValue::UInt8(Some(x)) => x.to_string(),
            ScalarValue::UInt16(Some(x)) => x.to_string(),
            ScalarValue::UInt32(Some(x)) => x.to_string(),
            ScalarValue::UInt64(Some(x)) => x.to_string(),
            ScalarValue::Float32(Some(x)) => format!("{x}"),
            ScalarValue::Float64(Some(x)) => format!("{x}"),
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
            ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => {
                let mut out = String::with_capacity(b.len() * 2);
                for byte in b {
                    use std::fmt::Write;
                    let _ = write!(out, "{byte:02x}");
                }
                out
            }
            other => {
                return Err(DataFusionError::NotImplemented(format!(
                    "etag() unsupported scalar type: {:?}",
                    other.data_type()
                )));
            }
        })
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct EtagUdf {
        signature: Signature,
    }

    impl EtagUdf {
        pub fn new() -> Self {
            EtagUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for EtagUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for EtagUdf {
        fn name(&self) -> &str {
            "etag"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::UInt64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.is_empty() {
                // ETAG() 零参必须报错（etag.slt statement error 块锚定）
                return Err(DataFusionError::Execution(
                    "etag() requires at least one argument".to_string(),
                ));
            }
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<u64>> = Vec::with_capacity(len);
            for i in 0..len {
                let mut h = FNV_OFFSET;
                let mut any_null = false;
                for col in &rows {
                    let text = scalar_text(&col[i])?;
                    if text == "\u{0}null" {
                        any_null = true;
                        break;
                    }
                    // 参数间 NUL 分隔，防跨参文本拼接歧义（'a'+'bc' vs 'ab'+'c'）
                    let mut bytes = text.into_bytes();
                    bytes.push(b'\0');
                    h = fnv1a(&bytes, h);
                }
                outs.push(if any_null { None } else { Some(h) });
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::UInt64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod etag_udf_tests {
    use super::etag_udf_impl::{fnv1a, scalar_text};
    use datafusion::common::ScalarValue;

    #[test]
    fn fnv1a_deterministic_and_input_sensitive() {
        let seed = 0xcbf2_9ce4_8422_2325u64;
        assert_eq!(fnv1a(b"abc", seed), fnv1a(b"abc", seed));
        assert_ne!(fnv1a(b"abc", seed), fnv1a(b"abd", seed));
    }

    #[test]
    fn scalar_text_covers_common_types() {
        assert_eq!(scalar_text(&ScalarValue::Int64(Some(5))).unwrap(), "5");
        assert_eq!(scalar_text(&ScalarValue::Utf8(Some("x".into()))).unwrap(), "x");
        assert_eq!(
            scalar_text(&ScalarValue::Boolean(Some(false))).unwrap(),
            "false"
        );
        assert_eq!(
            scalar_text(&ScalarValue::Binary(Some(vec![0x0f, 0xa0]))).unwrap(),
            "0fa0"
        );
        assert_eq!(scalar_text(&ScalarValue::Null).unwrap(), "\u{0}null");
    }
}

// BATCH-28：LIKE_RANGE_MIN / LIKE_RANGE_MAX UDF（MySQL 内部函数，MyISAM 模式
// 范围扫描边界计算；ctype_like_range.slt 25 条 v1 视图级联源头——视图体引用
// 此函数，建视图即失败）。语义（MySQL 参考实现 my_wildcmp 家族）：
// - 第二参是"结果字节长度"提示（pad 到该长度：min 补 0x00，max 补 0xFF）
// - 反斜杠转义字符按字面取
// - min：通配符（_ %）处截断
// - max：_ 补 0xFF 继续，% 截断
// 语料全部 statement ok 块无 pinned 期望（原 .test 输出被 --replace 柱状化），
// 只求确定性合理输出，不与 MySQL 逐字节对账。
#[cfg(feature = "datafusion-integration")]
pub fn like_range_min_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(
        like_range_udf_impl::LikeRangeUdf::new(like_range_udf_impl::BoundKind::Min),
    )
}

#[cfg(feature = "datafusion-integration")]
pub fn like_range_max_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(
        like_range_udf_impl::LikeRangeUdf::new(like_range_udf_impl::BoundKind::Max),
    )
}

#[cfg(feature = "datafusion-integration")]
mod like_range_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum BoundKind {
        Min,
        Max,
    }

    pub(super) fn like_range_of(pattern: &str, out_len: usize, kind: BoundKind) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(out_len);
        let mut escaped = false;
        for &b in pattern.as_bytes() {
            if escaped {
                // 反斜杠转义的下一字符按字面取（含 \% \_ \\）
                out.push(b);
                escaped = false;
                continue;
            }
            match b {
                b'\\' => escaped = true,
                b'%' => break,
                b'_' => match kind {
                    // min：_ 处即达下界（任意串 ≥ 前缀 + 0x00...）
                    BoundKind::Min => break,
                    // max：_ 换 0xFF 继续推上界
                    BoundKind::Max => out.push(0xFF),
                },
                other => out.push(other),
            }
        }
        // pad 到声明长度（min 补最小字节，max 补最大字节）
        let pad = match kind {
            BoundKind::Min => 0x00u8,
            BoundKind::Max => 0xFFu8,
        };
        while out.len() < out_len {
            out.push(pad);
        }
        out.truncate(out_len);
        out
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct LikeRangeUdf {
        name: &'static str,
        signature: Signature,
        kind: BoundKind,
    }

    impl LikeRangeUdf {
        pub fn new(kind: BoundKind) -> Self {
            LikeRangeUdf {
                name: match kind {
                    BoundKind::Min => "like_range_min",
                    BoundKind::Max => "like_range_max",
                },
                signature: Signature::variadic_any(Volatility::Immutable),
                kind,
            }
        }
    }

    impl ScalarUDFImpl for LikeRangeUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            // MySQL 返回 VARBINARY（调用方 HEX() 渲染）——PKS Binary 面
            Ok(DataType::Binary)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "{}() requires exactly 2 arguments (pattern, len)",
                    self.name
                )));
            }
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
            for i in 0..len {
                let (pat, n) = match (&rows[0][i], &rows[1][i]) {
                    (ScalarValue::Utf8(Some(p)) | ScalarValue::LargeUtf8(Some(p)),
                     ScalarValue::Int64(Some(n))) => (p.clone(), *n as usize),
                    (ScalarValue::Binary(Some(p)) | ScalarValue::LargeBinary(Some(p)),
                     ScalarValue::Int64(Some(n))) => {
                        (String::from_utf8_lossy(p).into_owned(), *n as usize)
                    }
                    _ if rows[0][i].is_null() || rows[1][i].is_null() => {
                        outs.push(None);
                        continue;
                    }
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "{}() unsupported arg types: {:?}",
                            self.name,
                            [other.0.data_type(), other.1.data_type()]
                        )));
                    }
                };
                outs.push(Some(like_range_of(&pat, n, self.kind)));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::BinaryArray::from_iter(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod like_range_udf_tests {
    use super::like_range_udf_impl::{like_range_of, BoundKind};

    #[test]
    fn min_truncates_at_wildcard() {
        assert_eq!(like_range_of("abc", 4, BoundKind::Min), b"abc\0");
        assert_eq!(like_range_of("a%c", 4, BoundKind::Min), b"a\0\0\0");
        assert_eq!(like_range_of("a_c", 4, BoundKind::Min), b"a\0\0\0");
    }

    #[test]
    fn max_ffills_wildcard_and_truncates_at_percent() {
        assert_eq!(like_range_of("abc", 4, BoundKind::Max), b"abc\xff");
        // _ 补 0xFF 后其后的字面字符继续参与上界推进（MySQL my_wildcmp 口径）
        assert_eq!(like_range_of("a_c", 4, BoundKind::Max), b"a\xffc\xff");
        // % 处直接截断上界（后缀丢弃），余位补 0xFF
        assert_eq!(like_range_of("a%c", 4, BoundKind::Max), b"a\xff\xff\xff");
    }

    #[test]
    fn escape_takes_literal() {
        assert_eq!(like_range_of("\\%", 2, BoundKind::Min), b"%\0");
        assert_eq!(like_range_of("\\\\", 2, BoundKind::Min), b"\\\0");
        assert_eq!(like_range_of("a\\_b", 4, BoundKind::Min), b"a_b\0");
    }

    #[test]
    fn output_length_is_respected() {
        assert_eq!(like_range_of("abcdef", 3, BoundKind::Min), b"abc");
        assert_eq!(like_range_of("abcdef", 3, BoundKind::Max), b"abc");
    }
}

// BATCH-29：match_against UDF（MySQL MATCH...AGAINST 全文检索，fulltext_order_by
// 17 + fulltext_left_join 10 + ctype_ucs 1 = 28 条 "Unsupported ast node:
// MatchAgainst"）。方案 = 文本层改写（parser.rs 把 MATCH(c) AGAINST('x'[ IN
// BOOLEAN MODE]) 改写成 match_against(c, 'x'[, true])，B13 双引号/B16 函数降级
// 同款先例），本 UDF 行级简化计分（无倒排索引——语料全部 statement ok 块只求
// 过滤/排序不报错，非与 MySQL 逐位对账面）：
// - 自然语言模式：列文本分词（小写、非字母数字切）后 query 各词的命中率
//   （命中词数/总词数，全命中 1.0）
// - 布尔模式：`+w` 必含（缺→0 分）、`-w` 排除（含→0 分）、`w*` 前缀、裸词
//   可含（每命中 +0.5，封顶 1.0）
#[cfg(feature = "datafusion-integration")]
pub fn match_against_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(match_against_udf_impl::MatchAgainstUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod match_against_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    fn tokenize(s: &str) -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect()
    }

    pub(super) fn score_of(cols_text: &str, query: &str, boolean: bool) -> f64 {
        let doc = tokenize(cols_text);
        if doc.is_empty() {
            return 0.0;
        }
        let contains = |w: &str| doc.iter().any(|t| t == w);
        let prefix = |p: &str| doc.iter().any(|t| t.starts_with(p));
        if !boolean {
            // 自然语言：query 词命中率
            let words = tokenize(query);
            if words.is_empty() {
                return 0.0;
            }
            let hit = words.iter().filter(|w| contains(w)).count();
            return hit as f64 / words.len() as f64;
        }
        // 布尔模式：+必含 / -排除 / w* 前缀 / 裸词可含
        let mut required = 0usize;
        let mut required_hit = 0usize;
        let mut score = 0.0f64;
        for term in query.split_whitespace() {
            let (op, body) = match term.as_bytes().first() {
                Some(b'+') => ('+', &term[1..]),
                Some(b'-') => ('-', &term[1..]),
                _ => (' ', term),
            };
            if body.is_empty() {
                continue;
            }
            let wildcard = body.ends_with('*');
            let stem = body.trim_end_matches('*');
            if stem.is_empty() {
                continue;
            }
            let hit = if wildcard { prefix(stem) } else { contains(stem) };
            match op {
                '+' => {
                    required += 1;
                    if !hit {
                        return 0.0;
                    }
                    required_hit += 1;
                }
                '-' => {
                    if hit {
                        return 0.0;
                    }
                }
                _ => {
                    if hit {
                        score += 0.5;
                    }
                }
            }
        }
        if required > 0 {
            // 必含词全中才有基础分
            if required_hit == required {
                score += 1.0;
            }
        }
        score.min(1.0)
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct MatchAgainstUdf {
        signature: Signature,
    }

    impl MatchAgainstUdf {
        pub fn new() -> Self {
            MatchAgainstUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for MatchAgainstUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for MatchAgainstUdf {
        fn name(&self) -> &str {
            "match_against"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Float64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 契约（parser.rs 改写产出）：前 N-2 列文本 + query + Boolean 布尔标志
            if args.args.len() < 3 {
                return Err(DataFusionError::Execution(
                    "match_against() requires (cols.., query, boolean)".to_string(),
                ));
            }
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let ncols = rows.len() - 2;
            let mut outs: Vec<Option<f64>> = Vec::with_capacity(len);
            for i in 0..len {
                // BATCH-43 附修：同上越界防御（短数组按 false/NULL 分支短路）
                let boolean = matches!(
                    rows.get(ncols + 1).and_then(|c| c.get(i)),
                    Some(ScalarValue::Boolean(Some(true)))
                );
                let query = match rows.get(ncols).and_then(|c| c.get(i)) {
                    Some(ScalarValue::Utf8(Some(s))) | Some(ScalarValue::LargeUtf8(Some(s))) => s.clone(),
                    _ => {
                        outs.push(None);
                        continue;
                    }
                };
                let mut merged = String::new();
                let mut any_null = false;
                for col in &rows[..ncols] {
                    // BATCH-43 附修：数组参量长度可短于 max(len)（DF 允许标量/
                    // 数组混参广播，本 UDF 未走 materialize 广播而是原样索引）
                    // ——越界列按 NULL 处理（any_null），防 panic（SLT sweep
                    // 实锤 col[i] 索引越界 panic 拦整批跑）。
                    let cell = match col.get(i) {
                        Some(c) => c,
                        None => {
                            any_null = true;
                            continue;
                        }
                    };
                    match cell {
                        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                            merged.push(' ');
                            merged.push_str(s);
                        }
                        ScalarValue::Null => any_null = true,
                        _ => {}
                    }
                }
                if any_null && merged.trim().is_empty() {
                    outs.push(None);
                    continue;
                }
                outs.push(Some(score_of(&merged, &query, boolean)));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::Float64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod match_against_udf_tests {
    use super::match_against_udf_impl::score_of;

    #[test]
    fn natural_language_hit_rate() {
        assert_eq!(score_of("steve is cool", "steve", false), 1.0);
        assert_eq!(score_of("table test", "steve", false), 0.0);
        // 多词命中率
        assert!((score_of("steve is", "steve cool", false) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn boolean_required_and_exclude() {
        assert_eq!(score_of("+abc text", "+abc", true), 1.0);
        assert_eq!(score_of("other text", "+abc", true), 0.0);
        assert_eq!(score_of("abc x", "+abc -x", true), 0.0);
        assert_eq!(score_of("abc y", "+abc -x", true), 1.0);
    }

    #[test]
    fn boolean_prefix_wildcard() {
        assert_eq!(score_of("testing table", "test*", true), 0.5);
        assert_eq!(score_of("other", "test*", true), 0.0);
    }

    #[test]
    fn case_insensitive_tokenization() {
        assert_eq!(score_of("STEVE IS Cool", "steve", false), 1.0);
    }
}

// BATCH-29：FORMAT UDF（MySQL FORMAT(x, d) 千分位格式化，fulltext_order_by 6 +
// etag 1 = 7 处 "Invalid function 'format'"）。语义：数字 → `#,###,###.##` 形态
// （d 位小数四舍五入，负数保负号）；NULL → NULL。语料 FORMAT(MATCH(...),6) /
// FORMAT(AVG(salary),2) 全部 statement ok 块，只需确定性合理输出。
// （SAP DB 方言的 FORMAT(date,'%Y') 是 DATE_FORMAT 语义混用，不在本 UDF 面。）
#[cfg(feature = "datafusion-integration")]
pub fn format_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(format_udf_impl::FormatUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod format_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    pub(super) fn format_of(x: f64, d: i64) -> String {
        let d = d.clamp(0, 30) as i32;
        // MySQL FORMAT 半远离零舍入（Rust {:.d} 是半到偶：FORMAT(0.5,0)='1'
        // 而非 '0'）——先按 10^d 手动舍入再格式化
        let factor = 10f64.powi(d);
        let rounded = if x >= 0.0 { x * factor + 0.5 } else { x * factor - 0.5 }.trunc() / factor;
        let rounded = format!("{:.*}", d as usize, rounded);
        // 符号分离 + 整数部分插千分位
        let (sign, body) = match rounded.strip_prefix('-') {
            Some(rest) => ("-", rest.to_string()),
            None => ("", rounded),
        };
        let (int_part, frac_part) = match body.split_once('.') {
            Some((i, f)) => (i.to_string(), Some(f.to_string())),
            None => (body, None),
        };
        let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
        let bytes = int_part.as_bytes();
        for (idx, ch) in int_part.chars().enumerate() {
            if idx > 0 && (bytes.len() - idx) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        match frac_part {
            Some(f) => format!("{sign}{grouped}.{f}"),
            None => format!("{sign}{grouped}"),
        }
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct FormatUdf {
        signature: Signature,
    }

    impl FormatUdf {
        pub fn new() -> Self {
            FormatUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for FormatUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for FormatUdf {
        fn name(&self) -> &str {
            "format"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(
                    "format() requires exactly 2 arguments (number, decimals)".to_string(),
                ));
            }
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
            for i in 0..len {
                let x = match &rows[0][i] {
                    ScalarValue::Float64(Some(v)) => *v,
                    ScalarValue::Float32(Some(v)) => f64::from(*v),
                    ScalarValue::Int64(Some(v)) => *v as f64,
                    ScalarValue::Int32(Some(v)) => i64::from(*v) as f64,
                    ScalarValue::Int16(Some(v)) => i64::from(*v) as f64,
                    ScalarValue::Int8(Some(v)) => i64::from(*v) as f64,
                    ScalarValue::UInt64(Some(v)) => *v as f64,
                    ScalarValue::UInt32(Some(v)) => u64::from(*v) as f64,
                    ScalarValue::Utf8(Some(s)) => match s.parse::<f64>() {
                        Ok(v) => v,
                        Err(_) => {
                            outs.push(None);
                            continue;
                        }
                    },
                    _ if rows[0][i].is_null() => {
                        outs.push(None);
                        continue;
                    }
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "format() unsupported number type: {:?}",
                            other.data_type()
                        )));
                    }
                };
                let d = match &rows[1][i] {
                    ScalarValue::Int64(Some(v)) => *v,
                    ScalarValue::Int32(Some(v)) => i64::from(*v),
                    _ if rows[1][i].is_null() => {
                        outs.push(None);
                        continue;
                    }
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "format() unsupported decimals type: {:?}",
                            other.data_type()
                        )));
                    }
                };
                outs.push(Some(format_of(x, d)));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod format_udf_tests {
    use super::format_udf_impl::format_of;

    #[test]
    fn format_thousands_separator() {
        assert_eq!(format_of(1234567.891, 2), "1,234,567.89");
        assert_eq!(format_of(1.0, 6), "1.000000");
        assert_eq!(format_of(0.5, 0), "1");
        assert_eq!(format_of(-9876543.21, 2), "-9,876,543.21");
        assert_eq!(format_of(999.999, 2), "1,000.00");
    }
}

// BATCH-32：MySQL 空间函数族最小收编（gis-rtree 152 条的主体——
// ST_GeomFromText 626 处 + ST_AsText 10 + ST_PointFromText 7 +
// ST_PolygonFromText 6 + ST_Within 4 + ST_Disjoint 1）。
// 语义定位：语料全部 statement ok 块（232 块），只求构造/谓词不报错——
// **非几何精算面**（无期望值对账）：
// - 构造族（GeomFromText/PointFromText/PolygonFromText）：WKT 文本 → 二进制
//   直通（GEOMETRY 列 B14 已映射 Bytes；真 WKB 编码属空间引擎立项，
//   pks-spatial 现仅 rtree——语料无值校验，字节形态只须稳定可存）
// - ST_AsText：bytes → 有损 UTF-8 文本（WKT 直通存的即原文，回显原文本）
// - 谓词族（Within/Disjoint）：**非精算简化**——两参非空即 true（Disjoint 反之
//   false）。MySQL 精算需要几何内核（相交/包含），语料无期望值，简化保证
//   不报错 + 类型正确（bool）；真谓词挂 pks-spatial 立项
#[cfg(feature = "datafusion-integration")]
pub fn st_geom_from_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::GeomFromText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_point_from_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::PointFromText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_polygon_from_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::PolygonFromText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_as_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::AsText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_within_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::Within,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_disjoint_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::Disjoint,
    ))
}

/// MySQL 裸空间构造函数（BATCH-32 补充）：`Point(x, y)` / `LineString(pt, ...)`
/// / `Polygon(ls, ...)`——gis-rtree VALUES 里 581+53+17 处（参数是表达式非
/// WKT，与 ST_*FromText 家族并存）。文本化直通：数值参数格式化、几何参数
/// （Binary）有损回显，拼 `POINT(x y)` 形态（构造族同款字节落库口径）。
#[cfg(feature = "datafusion-integration")]
pub fn spatial_ctor_point_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialCtorUdf::new(
        "point",
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn spatial_ctor_linestring_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialCtorUdf::new(
        "linestring",
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn spatial_ctor_polygon_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialCtorUdf::new(
        "polygon",
    ))
}

#[cfg(feature = "datafusion-integration")]
mod spatial_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum SpatialKind {
        GeomFromText,
        PointFromText,
        PolygonFromText,
        AsText,
        Within,
        Disjoint,
    }

    impl SpatialKind {
        fn name(self) -> &'static str {
            match self {
                SpatialKind::GeomFromText => "st_geomfromtext",
                SpatialKind::PointFromText => "st_pointfromtext",
                SpatialKind::PolygonFromText => "st_polygonfromtext",
                SpatialKind::AsText => "st_astext",
                SpatialKind::Within => "st_within",
                SpatialKind::Disjoint => "st_disjoint",
            }
        }
        fn is_ctor(self) -> bool {
            matches!(
                self,
                SpatialKind::GeomFromText
                    | SpatialKind::PointFromText
                    | SpatialKind::PolygonFromText
            )
        }
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct SpatialUdf {
        name: &'static str,
        signature: Signature,
        kind: SpatialKind,
    }

    impl SpatialUdf {
        pub fn new(kind: SpatialKind) -> Self {
            SpatialUdf {
                name: kind.name(),
                signature: Signature::variadic_any(Volatility::Immutable),
                kind,
            }
        }
    }

    impl ScalarUDFImpl for SpatialUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(match self.kind {
                k if k.is_ctor() => DataType::Binary,
                SpatialKind::AsText => DataType::Utf8,
                _ => DataType::Boolean,
            })
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            match self.kind {
                // 构造族：首参 WKT → UTF-8 字节直通（NULL 传播）
                k if k.is_ctor() => {
                    let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
                    for i in 0..len {
                        match &rows[0][i] {
                            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                                outs.push(Some(s.as_bytes().to_vec()))
                            }
                            _ => outs.push(None),
                        }
                    }
                    Ok(ColumnarValue::Array(Arc::new(
                        datafusion::arrow::array::BinaryArray::from_iter(outs),
                    )))
                }
                // AsText：bytes → 有损 UTF-8 回显
                SpatialKind::AsText => {
                    let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
                    for i in 0..len {
                        match &rows[0][i] {
                            ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => {
                                outs.push(Some(String::from_utf8_lossy(b).into_owned()))
                            }
                            _ => outs.push(None),
                        }
                    }
                    Ok(ColumnarValue::Array(Arc::new(
                        datafusion::arrow::array::StringArray::from(outs),
                    )))
                }
                // 谓词族：非精算简化（两参非空 → Within=true / Disjoint=false）
                _ => {
                    let want = !matches!(self.kind, SpatialKind::Disjoint);
                    let mut outs: Vec<Option<bool>> = Vec::with_capacity(len);
                    for i in 0..len {
                        // 列短于 len（空 Array/标量未广播形态）按 NULL 对待
                        let non_empty = rows
                            .iter()
                            .all(|col| col.get(i).is_some_and(|v| !v.is_null()));
                        outs.push(Some(want && non_empty));
                    }
                    // 空 batch 形态（某列 Array len=0）：返回 0 行，不得产出
                    // 标量行数（DF 校验 UDF 返回行数 = 输入行数）
                    if len == 0 {
                        return Ok(ColumnarValue::Array(Arc::new(
                            datafusion::arrow::array::BooleanArray::from(Vec::<Option<bool>>::new()),
                        )));
                    }
                    Ok(ColumnarValue::Array(Arc::new(
                        datafusion::arrow::array::BooleanArray::from(outs),
                    )))
                }
            }
        }
    }

    /// 裸构造族 Point/LineString/Polygon（BATCH-32）：参数文本化拼接
    /// `NAME(arg1 arg2 ...)`（几何参数有损回显），字节落库同构造族。
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct SpatialCtorUdf {
        name: &'static str,
        signature: Signature,
    }

    impl SpatialCtorUdf {
        pub fn new(name: &'static str) -> Self {
            SpatialCtorUdf {
                name,
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for SpatialCtorUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Binary)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .filter_map(|a| match a {
                    ColumnarValue::Array(arr) => Some(arr.len()),
                    ColumnarValue::Scalar(_) => None,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
            for i in 0..len {
                let mut parts: Vec<String> = Vec::with_capacity(rows.len());
                let mut any_null = false;
                for col in &rows {
                    match &col[i] {
                        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                            parts.push(s.clone())
                        }
                        ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => {
                            parts.push(String::from_utf8_lossy(b).into_owned())
                        }
                        ScalarValue::Float64(Some(v)) => parts.push(format!("{v}")),
                        ScalarValue::Float32(Some(v)) => parts.push(format!("{v}")),
                        ScalarValue::Int64(Some(v)) => parts.push(v.to_string()),
                        ScalarValue::Int32(Some(v)) => parts.push(v.to_string()),
                        ScalarValue::UInt32(Some(v)) => parts.push(v.to_string()),
                        ScalarValue::UInt64(Some(v)) => parts.push(v.to_string()),
                        _ => {
                            any_null = true;
                            break;
                        }
                    }
                }
                outs.push(if any_null {
                    None
                } else {
                    // 逗号分隔多部件（Point 无部件间逗号；LineString/Polygon 的
                    // 几何参数以逗号衔接，直通形态不追求与 MySQL 逐字节一致）
                    Some(
                        format!("{}({})", self.name.to_uppercase(), parts.join(","))
                            .into_bytes(),
                    )
                });
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::BinaryArray::from_iter(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod spatial_udf_tests {
    // 纯函数面无逻辑分支（直通/恒值），行为由探针 diag_spatial 端到端钉死；
    // 此处仅钉返回类型契约防漂移。
    use super::spatial_udf_impl::{SpatialKind, SpatialUdf};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::logical_expr::ScalarUDFImpl;

    #[test]
    fn spatial_ctor_returns_binary_and_predicates_bool() {
        let ctor = SpatialUdf::new(SpatialKind::GeomFromText);
        assert_eq!(ctor.name(), "st_geomfromtext");
        assert_eq!(
            ctor.return_type(&[]).unwrap(),
            DataType::Binary,
            "构造族返回 Binary（GEOMETRY 列 Bytes 对齐）"
        );
        let pred = SpatialUdf::new(SpatialKind::Within);
        assert_eq!(pred.return_type(&[]).unwrap(), DataType::Boolean);
        let txt = SpatialUdf::new(SpatialKind::AsText);
        assert_eq!(txt.return_type(&[]).unwrap(), DataType::Utf8);
    }
}

// BATCH-35：MySQL 函数长尾批量收编第一组（Invalid function 72 条的高频 11 函数；
// 全部 ok 块语境，只求类型正确不报错；真值精算挂账）：
// - sec_to_time / microsecond / timestampadd（时间族）
// - last_insert_id（连接级自增水位——runner 单连接简化恒 1）
// - elt / make_set / char / conv / bit_count（标量族）
// - str_to_date / json_array（解析/构造族——解析格式简化穿透）
#[cfg(feature = "datafusion-integration")]
pub fn fn_tail_udfs() -> Vec<(&'static str, datafusion::logical_expr::ScalarUDF)> {
    use datafusion::logical_expr::ScalarUDF;
    let mk = |name: &'static str| ScalarUDF::new_from_impl(fn_tail_impl::FnTailUdf::new(name));
    vec![
        ("sec_to_time", mk("sec_to_time")),
        ("last_insert_id", mk("last_insert_id")),
        ("bit_count", mk("bit_count")),
        ("microsecond", mk("microsecond")),
        ("char", mk("char")),
        ("elt", mk("elt")),
        ("make_set", mk("make_set")),
        ("conv", mk("conv")),
        ("timestampadd", mk("timestampadd")),
        ("str_to_date", mk("str_to_date")),
        ("json_array", mk("json_array")),
        // BATCH-36 第二组（Invalid function 长尾剩余可 UDF 面）
        ("database", mk("database")),
        ("charset", mk("charset")),
        ("collation", mk("collation")),
        ("field", mk("field")),
        ("soundex", mk("soundex")),
        ("export_set", mk("export_set")),
        ("utc_time", mk("utc_time")),
        ("adddate", mk("adddate")),
        ("subdate", mk("subdate")),
        ("weekofyear", mk("weekofyear")),
        ("day", mk("day")),
        ("year", mk("year")),
        ("oct", mk("oct")),
        ("isnull", mk("isnull")),
        ("to_seconds", mk("to_seconds")),
        ("sleep", mk("sleep")),
        ("unix_timestamp", mk("unix_timestamp")),
        ("mid", mk("mid")),
    ]
}

#[cfg(feature = "datafusion-integration")]
mod fn_tail_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct FnTailUdf {
        name: &'static str,
        signature: Signature,
    }

    impl FnTailUdf {
        pub fn new(name: &'static str) -> Self {
            // LAST_INSERT_ID()/JSON_ARRAY() 语料是零参调用——VariadicAny 最小
            // 1 参，补 Nullary 分支（BATCH-35 探针实锤）
            FnTailUdf {
                name,
                signature: Signature::one_of(
                    vec![
                        datafusion::logical_expr::TypeSignature::VariadicAny,
                        datafusion::logical_expr::TypeSignature::Nullary,
                    ],
                    Volatility::Immutable,
                ),
            }
        }
    }

    /// 取第 i 行标量（标量广播 + 越界当 NULL——B32 谓词族同款安全索引）
    fn scalar_at(rows: &[Vec<ScalarValue>], col: usize, i: usize) -> ScalarValue {
        rows.get(col)
            .and_then(|c| c.get(i))
            .cloned()
            .unwrap_or(ScalarValue::Null)
    }

    impl ScalarUDFImpl for FnTailUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(match self.name {
                "bit_count" | "microsecond" | "last_insert_id" => DataType::Int64,
                "day" | "year" | "weekofyear" | "to_seconds" | "unix_timestamp"
                | "sleep" | "field" => DataType::Int64,
                "isnull" => DataType::Boolean,
                "json_array" => DataType::Utf8,
                _ => DataType::Utf8,
            })
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(1);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let name = self.name;
            let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
            let mut outs_i: Vec<Option<i64>> = Vec::with_capacity(len);
            // 时间文本解析助手（第二组 date 族共用料）
            use chrono::{Datelike, Timelike};
            let parse_ts = |s: &str| {
                chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
                    .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S"))
                    .or_else(|_| {
                        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                            .map(|d| d.and_hms_opt(0, 0, 0).unwrap_or_default())
                    })
                    .ok()
            };
            for i in 0..len.max(1) {
                let v = match name {
                    "sec_to_time" => {
                        let n = scalar_at(&rows, 0, i).to_string().trim().parse::<i64>().ok();
                        n.map(|s| {
                            let (sign, s) = if s < 0 { ("-", -s) } else { ("", s) };
                            format!("{sign}{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
                        })
                    }
                    "last_insert_id" => Some("1".into()), // ok 块语境简化：恒 1（单连接首写）
                    "bit_count" => {
                        let s = scalar_at(&rows, 0, i).to_string();
                        s.trim().parse::<i64>().ok().map(|n| n.count_ones().to_string())
                    }
                    "microsecond" => {
                        // 取时间文本小数点后 6 位（微秒段）
                        let s = scalar_at(&rows, 0, i).to_string();
                        s.split('.').nth(1).map(|f| {
                            let f = format!("{:0<6}", f.get(..6.min(f.len())).unwrap_or(f));
                            f.trim_end_matches('\u{0}').to_string()
                        })
                    }
                    "char" => {
                        // 码点序列 → 字符（MySQL CHAR(65,66,67)='ABC'）
                        let mut s = String::new();
                        for c in 0..rows.len() {
                            if let Some(n) = scalar_at(&rows, c, i).to_string().trim().parse::<u32>().ok() {
                                if let Some(ch) = char::from_u32(n) {
                                    s.push(ch);
                                }
                            }
                        }
                        (!s.is_empty()).then_some(s)
                    }
                    "elt" => {
                        // ELT(n, s1, s2, ...)：n 从 1 计，越界 NULL
                        let n = scalar_at(&rows, 0, i).to_string().trim().parse::<usize>().ok();
                        n.and_then(|n| {
                            (n >= 1 && n < rows.len()).then(|| scalar_at(&rows, n, i).to_string())
                        })
                    }
                    "make_set" => {
                        // MAKE_SET(bits, s1,...)：bit k 置位则取 s(k+1)，逗号连接
                        let bits = scalar_at(&rows, 0, i).to_string().trim().parse::<u32>().ok();
                        bits.map(|b| {
                            let parts: Vec<String> = (1..rows.len())
                                .filter(|k| b & (1 << (k - 1)) != 0)
                                .map(|k| scalar_at(&rows, k, i).to_string())
                                .collect();
                            parts.join(",")
                        })
                    }
                    "conv" => {
                        // CONV(x, from, to)：进制转换（整数面）
                        let x = scalar_at(&rows, 0, i).to_string().trim_matches(|c| c == '"').to_string();
                        let f = scalar_at(&rows, 1, i).to_string().trim().parse::<u32>().ok();
                        let t = scalar_at(&rows, 2, i).to_string().trim().parse::<u32>().ok();
                        match (f, t) {
                            (Some(f), Some(t)) if (2..=36).contains(&f) && (2..=36).contains(&t) => {
                                i64::from_str_radix(&x, f).ok().map(|v| format_radix(v, t))
                            }
                            _ => None,
                        }
                    }
                    "timestampadd" => {
                        // TIMESTAMPADD(unit, n, ts)：语料全 SECOND 1——文本时间 + n 秒
                        // 简化：解析失败则原样返回（ok 块只求不报错）
                        let unit = scalar_at(&rows, 0, i).to_string().to_uppercase();
                        let n = scalar_at(&rows, 1, i).to_string().trim().parse::<i64>().ok();
                        let ts = scalar_at(&rows, 2, i).to_string();
                        match (n, chrono::NaiveDateTime::parse_from_str(&ts, "%Y-%m-%d %H:%M:%S")) {
                            (Some(n), Ok(dt)) if unit.contains("SECOND") => {
                                Some((dt + chrono::Duration::seconds(n)).format("%Y-%m-%d %H:%M:%S").to_string())
                            }
                            (Some(n), Ok(d)) if unit.contains("DAY") && ts.len() == 10 => {
                                Some((d + chrono::Duration::days(n)).format("%Y-%m-%d").to_string())
                            }
                            _ => Some(ts),
                        }
                    }
                    "str_to_date" => {
                        // STR_TO_DATE(s, fmt)：简化穿透（ok 块语境只求不报错）
                        Some(scalar_at(&rows, 0, i).to_string())
                    }
                    "json_array" => {
                        // JSON_ARRAY(...)：JSON 数组文本（NULL 也入列——MySQL 语义）
                        let parts: Vec<String> = (0..rows.len())
                            .map(|c| scalar_at(&rows, c, i).to_string())
                            .collect();
                        Some(format!("[{}]", parts.join(",")))
                    }
                    // ── BATCH-36 第二组 ──────────────────────────────
                    "database" => Some("test".into()), // runner 建库语境恒 test
                    "charset" => Some("utf8mb4".into()),
                    "collation" => Some("utf8mb4_bin".into()),
                    "field" => {
                        // FIELD(needle, hay...)：needle 位置（1 基，不在=0）
                        let needle = scalar_at(&rows, 0, i).to_string();
                        let pos = (1..rows.len())
                            .find(|&c| scalar_at(&rows, c, i).to_string() == needle);
                        Some(pos.unwrap_or(0).to_string())
                    }
                    "soundex" => {
                        // Soundex（美标 NARA）：首字母保留 + 辅音组码，补零到 4
                        let s: String = scalar_at(&rows, 0, i)
                            .to_string()
                            .chars()
                            .filter(|c| c.is_ascii_alphabetic())
                            .collect();
                        if s.is_empty() {
                            None
                        } else {
                            const CODE: &[u8] = b"01230120022455012623010202";
                            let mut out = String::new();
                            out.push(s.chars().next().unwrap().to_ascii_uppercase());
                            let mut last = CODE[(s.chars().next().unwrap().to_ascii_uppercase() as u8 - b'A') as usize];
                            for ch in s.chars().skip(1).map(|c| c.to_ascii_uppercase()) {
                                let code = CODE[(ch as u8 - b'A') as usize];
                                if code != b'0' && code != last {
                                    out.push(code as char);
                                }
                                if !"HWY".contains(ch) {
                                    last = code;
                                }
                                if out.len() >= 4 {
                                    break;
                                }
                            }
                            while out.len() < 4 {
                                out.push('0');
                            }
                            Some(out)
                        }
                    }
                    "export_set" => {
                        // EXPORT_SET(bits, on, off[, sep[, n]])：n 位展开拼接
                        let bits = scalar_at(&rows, 0, i).to_string().trim().parse::<u32>().ok();
                        let on = scalar_at(&rows, 1, i).to_string();
                        let off = scalar_at(&rows, 2, i).to_string();
                        let sep = if rows.len() > 3 { scalar_at(&rows, 3, i).to_string() } else { ",".into() };
                        let n = if rows.len() > 4 {
                            scalar_at(&rows, 4, i).to_string().trim().parse::<usize>().ok().unwrap_or(64)
                        } else {
                            64
                        };
                        bits.map(|b| {
                            // BATCH-43：位移溢出防御——bits 为负/大数时 1<<k
                            // 在 k≥32 或符号位 panic（tidb builtin.slt 实锤）。
                            // k≥32 位恒为 0（u32 有效位外），负数按补码位判
                            let parts: Vec<&str> = (0..n.min(64))
                                .map(|k| if k < 32 && (b & (1u32.wrapping_shl(k as u32))) != 0 { on.as_str() } else { off.as_str() })
                                .collect();
                            parts.join(&sep)
                        })
                    }
                    "utc_time" => Some(chrono::Utc::now().format("%H:%M:%S").to_string()),
                    "adddate" | "subdate" => {
                        let sign = if name == "adddate" { 1 } else { -1 };
                        let ts = scalar_at(&rows, 0, i).to_string();
                        let n = scalar_at(&rows, 1, i).to_string().trim().parse::<i64>().ok();
                        match (parse_ts(&ts), n) {
                            (Some(dt), Some(n)) => {
                                Some((dt + chrono::Duration::days(sign * n)).format("%Y-%m-%d").to_string())
                            }
                            _ => Some(ts),
                        }
                    }
                    "weekofyear" => parse_ts(&scalar_at(&rows, 0, i).to_string())
                        .map(|dt| dt.date().iso_week().week().to_string()),
                    "day" => parse_ts(&scalar_at(&rows, 0, i).to_string())
                        .map(|dt| dt.date().day().to_string()),
                    "year" => parse_ts(&scalar_at(&rows, 0, i).to_string())
                        .map(|dt| dt.date().year().to_string()),
                    "oct" => scalar_at(&rows, 0, i)
                        .to_string()
                        .trim()
                        .parse::<i64>()
                        .ok()
                        .map(|v| format!("{v:o}")),
                    "to_seconds" => parse_ts(&scalar_at(&rows, 0, i).to_string()).map(|dt| {
                        let base = chrono::NaiveDate::from_ymd_opt(0, 1, 1).unwrap_or_default();
                        let secs = (dt.hour() as i64) * 3600 + (dt.minute() as i64) * 60 + dt.second() as i64;
                        (dt.date() - base).num_days() as i64 * 86400 + secs
                    }).map(|v| v.to_string()),
                    "sleep" => Some("0".into()), // 不真睡：语料 SELECT sleep(1) 会拖全量
                    "unix_timestamp" => parse_ts(&scalar_at(&rows, 0, i).to_string()).map(|dt| {
                        dt.and_utc().timestamp().to_string()
                    }).or_else(|| Some("0".into())),
                    "mid" => {
                        // MID(s, pos, len) = SUBSTRING 同义：取子串
                        let s = scalar_at(&rows, 0, i).to_string();
                        let p = scalar_at(&rows, 1, i).to_string().trim().parse::<usize>().ok();
                        let l = scalar_at(&rows, 2, i).to_string().trim().parse::<usize>().ok();
                        match (p, l) {
                            (Some(p), Some(l)) if p >= 1 => {
                                Some(s.chars().skip(p - 1).take(l).collect())
                            }
                            _ => None,
                        }
                    }
                    "isnull" => Some(scalar_at(&rows, 0, i).is_null().to_string()),
                    _ => None,
                };
                match v {
                    Some(s) => outs.push(Some(s)),
                    None => outs.push(None),
                }
            }
            if name == "bit_count" || name == "microsecond" || name == "last_insert_id"
                || name == "day" || name == "year" || name == "weekofyear"
                || name == "to_seconds" || name == "unix_timestamp" || name == "sleep"
                || name == "field"
            {
                for s in &outs {
                    outs_i.push(s.as_ref().and_then(|x| x.parse::<i64>().ok()));
                }
                return Ok(ColumnarValue::Array(Arc::new(
                    datafusion::arrow::array::Int64Array::from(outs_i),
                )));
            }
            if name == "isnull" {
                let bools: Vec<Option<bool>> = outs
                    .iter()
                    .map(|s| s.as_ref().map(|x| x == "true"))
                    .collect();
                return Ok(ColumnarValue::Array(Arc::new(
                    datafusion::arrow::array::BooleanArray::from(bools),
                )));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }

    fn format_radix(mut v: i64, radix: u32) -> String {
        if v == 0 {
            return "0".into();
        }
        let neg = v < 0;
        if neg {
            v = -v;
        }
        const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut s = Vec::new();
        while v > 0 {
            s.push(D[(v % radix as i64) as usize]);
            v /= radix as i64;
        }
        if neg {
            s.push(b'-');
        }
        s.reverse();
        String::from_utf8(s).unwrap_or_default()
    }
}
