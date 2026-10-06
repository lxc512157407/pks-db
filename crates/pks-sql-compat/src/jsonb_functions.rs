//! JSONB 操作符面：PG JSON 操作符 → UDF 改写支撑（handoff ②，2026-10-06）。
//!
//! 路由层（`df_jsonop.rs`）把 AST 中的 PG JSON 操作符改写为下列 UDF 调用，
//! 本模块提供对应 UDF 实现。JSON 列在 PKS 存储层本就是文本（Utf8），
//! 故所有入参为 Utf8（对象取字段 / 数组取下标时第二参可为 Int64）。
//!
//! | 操作符 | UDF | 语义 |
//! |---|---|---|
//! | `->`  | `json_get`          | 对象取字段 / 数组取下标，返回 JSON 文本 |
//! | `->>` | `json_get_text`     | 同上但标量转 text（字符串去引号、数值原样、对象/数组 JSON 文本） |
//! | `#>`  | `json_path_get`     | 按路径 `{a,b,1}` 取子对象，返回 JSON 文本 |
//! | `#>>` | `json_path_get_text` | 同上但转 text |
//! | `@>`  | `json_contains`     | JSON 包含（子集 / 成员语义） |
//! | `<@`  | `json_contains`（交换操作数） | `a <@ b` ≡ `b @> a` |

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::DataType;
#[cfg(feature = "datafusion-integration")]
use datafusion::common::DataFusionError;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, TypeSignature,
    Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;

#[cfg(feature = "datafusion-integration")]
fn to_scalar_value(col_val: &ColumnarValue) -> Result<ScalarValue, DataFusionError> {
    match col_val {
        ColumnarValue::Scalar(s) => Ok(s.clone()),
        ColumnarValue::Array(a) => {
            if a.len() == 1 {
                Ok(ScalarValue::try_from_array(a, 0).map_err(|e| {
                    DataFusionError::Execution(format!("Cannot convert array to scalar: {}", e))
                })?)
            } else {
                Err(DataFusionError::Execution(
                    "Cannot convert array with more than one element to scalar".to_string(),
                ))
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// serde_json 子值 → PG `->>` 文本口径：
/// 字符串去引号、数值原样、布尔 true/false、null → NULL、对象/数组 → JSON 文本。
#[cfg(feature = "datafusion-integration")]
fn json_scalar_to_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Null => None,
        other => Some(serde_json::to_string(other).unwrap_or_default()),
    }
}

/// `json_get`（`->`）：对象取字段 / 数组按下标取元素，返回 JSON 文本（Utf8）。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error("json_get requires exactly 2 arguments".to_string()));
    }
    let ScalarValue::Utf8(json) = &args[0] else {
        return Err(exec_error(
            "json_get first argument must be Utf8 (JSON text)".to_string(),
        ));
    };
    let Some(json) = json else {
        return Ok(ScalarValue::Utf8(None)); // NULL 透传
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None)); // 非法 JSON → NULL（兼容语料健壮性）
    };
    match &args[1] {
        ScalarValue::Utf8(Some(key)) => {
            if let serde_json::Value::Object(map) = &value {
                match map.get(key) {
                    Some(v) => Ok(ScalarValue::Utf8(Some(
                        serde_json::to_string(v).unwrap_or_default(),
                    ))),
                    None => Ok(ScalarValue::Utf8(None)),
                }
            } else {
                Ok(ScalarValue::Utf8(None))
            }
        }
        ScalarValue::Int64(Some(idx)) => {
            let idx = *idx;
            if idx < 0 {
                return Ok(ScalarValue::Utf8(None));
            }
            if let serde_json::Value::Array(arr) = &value {
                if (idx as usize) < arr.len() {
                    let v = &arr[idx as usize];
                    Ok(ScalarValue::Utf8(Some(
                        serde_json::to_string(v).unwrap_or_default(),
                    )))
                } else {
                    Ok(ScalarValue::Utf8(None))
                }
            } else {
                Ok(ScalarValue::Utf8(None))
            }
        }
        _ => Err(exec_error(
            "json_get second argument must be Utf8 key or Int64 index".to_string(),
        )),
    }
}

