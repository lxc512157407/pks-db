//! plan71 批一：ceiling 别名 + power Utf8 数值宽化。
//!
//! - `ceiling`（8+ 条）：route.rs rewrite_extract_era 初版产 `-ceiling(...)`
//!   但只注册了 `ceil`（Invalid function 'ceiling'，date.slt 实锚）；
//!   PG 拼写 `ceiling(x)` 本就是官方同义词。委托 DF 内置 ceil。
//! - `power`（14 条）：numeric 剥壳后左参是 Utf8（`'-1'::numeric` → 字符串），
//!   DF `power` 只收 Float64 → "requires Float64, but received String"。
//!   PG `power('-1'::numeric, 'inf')` 数值文本语义；宽化：Utf8 参 parse 成
//!   f64 再委托（'inf'/'nan'/'-1' 均按 f64 文法受理）。
//!
//! 注：to_char 数值模板不走本件（DF 的 to_char 是 strftime 时间模板），
//! 见 to_char_numeric.rs 独立渲染器。

#[cfg(feature = "datafusion-integration")]
pub fn ceiling_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(alias_impl::AliasUdf::new(
        "ceiling",
        datafusion::functions::math::ceil(),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn power_compat_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(numeric_coerce_impl::NumericCoerceUdf::new(
        "power",
        datafusion::functions::math::power(),
    ))
}

/// 零参差异名：名称不同、行为全委托（signature/return/invoke 直通）。
#[cfg(feature = "datafusion-integration")]
mod alias_impl {
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct AliasUdf {
        name: &'static str,
        builtin: Arc<ScalarUDF>,
    }

    impl AliasUdf {
        pub fn new(name: &'static str, builtin: Arc<ScalarUDF>) -> Self {
            AliasUdf {
                name,
                builtin,
            }
        }
    }

    impl ScalarUDFImpl for AliasUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            self.builtin.signature()
        }
        fn return_type(
            &self,
            arg_types: &[datafusion::arrow::datatypes::DataType],
        ) -> datafusion::common::Result<datafusion::arrow::datatypes::DataType> {
            self.builtin.return_type(arg_types)
        }
        fn return_field_from_args(
            &self,
            args: datafusion::logical_expr::ReturnFieldArgs,
        ) -> datafusion::common::Result<datafusion::arrow::datatypes::FieldRef> {
            self.builtin.return_field_from_args(args)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> datafusion::common::Result<ColumnarValue> {
            self.builtin.invoke_with_args(args)
        }
    }
}

