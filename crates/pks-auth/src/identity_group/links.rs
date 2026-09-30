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
            pks_common::i18n::msg(
                "identity link management is super-admin only (agents cannot self-attest ownership)",
                &[],
            ),
        ));
    }
    if agent_id.is_empty() || user_id.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            pks_common::i18n::msg("agent_id/user_id must not be empty", &[]),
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
            pks_common::i18n::msg(
                "identity link management is super-admin only (agents cannot self-attest ownership)",
                &[],
            ),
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

#[cfg(test)]
mod link_pure_tests {
    use super::*;
    use crate::identity_group::IdentityGroupRegistry;
    use pks_common::principal::Principal;

    // === is_table_missing 判定矩阵 ===

    #[test]
    fn table_missing_detection_matrix() {
        use pks_common::error::PksError;
        // 变体直判
        assert!(is_table_missing(&PksError::TableNotFound("t".into())));
        // StorageError 拍平口径三形态
        assert!(is_table_missing(&PksError::StorageError("namespace not found: x".into())));
        assert!(is_table_missing(&PksError::StorageError("表 t 不存在".into())));
        assert!(is_table_missing(&PksError::StorageError("table t not found".into())));
        // 非缺表错误
        assert!(!is_table_missing(&PksError::StorageError("disk full".into())));
        assert!(!is_table_missing(&PksError::ValidationError("v".into())));
    }

    // === stable_str_key ===

    #[test]
    fn str_key_deterministic_nonnegative_distinct() {
        let a = stable_str_key("agent-1");
        assert_eq!(a, stable_str_key("agent-1"), "同名同 key");
        assert_ne!(a, stable_str_key("agent-2"), "异名异 key");
        assert!(a > 0);
        // anagram 防碰撞是键策略卖点
        assert_ne!(stable_str_key("abc"), stable_str_key("bac"));
    }

    // === now_unix_secs 合理性 ===

    #[test]
    fn now_unix_secs_sane() {
        let t = now_unix_secs();
        // 2026 年 Unix 秒约 1.78e9；容差放到 1.7e9~2.0e9 防时钟边界
        assert!(t > 1_700_000_000 && t < 2_000_000_000, "时间戳异常：{t}");
    }

    // === identity_links_entity_def 形状 ===

    #[test]
    fn links_entity_def_shape() {
        let def = identity_links_entity_def();
        assert_eq!(def.table_name, super::SYS_IDENTITY_LINKS);
        assert_eq!(def.fields.len(), 2);
        let names: Vec<&str> = def.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["agent_id", "user_id"]);
    }

    // === link_active_at 时间窗语义（经 registry API 驱动）===

    #[test]
    fn link_active_window_semantics() {
        let reg = IdentityGroupRegistry::new();
        reg.link("a1", "user1");

        // 无窗口属性 = 永久有效
        assert!(reg.link_active_at("a1", 0));
        assert!(reg.link_active_at("a1", 1_999_999_999));

        // start 窗口：now < start → 失效
        reg.set_attr("a1", "validity_start", "1000");
        assert!(!reg.link_active_at("a1", 999), "窗口前无效");
        assert!(reg.link_active_at("a1", 1000), "start 含边界");

        // end 窗口：now > end → 失效
        reg.set_attr("a1", "validity_end", "2000");
        assert!(reg.link_active_at("a1", 2000), "end 含边界");
        assert!(!reg.link_active_at("a1", 2001), "窗口后无效");

        // 非数字属性值 → parse 失败按无窗口处理（不 panic）
        reg.set_attr("a1", "validity_end", "garbage");
        assert!(reg.link_active_at("a1", 1_999_999_999), "坏值按永久有效");
    }

    // === owners_of 组语义（核心判定）===

    #[test]
    fn owners_of_lone_principal_is_self() {
        let reg = IdentityGroupRegistry::new();
        let p = Principal::super_admin("solo");
        let owners = reg.owners_of(&p);
        assert_eq!(owners.len(), 1, "孤立主体只含自身");
        assert!(owners[0].ends_with(":solo") || owners[0] == "solo", "含自身 id：{owners:?}");
    }

    #[test]
    fn owners_of_agent_sees_user_and_siblings() {
        let reg = IdentityGroupRegistry::new();
        // user1 名下挂两个 agent
        reg.link("agent-a", "user1");
        reg.link("agent-b", "user1");

        let p = Principal::super_admin("agent-a");
        let owners = reg.owners_of(&p);
        // 组 = {user1, agent-b, agent-a}（同一等价类）
        assert_eq!(owners.len(), 3, "agent 应看到 user + 兄弟 agent + 自身：{owners:?}");
        let flat = owners.join("|");
        assert!(flat.contains("user1") && flat.contains("agent-a") && flat.contains("agent-b"));
    }

    #[test]
    fn owners_of_expired_link_excluded() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-x", "user1");
        // 把 agent-x 的 link 窗口设为已过期（end=1）
        reg.set_attr("agent-x", "validity_end", "1");
        // user1 视角：过期 agent 摘除，组只剩 user1 自己
        let p = Principal::super_admin("user1");
        let owners = reg.owners_of(&p);
        assert_eq!(owners.len(), 1, "过期 agent 应从组内摘除：{owners:?}");
    }

    // === link/unlink 基本语义 ===

    #[test]
    fn link_unlink_lifecycle() {
        let reg = IdentityGroupRegistry::new();
        assert!(reg.is_empty());
        reg.link("a1", "u1");
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.linked_user("a1"), Some("u1".into()));

        // 幂等覆盖：同 agent 重 link 换 user
        reg.link("a1", "u2");
        assert_eq!(reg.linked_user("a1"), Some("u2".into()), "重复 link 覆盖");
        assert_eq!(reg.len(), 1, "覆盖不增条目");

        // unlink 后映射消失、属性清空
        reg.set_attr("a1", "k", "v");
        reg.unlink("a1");
        assert_eq!(reg.linked_user("a1"), None);
        assert!(reg.is_empty());
        assert_eq!(reg.attr_of("a1", "k"), None, "unlink 应连带清属性");
    }
}