/// `json_get_text`（`->>`）：同 `json_get` 但标量转 text 口径。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_text_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_get_text requires exactly 2 arguments".to_string(),
        ));
    }
    let ScalarValue::Utf8(json) = &args[0] else {
        return Err(exec_error(
            "json_get_text first argument must be Utf8 (JSON text)".to_string(),
        ));
    };
    let Some(json) = json else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let sub: Option<&serde_json::Value> = match &args[1] {
        ScalarValue::Utf8(Some(key)) => {
            if let serde_json::Value::Object(map) = &value {
                map.get(key)
            } else {
                None
            }
        }
        ScalarValue::Int64(Some(idx)) => {
            let idx = *idx;
            if idx < 0 {
                None
            } else if let serde_json::Value::Array(arr) = &value {
                arr.get(idx as usize)
            } else {
                None
            }
        }
        _ => {
            return Err(exec_error(
                "json_get_text second argument must be Utf8 key or Int64 index".to_string(),
            ))
        }
    };
    match sub {
        Some(v) => Ok(ScalarValue::Utf8(json_scalar_to_text(v))),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// JSON 路径段：对象键或数组下标。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, Clone)]
enum PathSeg {
    Key(String),
    Index(i64),
}

/// 解析 PG 路径文本：`{a,b,1}`（花括号逗号形）或 `a.b.1`（点形）或单段。
#[cfg(feature = "datafusion-integration")]
fn parse_path(path: &str) -> Vec<PathSeg> {
    let p = path.trim();
    let inner = p
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(p);
    if inner.is_empty() {
        return vec![];
    }
    let splitter = if p.starts_with('{') { ',' } else { '.' };
    inner
        .split(splitter)
        .map(|seg| {
            let seg = seg.trim();
            if let Ok(i) = seg.parse::<i64>() {
                PathSeg::Index(i)
            } else {
                PathSeg::Key(seg.to_string())
            }
        })
        .collect()
}

/// 按路径导航；下标越界 / 键缺失 → None。
#[cfg(feature = "datafusion-integration")]
fn navigate<'a>(mut cur: &'a serde_json::Value, segs: &[PathSeg]) -> Option<&'a serde_json::Value> {
    for seg in segs {
        cur = match seg {
            PathSeg::Key(k) => {
                if let Ok(i) = k.parse::<usize>() {
                    cur.get(i).or_else(|| cur.get(k.as_str()))?
                } else {
                    cur.get(k.as_str())?
                }
            }
            PathSeg::Index(i) => {
                if *i < 0 {
                    return None;
                }
                cur.get(*i as usize)?
            }
        };
    }
    Some(cur)
}

