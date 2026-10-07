//! MySQL 咨询锁 UDF（GET_LOCK / RELEASE_LOCK）—— ③ 收编（2026-10-08）。
//!
//! 简化单会话语义：进程级 `Mutex<HashSet<String>>` 记录已持锁名。
//! SLT 跑批为单进程串行会话，以下行为正确：
//! - `GET_LOCK(name, timeout)`：未持 → 获取并返回 1；已持（同名） → 返回 0（争用）。
//! - `RELEASE_LOCK(name)`：已持 → 释放并返回 1；未持 → 返回 0。
//! 多会话并发争用 / `timeout` 真实阻塞语义未实现（SLT 不涉及，且 DataFusion
//! UDF 为无状态函数，无法跨语句持会话状态而不引入进程级全局量）。

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use datafusion::arrow::datatypes::DataType;
use datafusion::common::{DataFusionError, Result, ScalarValue};
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
};

/// 进程级已持锁集合（GET_LOCK/RELEASE_LOCK 共享）。
static HELD_LOCKS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

#[cfg(feature = "datafusion-integration")]
pub fn get_lock_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(GetLockUdf::new())
}

#[cfg(feature = "datafusion-integration")]
pub fn release_lock_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(ReleaseLockUdf::new())
}

/// 取第 0 个参数的字符串值（NULL → None）。
fn str_arg(v: &ScalarValue) -> Option<String> {
    match v {
        ScalarValue::Utf8(Some(s)) => Some(s.clone()),
        ScalarValue::LargeUtf8(Some(s)) => Some(s.clone()),
        _ => None,
    }
}

/// GET_LOCK 实际逻辑（name, _timeout）→ 1 已获取 / 0 争用 / NULL 入参非法。
fn get_lock_impl(name: &ScalarValue) -> Option<i64> {
    let name = str_arg(name)?;
    if name.is_empty() {
        return None;
    }
    let mut held = HELD_LOCKS.lock().unwrap();
    if held.contains(&name) {
        Some(0) // 同名已持（单会话视争用）
    } else {
        held.insert(name);
        Some(1)
    }
}

/// RELEASE_LOCK 实际逻辑（name）→ 1 已释放 / 0 未持 / NULL 入参非法。
fn release_lock_impl(name: &ScalarValue) -> Option<i64> {
    let name = str_arg(name)?;
    if name.is_empty() {
        return None;
    }
    let mut held = HELD_LOCKS.lock().unwrap();
    if held.remove(&name) {
        Some(1)
    } else {
        Some(0)
    }
}

/// 逐行应用 `f` 的通用标量/数组分发（与 bin.rs 同口径）。
fn apply_per_row(
    args: ScalarFunctionArgs,
    f: impl Fn(&[ScalarValue]) -> Option<i64>,
) -> Result<ColumnarValue> {
    let n_args = args.args.len();
    if n_args == 0 {
        return Err(DataFusionError::Execution(
            "lock function requires at least 1 argument".into(),
        ));
    }
    // 以第一个数组参数的长度决定行数；全标量则单行。
    let first = args.args.first().cloned().unwrap_or(ColumnarValue::Scalar(
        ScalarValue::Utf8(None),
    ));
    let n = match &first {
        ColumnarValue::Scalar(_) => 1,
        ColumnarValue::Array(arr) => arr.len(),
    };
    let mut out: Vec<Option<i64>> = Vec::with_capacity(n);
    for i in 0..n {
        // 逐参数取第 i 行（标量则复用）。
        let row: Vec<ScalarValue> = args
            .args
            .iter()
            .map(|a| match a {
                ColumnarValue::Scalar(s) => s.clone(),
                ColumnarValue::Array(arr) => {
                    ScalarValue::try_from_array(arr, i).unwrap_or(ScalarValue::Null)
                }
            })
            .collect();
        out.push(f(&row));
    }
    if matches!(first, ColumnarValue::Scalar(_)) {
        Ok(ColumnarValue::Scalar(ScalarValue::Int64(out.into_iter().next().flatten())))
    } else {
        Ok(ColumnarValue::Array(std::sync::Arc::new(
            datafusion::arrow::array::Int64Array::from(out),
        )))
    }
}

