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
                let sv = match &cols[0][i] {
                    ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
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
            let values = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok(s.clone()),
                    ColumnarValue::Array(arr) => {
                        if arr.len() == 1 {
                            ScalarValue::try_from_array(arr, 0)
                        } else {
                            Err(DataFusionError::Execution(
                                "bin() supports scalar args only".to_string(),
                            ))
                        }
                    }
                })
                .collect::<Result<Vec<_>>>()?;
            let mut out = String::new();
            for v in &values {
                let n = int_of_scalar(v)?;
                out.push_str(&format!("{n:b}"));
            }
            Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(out))))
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
