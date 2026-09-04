//! 共享辅助函数（原 adapters.rs 顶部 helpers，2026-09-05 plan46 拆分集中于此）。

use crate::hooks::HookCtx;
use std::sync::Arc;

// ── 辅助函数（原 leader_dml_hooks.rs，随旧 impl 一并内联至此）──────────

/// 取当前 Unix 秒（FreshnessHook 专用，避免直接依赖 sm9_auth::now_secs）。
///
/// crypto-gm 关闭时 sm9_auth 模块整体不编译，此处用纯系统时钟兜底。
#[cfg(feature = "crypto-gm")]
pub(crate) fn freshness_now_secs() -> u64 {
    crate::auth::sm9_auth::now_secs()
}
#[cfg(not(feature = "crypto-gm"))]
pub(crate) fn freshness_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// WalOpType → DsqpOperation 映射（授权检查需要 DsqpOperation）。
///
/// CreateTable 映射 ColumnarCreate（DSQP 层的建表写操作）——原先返回 None 会让
/// AuthzHook 对建表 fail-closed 拒绝（未知操作类型），导致 DDL 闸门（P0 修复）
/// 无法对建表做表级授权。
pub(super) fn map_wal_op_to_dsqp(
    op: &crate::storage::wal::WalOpType,
) -> Option<crate::protocol::DsqpOperation> {
    use crate::protocol::DsqpOperation;
    use crate::storage::wal::WalOpType;
    match op {
        WalOpType::Insert => Some(DsqpOperation::Insert),
        WalOpType::Update => Some(DsqpOperation::Update),
        WalOpType::Delete => Some(DsqpOperation::Delete),
        WalOpType::DropTable => Some(DsqpOperation::DropTable),
        WalOpType::CreateTable => Some(DsqpOperation::ColumnarCreate),
        _ => None,
    }
}

/// WalOpType → 审计操作字符串映射（只映射用户可见的 DML/DDL）。
pub(super) fn wal_op_to_audit_str(op: &crate::storage::wal::WalOpType) -> &'static str {
    use crate::storage::wal::WalOpType;
    match op {
        WalOpType::Insert => "insert",
        WalOpType::Update => "update",
        WalOpType::Delete => "delete",
        WalOpType::CreateTable => "create_table",
        WalOpType::DropTable => "drop_table",
        _ => "",
    }
}
/// D9：Old/New Value 公共捕获函数——审计钩子与 CDC 钩子共享，避免重复造轮子。
///
/// 在 `after_wal` 时机调用（WAL 已落盘、数据尚未被 apply 覆盖）：
/// - **Old Value**：从存储同步读（此刻旧值还在，时机天然正确）。读失败记 None（fail-open）。
/// - **New Value**：从 `ctx.values`（leader_dml 已传入）。Delete 无新值。
///
/// 返回 `(Option<old>, Option<new>)`，调用方按需使用。
pub(crate) fn capture_old_new(
    ctx: &HookCtx,
    storage: &Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
    use crate::storage::wal::WalOpType;
    // Old Value：此刻数据还没被 apply 覆盖，get 拿到的是即将被覆盖的旧值。
    let old_value = match storage.get(&ctx.table, ctx.key) {
        Ok(Some(row)) => Some(row_to_json_value(&row)),
        _ => None,
    };
    // New Value：Insert/Update 有新值（从 ctx.values）；Delete 无新值。
    let new_value = if ctx.op_type == WalOpType::Delete {
        None
    } else {
        ctx.values.as_ref().map(|v| values_to_json_value(v))
    };
    (old_value, new_value)
}

/// Row → serde_json::Value（Object，字段名→值）。
fn row_to_json_value(row: &crate::storage::pks_backend::Row) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (i, name) in row.field_names.iter().enumerate() {
        if let Some(val) = row.values.get(i) {
            map.insert(name.clone(), val.to_json_value());
        }
    }
    serde_json::Value::Object(map)
}

/// &[CompactValue] → serde_json::Value（按 entity_graph 字段名映射；无 schema 时用 index_0, index_1...）。
fn values_to_json_value(
    values: &[crate::storage::pks_backend::types::CompactValue],
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (i, val) in values.iter().enumerate() {
        map.insert(format!("col_{}", i), val.to_json_value());
    }
    serde_json::Value::Object(map)
}