#[derive(Debug, Hash, PartialEq, Eq)]
struct GetLockUdf {
    signature: Signature,
}
#[derive(Debug, Hash, PartialEq, Eq)]
struct ReleaseLockUdf {
    signature: Signature,
}

impl GetLockUdf {
    fn new() -> Self {
        // 两参（name, timeout）；timeout 不参与逻辑（不真实阻塞）。
        GetLockUdf {
            signature: Signature::variadic_any(Volatility::Volatile),
        }
    }
}
impl ReleaseLockUdf {
    fn new() -> Self {
        ReleaseLockUdf {
            signature: Signature::variadic_any(Volatility::Volatile),
        }
    }
}

impl Default for GetLockUdf {
    fn default() -> Self {
        Self::new()
    }
}
impl Default for ReleaseLockUdf {
    fn default() -> Self {
        Self::new()
    }
}

impl ScalarUDFImpl for GetLockUdf {
    fn name(&self) -> &str {
        "get_lock"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Int64)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        apply_per_row(args, |row| get_lock_impl(row.first().unwrap_or(&ScalarValue::Null)))
    }
}

impl ScalarUDFImpl for ReleaseLockUdf {
    fn name(&self) -> &str {
        "release_lock"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Int64)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        apply_per_row(args, |row| {
            release_lock_impl(row.first().unwrap_or(&ScalarValue::Null))
        })
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod lock_tests {
    use super::*;
    use datafusion::arrow::array::{Array, ArrayRef, Int64Array, StringArray};
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
    use std::sync::Arc;

    fn invoke_scalar(udf: &dyn ScalarUDFImpl, args: Vec<ScalarValue>) -> Option<i64> {
        let cv = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: args.into_iter().map(ColumnarValue::Scalar).collect(),
                arg_fields: vec![],
                number_rows: 1,
                return_field: Arc::new(datafusion::arrow::datatypes::Field::new(
                    "o",
                    DataType::Int64,
                    true,
                )),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke");
        match cv {
            ColumnarValue::Scalar(ScalarValue::Int64(v)) => v,
            other => panic!("expected Int64 scalar, got {other:?}"),
        }
    }

    #[test]
    fn get_then_release_acquire() {
        // 进程级全局量：先确保干净。
        HELD_LOCKS.lock().unwrap().clear();
        let g = GetLockUdf::new();
        let r = ReleaseLockUdf::new();
        assert_eq!(invoke_scalar(&g, vec![ScalarValue::Utf8(Some("k1".into()))]), Some(1));
        // 同名再获取 → 争用 0
        assert_eq!(invoke_scalar(&g, vec![ScalarValue::Utf8(Some("k1".into()))]), Some(0));
        // 释放 → 1
        assert_eq!(invoke_scalar(&r, vec![ScalarValue::Utf8(Some("k1".into()))]), Some(1));
        // 释放未持 → 0
        assert_eq!(invoke_scalar(&r, vec![ScalarValue::Utf8(Some("k1".into()))]), Some(0));
        HELD_LOCKS.lock().unwrap().clear();
    }

    #[test]
    fn null_name_returns_null() {
        let g = GetLockUdf::new();
        assert_eq!(invoke_scalar(&g, vec![ScalarValue::Utf8(None)]), None);
    }

    #[test]
    fn array_path_per_row() {
        let g = GetLockUdf::new();
        HELD_LOCKS.lock().unwrap().clear();
        let names: ArrayRef = Arc::new(StringArray::from(vec![
            Some("a".to_string()),
            Some("a".to_string()),
            Some("b".to_string()),
        ]));
        let out = g
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![ColumnarValue::Array(names)],
                arg_fields: vec![],
                number_rows: 3,
                return_field: Arc::new(datafusion::arrow::datatypes::Field::new(
                    "o",
                    DataType::Int64,
                    true,
                )),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke");
        if let ColumnarValue::Array(a) = out {
            let ia = a.as_any().downcast_ref::<Int64Array>().expect("i64");
            assert_eq!(ia.value(0), 1); // 新获取
            assert_eq!(ia.value(1), 0); // 同名争用
            assert_eq!(ia.value(2), 1); // 另一名
        } else {
            panic!("array 入参必须产 array");
        }
        HELD_LOCKS.lock().unwrap().clear();
    }
}