#[cfg(test)]
mod link_identity_write_through_tests {
    use super::*;
    use crate::identity_group::IdentityGroupRegistry;
    use pks_common::entity::EntityDef;
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::{CompactValue, Row};
    use smallvec::SmallVec;
    use std::collections::HashMap;
    use std::sync::{Arc, RwLock};

    /// 内存存储桩（真存数据，支持 insert/delete/scan/create_table）
    struct MemStorage {
        tables: RwLock<HashMap<String, HashMap<i64, Row>>>,
    }

    impl MemStorage {
        fn new() -> Self {
            Self { tables: RwLock::new(HashMap::new()) }
        }
        fn count(&self, table: &str) -> usize {
            self.tables.read().unwrap().get(table).map(|m| m.len()).unwrap_or(0)
        }
    }

    impl StorageBackend for MemStorage {
        fn as_any(&self) -> &dyn std::any::Any { self }
        fn open(&self, _: &std::path::Path) -> pks_common::error::PksResult<()> { Ok(()) }
        fn create_table(&self, e: &EntityDef) -> pks_common::error::PksResult<()> {
            self.tables.write().unwrap().entry(e.table_name.clone()).or_default();
            Ok(())
        }
        fn drop_table(&self, _: &str) -> pks_common::error::PksResult<()> { unreachable!() }
        fn insert(&self, table: &str, key: i64, values: HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> {
            let mut names: Vec<String> = values.keys().cloned().collect();
            names.sort();
            let row = Row {
                key,
                field_names: Arc::new(names.clone()),
                values: names
                    .iter()
                    .map(|n| CompactValue::String(values[n].as_str().unwrap_or_default().to_string()))
                    .collect::<SmallVec<[CompactValue; 8]>>(),
             system_values: std::collections::HashMap::new()};
            self.tables.write().unwrap().entry(table.to_string()).or_default().insert(key, row);
            Ok(())
        }
        fn get(&self, _: &str, _: i64) -> pks_common::error::PksResult<Option<Arc<Row>>> { unreachable!() }
        fn delete(&self, table: &str, key: i64) -> pks_common::error::PksResult<()> {
            self.tables.write().unwrap().get_mut(table).map(|m| m.remove(&key).map(|_| ()));
            Ok(())
        }
        fn scan(&self, table: &str) -> pks_common::error::PksResult<Vec<Row>> {
            match self.tables.read().unwrap().get(table) {
                Some(m) => Ok(m.values().cloned().collect()),
                None => Err(pks_common::error::PksError::StorageError(format!(
                    "table {table} not found"
                ))),
            }
        }
        fn insert_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> pks_common::error::PksResult<()> { unreachable!() }
        fn get_raw(&self, _: &str, _: i64) -> pks_common::error::PksResult<Option<Arc<Vec<u8>>>> { unreachable!() }
        fn update_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> pks_common::error::PksResult<()> { unreachable!() }
        fn update(&self, _: &str, _: i64, _: HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }
        fn update_atomic(&self, _: &str, _: i64, _: &HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }
        fn delete_binary(&self, _: &str, _: i64) -> pks_common::error::PksResult<()> { unreachable!() }
        fn scan_raw(&self, _: &str) -> pks_common::error::PksResult<Vec<(i64, Vec<u8>)>> { unreachable!() }
        fn scan_projected(&self, _: &str, _: &[String]) -> pks_common::error::PksResult<Vec<Row>> { unreachable!() }
        fn scan_filtered(&self, _: &str, _: &HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<Vec<Row>> { unreachable!() }
        fn scan_range(&self, _: &str, _: i64, _: i64) -> pks_common::error::PksResult<Vec<Row>> { unreachable!() }
        fn count(&self, _: &str) -> pks_common::error::PksResult<u64> { unreachable!() }
        fn flush(&self) -> pks_common::error::PksResult<()> { unreachable!() }
        fn begin(&self, _: &str) -> pks_common::error::PksResult<pks_common::transaction::Transaction> { unreachable!() }
        fn commit(&self, _: &str) -> pks_common::error::PksResult<()> { unreachable!() }
        fn rollback(&self, _: &str) -> pks_common::error::PksResult<()> { unreachable!() }
    }

    #[test]
    fn link_identity_requires_super_admin() {
        let st = MemStorage::new();
        let graph = dashmap::DashMap::new();
        let reg = IdentityGroupRegistry::new();
        // 无 principal → 拒
        let r = link_identity(&st, &graph, &reg, "a", "u");
        assert!(matches!(r, Err(pks_common::error::PksError::PermissionDenied(_))));
        // 非超管 → 拒
        let p = pks_common::principal::Principal::anonymous();
        super::principal_context::scope_with_auth_sync(Some(p), None, || {
            let r = link_identity(&st, &graph, &reg, "a", "u");
            assert!(matches!(r, Err(pks_common::error::PksError::PermissionDenied(_))));
        });
    }

    #[test]
    fn link_identity_validates_inputs() {
        let st = MemStorage::new();
        let graph = dashmap::DashMap::new();
        let reg = IdentityGroupRegistry::new();
        let admin = pks_common::principal::Principal::super_admin("root");
        super::principal_context::scope_with_auth_sync(Some(admin), None, || {
            assert!(matches!(
                link_identity(&st, &graph, &reg, "", "u"),
                Err(pks_common::error::PksError::ValidationError(_))
            ));
            assert!(matches!(
                link_identity(&st, &graph, &reg, "a", ""),
                Err(pks_common::error::PksError::ValidationError(_))
            ));
        });
    }

    #[test]
    fn link_identity_write_through_and_unlink() {
        let st = MemStorage::new();
        let graph = dashmap::DashMap::new();
        let reg = IdentityGroupRegistry::new();
        let admin = pks_common::principal::Principal::super_admin("root");
        super::principal_context::scope_with_auth_sync(Some(admin), None, || {
            // 表自动 ensure + 行落盘 + 内存同步
            link_identity(&st, &graph, &reg, "agent-x", "user1").unwrap();
            assert!(graph.contains_key(SYS_IDENTITY_LINKS), "首链自动建表注册");
            assert_eq!(st.count(SYS_IDENTITY_LINKS), 1);
            assert_eq!(reg.linked_user("agent-x"), Some("user1".into()));

            // 幂等 upsert：换 user 重链
            link_identity(&st, &graph, &reg, "agent-x", "user2").unwrap();
            assert_eq!(reg.linked_user("agent-x"), Some("user2".into()));

            // unlink：内存 + 表行删除；未知 agent 幂等 Ok
            unlink_identity(&st, &reg, "agent-x").unwrap();
            assert_eq!(reg.linked_user("agent-x"), None);
            assert_eq!(st.count(SYS_IDENTITY_LINKS), 0);
            unlink_identity(&st, &reg, "never-linked").unwrap();
        });
    }
}