/// 数值参 Utf8 宽化：Utf8/数值型参 parse→f64 后委托内置。
#[cfg(feature = "datafusion-integration")]
mod numeric_coerce_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::Result;
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature,
        TypeSignature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug)]
    pub struct NumericCoerceUdf {
        name: &'static str,
        builtin: Arc<ScalarUDF>,
        signature: Signature,
    }

    impl PartialEq for NumericCoerceUdf {
        fn eq(&self, other: &Self) -> bool {
            self.name == other.name
        }
    }
    impl Eq for NumericCoerceUdf {}
    impl std::hash::Hash for NumericCoerceUdf {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            self.name.hash(state);
        }
    }

    /// 数值型参 f64 化（Int/Float/Decimal 族）；Utf8 尝试 parse（PG 数值
    /// 文本语义，'inf'/'nan'/'-1' 均 f64 文法受理）；其余原样。
    fn to_f64_columnar(v: &ColumnarValue) -> Option<ColumnarValue> {
        match v {
            ColumnarValue::Scalar(s) => {
                let f = match s {
                    datafusion::common::ScalarValue::Utf8(Some(t))
                    | datafusion::common::ScalarValue::LargeUtf8(Some(t)) => {
                        t.parse::<f64>().ok()?
                    }
                    other => scalar_to_f64(other)?,
                };
                Some(ColumnarValue::Scalar(datafusion::common::ScalarValue::Float64(Some(f))))
            }
            ColumnarValue::Array(a) => {
                use datafusion::arrow::array::Array;
                let arr: datafusion::arrow::array::ArrayRef = match a.data_type() {
                    DataType::Utf8 | DataType::LargeUtf8 => {
                        use datafusion::arrow::array::StringArray;
                        let src = a.as_any().downcast_ref::<StringArray>()?;
                        let vals: Vec<Option<f64>> = (0..src.len())
                            .map(|i| src.value(i).parse::<f64>().ok())
                            .collect();
                        Arc::new(datafusion::arrow::array::Float64Array::from(vals))
                    }
                    DataType::Float64 => return Some(v.clone()),
                    dt if dt.is_numeric() => {
                        use datafusion::arrow::compute::cast;
                        cast(a, &DataType::Float64).ok()?
                    }
                    _ => return None,
                };
                Some(ColumnarValue::Array(arr))
            }
        }
    }

    fn scalar_to_f64(s: &datafusion::common::ScalarValue) -> Option<f64> {
        use datafusion::common::ScalarValue;
        Some(match s {
            ScalarValue::Float64(Some(f)) => *f,
            ScalarValue::Float32(Some(f)) => f64::from(*f),
            ScalarValue::Int64(Some(v)) => *v as f64,
            ScalarValue::Int32(Some(v)) => f64::from(*v),
            ScalarValue::Int16(Some(v)) => f64::from(*v),
            ScalarValue::Int8(Some(v)) => f64::from(*v),
            ScalarValue::UInt64(Some(v)) => *v as f64,
            ScalarValue::UInt32(Some(v)) => f64::from(*v),
            ScalarValue::UInt16(Some(v)) => f64::from(*v),
            ScalarValue::UInt8(Some(v)) => f64::from(*v),
            _ => return None,
        })
    }

    impl NumericCoerceUdf {
        pub fn new(name: &'static str, builtin: Arc<ScalarUDF>) -> Self {
            // 签名宽于内置（Utf8 数值文本也收），coerce 后委托
            let sig = Signature::one_of(
                vec![TypeSignature::VariadicAny],
                Volatility::Immutable,
            );
            NumericCoerceUdf {
                name,
                builtin,
                signature: sig,
            }
        }
    }

    impl ScalarUDFImpl for NumericCoerceUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
            self.builtin.return_type(&coerced_types(arg_types))
        }
        fn return_field_from_args(
            &self,
            args: datafusion::logical_expr::ReturnFieldArgs,
        ) -> Result<datafusion::arrow::datatypes::FieldRef> {
            self.builtin.return_field_from_args(args)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let need = args.args.iter().any(|a| {
                matches!(a.data_type(), DataType::Utf8 | DataType::LargeUtf8)
                    || a.data_type().is_integer()
            });
            if !need {
                return self.builtin.invoke_with_args(args);
            }
            let coerced: Vec<ColumnarValue> = args
                .args
                .iter()
                .map(|a| to_f64_columnar(a).unwrap_or_else(|| a.clone()))
                .collect();
            let fixed = ScalarFunctionArgs {
                args: coerced,
                arg_fields: args.arg_fields.clone(),
                number_rows: args.number_rows,
                return_field: Arc::clone(&args.return_field),
                config_options: Arc::clone(&args.config_options),
            };
            self.builtin.invoke_with_args(fixed)
        }
    }

    fn coerced_types(types: &[DataType]) -> Vec<DataType> {
        types
            .iter()
            .map(|t| {
                if matches!(t, DataType::Utf8 | DataType::LargeUtf8) || t.is_numeric() {
                    DataType::Float64
                } else {
                    t.clone()
                }
            })
            .collect()
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
    use std::sync::Arc;

    fn invoke0(udf: &datafusion::logical_expr::ScalarUDF, args: Vec<ColumnarValue>) -> ColumnarValue {
        // BATCH-147 收口批（2026-11-06）修正：return_field 必须按 UDF 自己的
        // return_type 填——此前硬编 Utf8，DF invoke 内部断言"返回值类型 ==
        // planning 期承诺类型"在 power（回 Float64）上炸（power_accepts_
        // numeric_text_args / power_inf_semantics 两测连红多日，根因在此
        // 助手而非 UDF——生产 planning 面走 return_field_from_args 直通
        // builtin，类型恒一致）。
        let arg_types: Vec<_> = args.iter().map(|a| a.data_type()).collect();
        let rt = udf
            .return_type(&arg_types)
            .expect("return_type resolvable in test helper");
        udf.invoke_with_args(ScalarFunctionArgs {
            args,
            arg_fields: vec![],
            number_rows: 1,
            return_field: Arc::new(
                datafusion::arrow::datatypes::Field::new("out", rt, true),
            ),
            config_options: Arc::new(Default::default()),
        })
        .unwrap()
    }

    fn utf8(v: &str) -> ColumnarValue {
        ColumnarValue::Scalar(ScalarValue::Utf8(Some(v.to_string())))
    }

    #[test]
    fn power_accepts_numeric_text_args() {
        // PG power('-2'::numeric, '3') = -8：剥壳后两侧 Utf8
        let out = invoke0(&power_compat_udf(), vec![utf8("-2"), utf8("3")]);
        let s = out.to_string();
        assert!(s.contains('8'), "power('-2','3') 应含 -8：{s}");
    }

    #[test]
    fn power_inf_semantics() {
        // power('-1', 'inf') = 1（PG/IEEE：(-1)^inf = 1）
        let out = invoke0(&power_compat_udf(), vec![utf8("-1"), utf8("inf")]);
        let s = out.to_string();
        assert!(s.contains('1'), "power('-1','inf') 应为 1：{s}");
    }
}