/// `json_path_get`（`#>`）：按路径取子对象，返回 JSON 文本（Utf8）。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_path_get requires exactly 2 arguments".to_string(),
        ));
    }
    let (ScalarValue::Utf8(Some(json)), ScalarValue::Utf8(Some(path))) = (&args[0], &args[1])
    else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    match navigate(&value, &segs) {
        Some(v) => Ok(ScalarValue::Utf8(Some(
            serde_json::to_string(v).unwrap_or_default(),
        ))),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json_path_get_text`（`#>>`）：同 `json_path_get` 但转 text 口径。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_text_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_path_get_text requires exactly 2 arguments".to_string(),
        ));
    }
    let (ScalarValue::Utf8(Some(json)), ScalarValue::Utf8(Some(path))) = (&args[0], &args[1])
    else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    match navigate(&value, &segs) {
        Some(v) => Ok(ScalarValue::Utf8(json_scalar_to_text(v))),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json_contains`（`@>`）：`container @> contained` 包含语义。
#[cfg(feature = "datafusion-integration")]
pub fn json_contains_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_contains requires exactly 2 arguments".to_string(),
        ));
    }
    let (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) = (&args[0], &args[1]) else {
        return Err(exec_error(
            "json_contains arguments must be Utf8 (JSON text)".to_string(),
        ));
    };
    let (Some(a), Some(b)) = (a, b) else {
        return Ok(ScalarValue::Boolean(None)); // 任一 NULL → 未知
    };
    let (Ok(c), Ok(d)) = (
        serde_json::from_str::<serde_json::Value>(a),
        serde_json::from_str::<serde_json::Value>(b),
    ) else {
        return Ok(ScalarValue::Boolean(None)); // 非法 JSON → NULL
    };
    Ok(ScalarValue::Boolean(Some(json_deep_contains(&c, &d))))
}

/// 递归包含判定（PG `jsonb @>` 口径）：
/// - contained 对象 → container 须包含每个 key:value（递归）；
/// - contained 数组 → container 须为数组且每个元素被包含（成员语义）；
/// - contained 标量 → container 数组则成员包含；container 标量则深相等；对象则 false。
#[cfg(feature = "datafusion-integration")]
fn json_deep_contains(container: &serde_json::Value, contained: &serde_json::Value) -> bool {
    match (container, contained) {
        (serde_json::Value::Object(c), serde_json::Value::Object(d)) => d.iter().all(|(k, v)| {
            c.get(k)
                .map(|cv| json_deep_contains(cv, v))
                .unwrap_or(false)
        }),
        (serde_json::Value::Array(c), serde_json::Value::Array(d)) => d
            .iter()
            .all(|e| c.iter().any(|ce| json_deep_contains(ce, e))),
        (serde_json::Value::Array(c), scalar) => {
            c.iter().any(|ce| json_deep_contains(ce, scalar))
        }
        (scalar_c, scalar_d) => scalar_c == scalar_d,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "datafusion-integration")]
    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    // ── json_get（`->`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_object_field() {
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":"b","c":2}"#), utf8("a")]).unwrap(),
            utf8(r#""b""#)
        );
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":"b","c":2}"#), utf8("c")]).unwrap(),
            utf8("2")
        );
        // 缺失键 → NULL
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":1}"#), utf8("z")]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_array_index() {
        // 下标 0 / 1
        assert_eq!(
            json_get_impl(&[utf8("[10,20,30]"), ScalarValue::Int64(Some(1))]).unwrap(),
            utf8("20")
        );
        // 越界 → NULL
        assert_eq!(
            json_get_impl(&[utf8("[10,20]"), ScalarValue::Int64(Some(9))]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 负下标 → NULL
        assert_eq!(
            json_get_impl(&[utf8("[10,20]"), ScalarValue::Int64(Some(-1))]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 对象上用下标 → NULL
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":1}"#), ScalarValue::Int64(Some(0))]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_nested_and_guards() {
        // 嵌套：`{"a":{"b":[1,2]}} -> 'a' -> 0` 等价：先取 a 再取 0
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":[1,2]}"#), utf8("a")]).unwrap(),
            utf8("[1,2]")
        );
        // 非法 JSON → NULL
        assert_eq!(
            json_get_impl(&[utf8("not json"), utf8("a")]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // NULL 首参 → NULL
        assert_eq!(
            json_get_impl(&[ScalarValue::Utf8(None), utf8("a")]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 守卫：参数数 / 类型
        assert!(json_get_impl(&[utf8("{}")]).is_err());
        assert!(json_get_impl(&[utf8("{}"), utf8("k"), utf8("x")]).is_err());
        assert!(json_get_impl(&[ScalarValue::Int64(Some(1)), utf8("k")]).is_err());
        // 第二参类型错（Utf8 / Utf8 之外）——Int64 合法，传 Bool 错误
        assert!(
            json_get_impl(&[utf8("{}"), ScalarValue::Boolean(Some(true))]).is_err()
        );
    }

    // ── json_get_text（`->>`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_text_scalar() {
        // 字符串去引号
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"a":"hello"}"#), utf8("a")]).unwrap(),
            utf8("hello")
        );
        // 数值原样
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"n":42}"#), utf8("n")]).unwrap(),
            utf8("42")
        );
        // 布尔 → true/false
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"b":true}"#), utf8("b")]).unwrap(),
            utf8("true")
        );
        // null → NULL
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"b":null}"#), utf8("b")]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 对象/数组 → JSON 文本
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"o":{"x":1}}"#), utf8("o")]).unwrap(),
            utf8(r#"{"x":1}"#)
        );
    }

    // ── json_path_get / json_path_get_text（`#>` / `#>>`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_path_get() {
        let v = r#"{"a":{"b":["foo","bar"]}}"#;
        // 花括号路径
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("{a,b,1}")]).unwrap(),
            utf8(r#""bar""#)
        );
        // 点形路径
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("a.b.0")]).unwrap(),
            utf8(r#""foo""#)
        );
        // 单段
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("a")]).unwrap(),
            utf8(r#"{"b":["foo","bar"]}"#)
        );
        // 缺失 → NULL
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("{a,z}")]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_path_get_text() {
        let v = r#"{"a":{"b":"hi"}}"#;
        assert_eq!(
            json_path_get_text_impl(&[utf8(v), utf8("{a,b}")]).unwrap(),
            utf8("hi")
        );
    }

    // ── json_contains（`@>`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_contains_object_subset() {
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":1,"b":2}"#), utf8(r#"{"a":1}"#)]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":1}"#), utf8(r#"{"a":2}"#)]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 递归
        assert_eq!(
            json_contains_impl(&[
                utf8(r#"{"a":{"x":1,"y":2}}"#),
                utf8(r#"{"a":{"x":1}}"#)
            ])
            .unwrap(),
            ScalarValue::Boolean(Some(true))
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_contains_array_membership() {
        assert_eq!(
            json_contains_impl(&[utf8("[1,2,3]"), utf8("[2,3]")]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        assert_eq!(
            json_contains_impl(&[utf8("[1,2,3]"), utf8("[2,9]")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 标量成员
        assert_eq!(
            json_contains_impl(&[utf8("[1,2,3]"), utf8("2")]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        // 对象 @> 标量 → false
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":"b"}"#), utf8(r#""b""#)]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_contains_null_and_guards() {
        // 任一 NULL → NULL
        assert_eq!(
            json_contains_impl(&[ScalarValue::Utf8(None), utf8("{}")]).unwrap(),
            ScalarValue::Boolean(None)
        );
        // 非法 JSON → NULL
        assert_eq!(
            json_contains_impl(&[utf8("bad"), utf8("{}")]).unwrap(),
            ScalarValue::Boolean(None)
        );
        // 守卫
        assert!(json_contains_impl(&[utf8("{}")]).is_err());
        assert!(json_contains_impl(&[utf8("{}"), ScalarValue::Int64(Some(1))]).is_err());
    }
}

#[cfg(feature = "datafusion-integration")]
mod udf_impl {
    use super::*;
    use datafusion::arrow::datatypes::DataType;

    type JsonFn = fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>;

    /// JSONB UDF 注册器：name + fn 指针 + 签名（返回类型由 name 推导）。
    /// 派生 `Debug/PartialEq/Eq/Hash` 以满足 `ScalarUDFImpl` 的 `DynEq + DynHash` 约束
    /// （与 `array_enum_uuid_functions.rs` 的 `ArrayUdf` 同款结构）。
    #[allow(unpredictable_function_pointer_comparisons)]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct JsonUdf {
        name: &'static str,
        func: JsonFn,
        signature: Signature,
    }

    impl JsonUdf {
        pub fn new(name: &'static str, func: JsonFn, signature: Signature) -> Self {
            JsonUdf {
                name,
                func,
                signature,
            }
        }
    }

    impl ScalarUDFImpl for JsonUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> datafusion::common::Result<DataType> {
            // 返回类型按 UDF 名推导：仅 `json_contains` 返回 Boolean，其余返回 Utf8。
            if self.name == "json_contains" {
                Ok(DataType::Boolean)
            } else {
                Ok(DataType::Utf8)
            }
        }
        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            let scalars: Vec<ScalarValue> = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>, DataFusionError>>()?;
            (self.func)(&scalars).map(ColumnarValue::Scalar)
        }
    }
}

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn json_get_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_get",
        json_get_impl,
        Signature::one_of(
            vec![
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Utf8]),
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Int64]),
            ],
            Volatility::Immutable,
        ),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_get_text_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_get_text",
        json_get_text_impl,
        Signature::one_of(
            vec![
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Utf8]),
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Int64]),
            ],
            Volatility::Immutable,
        ),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_path_get",
        json_path_get_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_text_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_path_get_text",
        json_path_get_text_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_contains_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_contains",
        json_contains_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}
