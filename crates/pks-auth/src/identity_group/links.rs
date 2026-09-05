//! `__pks_identity_links` 系统表——组员关系定义与超管 DML + 全局门面。

use std::sync::Arc;

use serde_json::Value;

use super::IdentityGroupRegistry;
use std::collections::HashMap;

use super::{Principal, principal_context};
use super::SYS_IDENTITY_LINKS;

// ── 系统表定义与持久化（`__foreign_tables` 先例）─────────────────────────

/// 判断错误是否表示"表/命名空间不存在"。
/// - bitcask scan：`StorageError("namespace not found: X")` 或 `TableNotFound`；
/// - pax scan/insert：`StorageError("表 X 不存在")`（backend_helpers.rs do_scan）。
///
/// 本地复制（datafusion::mapping_engine::is_table_missing 同语义 + pax 形态）——
/// auth 模块不得依赖 feature 门控的 datafusion 模块。
pub(super) fn is_table_missing(e: &pks_common::error::PksError) -> bool {
    match e {
        pks_common::error::PksError::TableNotFound(_) => true,
        pks_common::error::PksError::StorageError(msg) => {
            // PaxBackend scan 对未建表回 "table X not found"（TableNotFound 在
            // storage 层被拍平成 StorageError 的口径——见 AUDIT-SOP 拍平清零；
            // user_registry::is_table_missing 同款匹配）
            msg.contains("namespace not found")
                || msg.contains("不存在")
                || (msg.contains("table ") && msg.contains(" not found"))
        }
        _ => false,
    }
}

/// agent_id → 稳定行 key（SipHash，同 `__foreign_tables` 键策略——字符串 key
/// 防 anagram 碰撞）。本地实现：`std` SipHasher13（datafusion::mapping_engine::
/// stable_str_key 同算法语义，本地复制避免 feature 依赖）。
/// 当前 Unix 秒（validity 窗口判定用；纯系统时钟）。
pub(super) fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(super) fn stable_str_key(name: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

/// `__pks_identity_links` 表定义（主键 agent_id 的稳定哈希，2 个字段）。
pub fn identity_links_entity_def() -> pks_common::entity::EntityDef {
    use pks_common::entity::field::{FieldDef, FieldType};
    pks_common::entity::EntityDef {
        table_name: SYS_IDENTITY_LINKS.into(),
        fields: vec![
            FieldDef {
                name: "agent_id".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保系统表存在（幂等，首次部署建表）。
///
/// **走 storage 层直建 + entity_graph 补注册**（`ensure_audit_log_table` 先例），
/// 不走 `PksDb::create_table`——后者是用户 DDL 入口：会注入 `_pks_uid` 等
/// 系统列、触发审计，且对 `__` 前缀名执行 B9 用户面校验（拒绝）。storage
/// 层校验是系统白名单变体（`validate_table_name_system`），凭精确表名放行。
/// 本表无外键，无需注册 relation_graph。
pub fn ensure_identity_links_table(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> pks_common::error::PksResult<()> {
    match storage.scan(SYS_IDENTITY_LINKS) {
        Ok(_) => Ok(()),
        Err(e) if is_table_missing(&e) => {
            let entity = identity_links_entity_def();
            storage.create_table(&entity)?;
            // 补注册 PksDb 侧 entity_graph（storage 层建表只注册 storage 自己的）
            entity_graph.insert(entity.table_name.clone(), entity);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 超管 DML：注册 agent→user 映射（写穿内存注册表 + 系统表，upsert 语义）。
///
/// 非超管调用直接拒绝（映射是组可见性的信任根，不能自证）。
/// key 用 agent_id 的稳定哈希（SipHash，同 `__foreign_tables` 键策略——
/// 字符串 key 防碰撞）。
pub fn link_identity(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
    registry: &IdentityGroupRegistry,
    agent_id: &str,
    user_id: &str,
) -> pks_common::error::PksResult<()> {
    let p = principal_context::current();
    if !p.as_ref().is_some_and(|p| p.is_super_admin()) {
        return Err(pks_common::error::PksError::PermissionDenied(
            "身份组映射管理仅超管可用（agent 不能自证归属）".into(),
        ));
    }
    if agent_id.is_empty() || user_id.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            "agent_id/user_id 不得为空".into(),
        ));
    }
    ensure_identity_links_table(storage, entity_graph)?;
    let key = stable_str_key(agent_id);
    let values: HashMap<String, Value> = HashMap::from([
        ("agent_id".into(), Value::String(agent_id.into())),
        ("user_id".into(), Value::String(user_id.into())),
    ]);
    storage.insert(SYS_IDENTITY_LINKS, key, values)?;
    registry.link(agent_id, user_id);
    Ok(())
}

/// 超管 DML：解除映射（内存 + 系统表行删除）。幂等：未知 agent_id 也 Ok。
pub fn unlink_identity(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    registry: &IdentityGroupRegistry,
    agent_id: &str,
) -> pks_common::error::PksResult<()> {
    let p = principal_context::current();
    if !p.as_ref().is_some_and(|p| p.is_super_admin()) {
        return Err(pks_common::error::PksError::PermissionDenied(
            "身份组映射管理仅超管可用（agent 不能自证归属）".into(),
        ));
    }
    registry.unlink(agent_id);
    if let Ok(rows) = storage.scan(SYS_IDENTITY_LINKS) {
        use pks_common::value::CompactValue;
        for row in rows {
            let is_target = row
                .field_names
                .iter()
                .zip(row.values.iter())
                .find(|(k, _)| k.as_str() == "agent_id")
                .and_then(|(_, v)| match v {
                    CompactValue::SmallStr(s) => Some(s.as_str() == agent_id),
                    CompactValue::String(s) => Some(s == agent_id),
                    _ => None,
                })
                .unwrap_or(false);
            if is_target {
                storage.delete(SYS_IDENTITY_LINKS, row.key)?;
            }
        }
    }
    Ok(())
}

/// 进程级注册表实例（owner 读侧判定在自由函数/钩子里取用，executor 与
/// PksDb API 共享同一份；`__foreign_tables` 的 DashMap 同为进程级先例）。
pub fn global_registry() -> Arc<IdentityGroupRegistry> {
    static REG: once_cell::sync::Lazy<Arc<IdentityGroupRegistry>> =
        once_cell::sync::Lazy::new(|| Arc::new(IdentityGroupRegistry::new()));
    Arc::clone(&REG)
}

/// 便捷读取：当前 task-local principal 的身份组（无 principal → 空 Vec，
/// 调用方 fail-closed 语义不变——决策层 None 分支先于本函数生效）。
pub fn current_owners() -> Vec<String> {
    match principal_context::current() {
        Some(p) => global_registry().owners_of(&p),
        None => Vec::new(),
    }
}
