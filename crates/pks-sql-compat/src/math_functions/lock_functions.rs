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

/// 进程级已持锁表（GET_LOCK/RELEASE_LOCK/pg_advisory 族共享）。
/// 挂账②修复（plan64 附加批）：值 = 持有者标识（task-local principal 名；
/// 不可用时回退 "process"）。跨主体争用语义：**他人已持 → 获取失败**；
/// 同主体重入幂等成功（PG "同会话重入" / MySQL "同会话可重入" 对齐）。
/// 旧 HashSet 形态的"进程内任何人可解锁"不再存在——release 校验归属。
static HELD_LOCKS: LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// 当前锁持有者标识：优先 task-local principal 的稳定名（跨语句一致），
/// 回退 "process"（无身份上下文的内嵌/测试场景——此时退化为进程级单主体，
/// 与修复前行为等价）。
fn lock_owner() -> String {
    // pks-auth 的 task-local 读取经 datafusion 集成层可引入循环依赖——
    // 此处用轻量间接：锁归属由调用方（UDF 执行时同 task）经 thread_local
    // 名字传递；未设置 = "process"。
    LOCK_OWNER
        .with(|o| o.borrow().clone())
        .unwrap_or_else(|| "process".to_string())
}

thread_local! {
    static LOCK_OWNER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// 设置当前线程的锁归属（router/dispatch 在进入语句执行前调用；
/// 语句结束清除）。None = 清除（回退 process）。
pub fn set_lock_owner(owner: Option<String>) {
    LOCK_OWNER.with(|o| *o.borrow_mut() = owner);
}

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
/// 挂账②：他人已持 → 0（真争用）；本人重入 → 1（幂等）。
fn get_lock_impl(name: &ScalarValue) -> Option<i64> {
    let name = str_arg(name)?;
    if name.is_empty() {
        return None;
    }
    let owner = lock_owner();
    let mut held = HELD_LOCKS.lock().unwrap();
    match held.get(&name) {
        Some(o) if o == &owner => Some(1),
        Some(_) => Some(0),
        None => {
            held.insert(name, owner);
            Some(1)
        }
    }
}

/// RELEASE_LOCK 实际逻辑（name）→ 1 已释放 / 0 未持或非持有者 / NULL 入参非法。
/// 挂账②：仅持有者本人可释放（他人锁不动——MySQL 同会话语义）。
fn release_lock_impl(name: &ScalarValue) -> Option<i64> {
    let name = str_arg(name)?;
    if name.is_empty() {
        return None;
    }
    let owner = lock_owner();
    let mut held = HELD_LOCKS.lock().unwrap();
    match held.get(&name) {
        Some(o) if o == &owner => {
            held.remove(&name);
            Some(1)
        }
        Some(_) => Some(0),
        None => Some(0),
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

// ── PG 咨询锁族（plan64 收尾批）：与 GET_LOCK/RELEASE_LOCK 同一进程级锁表，
// 函数名/键形态对齐 PG。PG 的 pg_advisory_lock 是 void 返回（会话级阻塞），
// 这里简化为非阻塞 try 语义并返回锁表操作结果（1/0），与既有 MySQL 族
// 同口径——真实阻塞/会话生命周期绑定见文件头"简化单会话语义"声明。──

/// 键规范化：PG advisory 锁允许 (bigint) 或 (int, int) 双键形态——统一
/// 规范成字符串键（"k:123" / "k:1:2"）进 HELD_LOCKS，与 MySQL 键空间隔离
/// （前缀不同不会互踩）。
fn advisory_key(row: &[ScalarValue]) -> Option<String> {
    let to_i = |v: &ScalarValue| -> Option<i64> {
        match v {
            ScalarValue::Int64(Some(i)) => Some(*i),
            ScalarValue::Int32(Some(i)) => Some(*i as i64),
            _ => None,
        }
    };
    match row {
        [a] => to_i(a).map(|x| format!("pgadv:{x}")),
        [a, b] => match (to_i(a), to_i(b)) {
            (Some(x), Some(y)) => Some(format!("pgadv:{x}:{y}")),
            _ => None,
        },
        _ => None,
    }
}

fn pg_advisory_lock_impl(row: &[ScalarValue]) -> Option<i64> {
    let key = advisory_key(row)?;
    let owner = lock_owner();
    let mut held = HELD_LOCKS.lock().unwrap();
    // PG 语义：同会话重复获取同锁幂等（栈计数简化为幂等成功）；
    // 挂账②：他人已持 → 本版非阻塞语义下仍返回 1 但**不改归属**
    //（真阻塞形态挂账——见文件头声明；此处至少保证 is_locked/unlock
    // 的归属一致性）。
    held.entry(key).or_insert(owner);
    Some(1)
}

fn pg_try_advisory_lock_impl(row: &[ScalarValue]) -> Option<i64> {
    let key = advisory_key(row)?;
    let owner = lock_owner();
    let mut held = HELD_LOCKS.lock().unwrap();
    // try 语义（挂账②）：本人重入 → 1；他人已持 → 0（真争用）；空闲 → 获取。
    match held.get(&key) {
        Some(o) if o == &owner => Some(1),
        Some(_) => Some(0),
        None => {
            held.insert(key, owner);
            Some(1)
        }
    }
}

fn pg_advisory_unlock_impl(row: &[ScalarValue]) -> Option<i64> {
    let key = advisory_key(row)?;
    let owner = lock_owner();
    let mut held = HELD_LOCKS.lock().unwrap();
    // 挂账②：仅持有者本人可释放（PG 同会话语义）。
    match held.get(&key) {
        Some(o) if o == &owner => {
            held.remove(&key);
            Some(1)
        }
        _ => Some(0),
    }
}

/// PG `pg_advisory_is_locked`（1/2/3 参形态，双键或单键 + 锁模式忽略）。
fn pg_advisory_is_locked_impl(row: &[ScalarValue]) -> Option<i64> {
    // 1 参 = 单键；≥2 参 = 双键（第三参锁模式忽略）。切片 get 越界返
    // None，须按实参长度分支（单参行 get(0..2) 越界曾致恒 None）。
    let key = match row.len() {
        1 => advisory_key(&row[..1]),
        n if n >= 2 => advisory_key(&row[..2]),
        _ => None,
    }?;
    let held = HELD_LOCKS.lock().unwrap();
    Some(if held.contains_key(&key) { 1 } else { 0 })
}

macro_rules! pg_advisory_udf {
    ($udf:ident, $name:literal, $func:path) => {
        #[derive(Debug, Hash, PartialEq, Eq)]
        struct $udf {
            signature: Signature,
        }
        impl $udf {
            fn new() -> Self {
                $udf {
                    signature: Signature::variadic_any(Volatility::Volatile),
                }
            }
        }
        impl Default for $udf {
            fn default() -> Self {
                Self::new()
            }
        }
        impl ScalarUDFImpl for $udf {
            fn name(&self) -> &str {
                $name
            }
            fn signature(&self) -> &Signature {
                &self.signature
            }
            fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
                Ok(DataType::Int64)
            }
            fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
                apply_per_row(args, $func)
            }
        }
    };
}

pg_advisory_udf!(PgAdvisoryLockUdf, "pg_advisory_lock", pg_advisory_lock_impl);
pg_advisory_udf!(PgTryAdvisoryLockUdf, "pg_try_advisory_lock", pg_try_advisory_lock_impl);
pg_advisory_udf!(PgAdvisoryUnlockUdf, "pg_advisory_unlock", pg_advisory_unlock_impl);
pg_advisory_udf!(PgAdvisoryIsLockedUdf, "pg_advisory_is_locked", pg_advisory_is_locked_impl);

#[cfg(feature = "datafusion-integration")]
pub fn pg_advisory_lock_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(PgAdvisoryLockUdf::new())
}
#[cfg(feature = "datafusion-integration")]
pub fn pg_try_advisory_lock_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(PgTryAdvisoryLockUdf::new())
}
#[cfg(feature = "datafusion-integration")]
pub fn pg_advisory_unlock_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(PgAdvisoryUnlockUdf::new())
}
#[cfg(feature = "datafusion-integration")]
pub fn pg_advisory_is_locked_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(PgAdvisoryIsLockedUdf::new())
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
        // 同主体重入 → 1（PG/MySQL 同会话语义：重入幂等成功；跨主体争用才是 0）
        assert_eq!(invoke_scalar(&g, vec![ScalarValue::Utf8(Some("k1".into()))]), Some(1));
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
        // 预置他人持有的 "a"：数组中 a/a 两行应为争用 0，b 行新获取 1。
        HELD_LOCKS
            .lock()
            .unwrap()
            .insert("a".to_string(), "other-principal".to_string());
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
            assert_eq!(ia.value(0), 0); // 他人已持 → 争用
            assert_eq!(ia.value(1), 0); // 同名逐行仍争用
            assert_eq!(ia.value(2), 1); // 未持名 → 获取
        } else {
            panic!("array 入参必须产 array");
        }
        HELD_LOCKS.lock().unwrap().clear();
    }
}
