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

/// `jsonb_set`（plan62 F-01，指纹 jsonb_set 20 条）：target 中按路径替换值。
/// PG 口径：路径缺失且 create_missing=true 时创建；4 参省略 = create_missing
/// 默认 true。返回 JSON 文本（Utf8 承载口径与 json_get 家族一致）；路径为空
/// 或非法 JSON → NULL。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_set_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 3 && args.len() != 4 {
        return Err(exec_error("jsonb_set requires 3 or 4 arguments".to_string()));
    }
    let ScalarValue::Utf8(Some(target)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Some(new_val) = scalar_to_json(&args[2]) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let create_missing = match args.get(3) {
        Some(ScalarValue::Boolean(Some(b))) => *b,
        Some(ScalarValue::Utf8(Some(s))) => !matches!(s.to_ascii_lowercase().as_str(), "false" | "f" | "0"),
        _ => true,
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(target) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    if segs.is_empty() {
        return Ok(ScalarValue::Utf8(None));
    }
    match set_path(&mut root, &segs, new_val, create_missing) {
        Ok(()) => Ok(ScalarValue::Utf8(Some(
            serde_json::to_string(&root).unwrap_or_default(),
        ))),
        Err(_) => Ok(ScalarValue::Utf8(Some(target.clone()))), // 路径不可达且不建 → 原样返回（PG 口径）
    }
}

/// `jsonb_insert`（plan62 F-01，指纹 jsonb_insert 21 条）：键不存在才插入；
/// 键已存在 → 原样返回（PG jsonb_insert 对象键语义）。4 参 insert_after 数组
/// 面从简（数组面按尾插），对对象键面与 PG 一致。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_insert_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 3 && args.len() != 4 {
        return Err(exec_error("jsonb_insert requires 3 or 4 arguments".to_string()));
    }
    let ScalarValue::Utf8(Some(target)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Some(new_val) = scalar_to_json(&args[2]) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(target) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    if segs.is_empty() {
        return Ok(ScalarValue::Utf8(None));
    }
    // 叶键已存在 → 原样返回（不覆盖，与 jsonb_set 的区别）
    if navigate(&root, &segs).is_some() {
        return Ok(ScalarValue::Utf8(Some(target.clone())));
    }
    match set_path(&mut root, &segs, new_val, true) {
        Ok(()) => Ok(ScalarValue::Utf8(Some(
            serde_json::to_string(&root).unwrap_or_default(),
        ))),
        Err(_) => Ok(ScalarValue::Utf8(Some(target.clone()))),
    }
}

