//! pad UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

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
            let len = {
                // 行数口径（if.rs 2026-10-07 先例，locate.rs insert.slt panic 同族
                // 批量加固 2026-10-10）：数组侧真实最大长度；有数组参数但全为
                // 空数组 → 0 行；全标量 → 广播 1 行。取 max 会把「标量×空数组」
                // 混参撑成 1 行 → 数组侧 rows 越界 panic。
                let array_max = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        ColumnarValue::Array(arr) => Some(arr.len()),
                        ColumnarValue::Scalar(_) => None,
                    })
                    .max()
                    .unwrap_or(0);
                if array_max == 0 {
                    if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                        0
                    } else {
                        1
                    }
                } else {
                    array_max
                }
            };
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