/// 标量 → JSON 值（jsonb_set/new_value 入参）：Utf8 文本按 JSON 解析（数/
/// 串/对象/数组字面量皆可），解析失败按 JSON 字符串字面量。
#[cfg(feature = "datafusion-integration")]
fn scalar_to_json(sv: &ScalarValue) -> Option<serde_json::Value> {
    match sv {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(
            serde_json::from_str::<serde_json::Value>(s)
                .unwrap_or_else(|_| serde_json::Value::String(s.clone())),
        ),
        ScalarValue::Int8(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Int16(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Int32(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Int64(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Float64(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Boolean(Some(x)) => Some(serde_json::json!(*x)),
        _ => None,
    }
}

/// 可变路径写入：沿路径建中间对象（create_missing 时），尾段赋值。
/// 路径为 Index 且目标是数组 → 下标赋值/尾插（越界尾插）；Key 写对象键。
#[cfg(feature = "datafusion-integration")]
fn set_path(
    cur: &mut serde_json::Value,
    segs: &[PathSeg],
    val: serde_json::Value,
    create_missing: bool,
) -> Result<(), ()> {
    if segs.is_empty() {
        *cur = val;
        return Ok(());
    }
    let (head, rest) = segs.split_first().expect("segs 非空");
    match head {
        PathSeg::Key(k) => {
            if !cur.is_object() {
                if create_missing {
                    *cur = serde_json::json!({});
                } else {
                    return Err(());
                }
            }
            let obj = cur.as_object_mut().ok_or(())?;
            // create_missing=false 且键缺失 → Err（调用方原样返回，PG 口径）
            if !obj.contains_key(k) && !create_missing {
                return Err(());
            }
            let entry = obj.entry(k.clone()).or_insert_with(|| {
                if rest.is_empty() {
                    serde_json::Value::Null
                } else {
                    serde_json::json!({})
                }
            });
            if !rest.is_empty() && !entry.is_object() {
                if create_missing {
                    *entry = serde_json::json!({});
                } else {
                    return Err(());
                }
            }
            set_path(entry, rest, val, create_missing)
        }
        PathSeg::Index(i) => {
            if *i < 0 {
                return Err(());
            }
            let idx = *i as usize;
            if !cur.is_array() && create_missing {
                *cur = serde_json::json!([]);
            }
            let arr = cur.as_array_mut().ok_or(())?;
            while arr.len() <= idx {
                arr.push(serde_json::Value::Null);
            }
            set_path(&mut arr[idx], rest, val, create_missing)
        }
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

/// `jsonb_set` UDF（plan62 F-01）：JSON 文本承载，3/4 参（create_missing 可选）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_set_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_set",
        jsonb_set_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_insert` UDF（plan62 F-01）：键不存在才插入。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_insert_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_insert",
        jsonb_insert_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod plan62_jsonb_set_tests {
    use super::*;
    use datafusion::common::ScalarValue;

    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    fn out(v: ScalarValue) -> Option<String> {
        match v {
            ScalarValue::Utf8(s) => s,
            _ => None,
        }
    }

    /// jsonb_set 值级锚定（PG jsonb_set 语义手工锚定）：
    /// - 已有键替换：'{"a":1}' + path '{a}' + 2 → '{"a":2}'
    /// - 缺失键创建（默认 create_missing=true）：+ path '{b}' → '{"a":1,"b":3}'
    /// - 嵌套路径：'{"a":{"x":1}}' + '{a,x}' + 9 → '{"a":{"x":9}}'
    /// - 路径不可达且不建（create_missing=false）→ 原样返回
    #[test]
    fn jsonb_set_anchored() {
        assert_eq!(
            out(jsonb_set_impl(&[utf8(r#"{"a":1}"#), utf8("{a}"), utf8("2")]).unwrap()),
            Some(r#"{"a":2}"#.to_string()),
            "已有键替换"
        );
        assert_eq!(
            out(jsonb_set_impl(&[utf8(r#"{"a":1}"#), utf8("{b}"), utf8("3")]).unwrap()),
            Some(r#"{"a":1,"b":3}"#.to_string()),
            "缺失键创建"
        );
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"a":{"x":1}}"#),
                utf8("{a,x}"),
                utf8("9")
            ])
            .unwrap()),
            Some(r#"{"a":{"x":9}}"#.to_string()),
            "嵌套路径替换"
        );
        // create_missing=false + 缺失路径 → 原样
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"a":1}"#),
                utf8("{zz}"),
                utf8("0"),
                ScalarValue::Boolean(Some(false))
            ])
            .unwrap()),
            Some(r#"{"a":1}"#.to_string()),
            "不建 → 原样返回"
        );
    }

    /// jsonb_insert 值级锚定（键存在不覆盖、键缺失插入）：
    /// - 已有键 → 原样返回
    /// - 缺失键 → 插入
    #[test]
    fn jsonb_insert_anchored() {
        assert_eq!(
            out(jsonb_insert_impl(&[utf8(r#"{"a":1}"#), utf8("{a}"), utf8("9")]).unwrap()),
            Some(r#"{"a":1}"#.to_string()),
            "键存在不覆盖"
        );
        assert_eq!(
            out(jsonb_insert_impl(&[utf8(r#"{"a":1}"#), utf8("{b}"), utf8("5")]).unwrap()),
            Some(r#"{"a":1,"b":5}"#.to_string()),
            "键缺失插入"
        );
    }
}
