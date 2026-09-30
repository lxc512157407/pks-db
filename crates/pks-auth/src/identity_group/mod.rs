//! 身份组（identity group）—— 一个用户身份的多个 agent 共享行可见性。
//!
//! # 模型（P1a · 读侧组判定）
//!
//! 行归属**不变**（`_pks_owner` 单值 = 创建者，B7 不变量保持）；变的是判定：
//! `owner == me` 扩为 `owner ∈ owners_of(me)`。组在**读者侧**，不在行侧——
//! 组 = **同一用户身份的整个等价类** `{user} ∪ {该 user 名下全部 agent}`
//! （用户与每个 agent 互相都在彼此的组里），零新列、零迁移，存量 agent 行
//! 在映射建立后回溯生效；解除映射即回滚，数据零改动。
//!
//! # 语义（读写全互通，已定案）
//!
//! 小王（用户身份）名下 agent-1、agent-2：
//! - **读**：三人（小王/agent-1/agent-2）互相可见全组行；
//! - **写**：组内互相可 UPDATE/DELETE；行归属保持原创建者（agent-1 写的行
//!   永远归 agent-1）——责任链：归属列 = 出身，审计钩子 = 操作者；
//! - **key 碰撞**：组内给 Duplicate（同组 = 同用户 = 自己的数据，无预言机面），
//!   跨组 DENY_OR_MISSING 不变；
//! - **隔离边界 = 组**：其它用户（及其全部 agent）对全组行不可见。
//!
//! # 信任模型（安全红线）
//!
//! agent→user 映射**不信客户端**（对齐 `sm9_auth.rs` "客户端声明的 roles
//! 不可信"先例——若信客户端声明，任何 agent 自称 `linked=alice` 即可读光
//! alice 全部数据，权限提升洞）。权威源是 `__pks_identity_links` 系统表
//! （内部表：`__` 前缀天然豁免归属注入与过滤；RBAC 表级授权挡非超管 DML），
//! 启动时加载进内存 DashMap（`__foreign_tables` 先例）。
//!
//! # 向后兼容不变量
//!
//! 无映射的 principal → 单元素组 `[self]` = 现有 v1 语义逐字不变。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::Value;

use super::{Principal, principal_context};

use links::{is_table_missing, now_unix_secs};

/// 身份组映射系统表名（双下划线前缀 = 内部表，豁免归属注入/过滤 + B9 表名校验）。
pub const SYS_IDENTITY_LINKS: &str = "__pks_identity_links";
/// plan38 S2：link 属性表（EAV）——`(agent_id, attr_key) -> attr_value`。
/// 保留键 `validity_start`/`validity_end`（Unix 秒）参与组判定；业务键透传。
/// 旧表 soft deprecate：无属性行 = 永久有效（现状语义，零迁移）。
pub const SYS_IDENTITY_ATTRS: &str = "__pks_identity_attrs";

/// agent→user 映射的内存注册表（启动从系统表加载）。
///
/// 双索引：正向 `links`（agent→user，O(1)）+ 反向 `user_agents`
/// （user→名下全部 agent，组判定要算**整个等价类**——agent 要看见
/// 兄弟 agent 的行、用户要看见全部 agent 的行，单靠正向查不出来）。
///
/// 线程安全；运行期经超管 DML API（[`link_identity`]/[`unlink_identity`]）
/// 增删，写穿到系统表。
#[derive(Default)]
pub struct IdentityGroupRegistry {
    links: DashMap<String, String>,
    user_agents: DashMap<String, std::collections::HashSet<String>>,
    /// plan38 S2：link 属性（EAV）--`agent_id -> {attr_key: attr_value}`。
    /// 保留键 `validity_start`/`validity_end`（Unix 秒字符串）参与组判定；
    /// 其余键透传给上层。内存形 = [`IdentityAttrs`] 表的镜像。
    attrs: DashMap<String, std::collections::HashMap<String, String>>,
}

impl IdentityGroupRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册映射（agent 服务于哪个用户身份）。幂等：重复 link 覆盖。
    pub fn link(&self, agent_id: impl Into<String>, user_id: impl Into<String>) {
        let (agent_id, user_id) = (agent_id.into(), user_id.into());
        // 正向：旧的 agent->user 先从旧 user 的反向索引摘除（改挂场景）。
        if let Some(old_user) = self.links.insert(agent_id.clone(), user_id.clone())
            && old_user != user_id
            && let Some(mut set) = self.user_agents.get_mut(&old_user)
        {
            set.remove(&agent_id);
        }
        self.user_agents
            .entry(user_id)
            .or_default()
            .insert(agent_id);
    }

    /// 解除映射（回滚该 agent 的组归属，行为回到单元素组）。
    /// plan38 S2：连带清该 agent 的属性（委派解除即失效窗口无意义）。
    pub fn unlink(&self, agent_id: &str) {
        if let Some((_, user_id)) = self.links.remove(agent_id)
            && let Some(mut set) = self.user_agents.get_mut(&user_id)
        {
            set.remove(agent_id);
        }
        self.attrs.remove(agent_id);
    }

    /// 该 agent 映射到的用户身份（无映射 → None）。
    pub fn linked_user(&self, agent_id: &str) -> Option<String> {
        self.links.get(agent_id).map(|v| v.value().clone())
    }

    /// 该用户名下的全部 agent（无 → 空集）。
    fn agents_of(&self, user_id: &str) -> Vec<String> {
        self.user_agents
            .get(user_id)
            .map(|s| s.value().iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 当前映射数（测试/lint 用）。
    pub fn len(&self) -> usize {
        self.links.len()
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }

    /// 清空映射（不碰系统表——仅内存语义，供启动重载前重置）。
    pub fn clear(&self) {
        self.links.clear();
        self.user_agents.clear();
        self.attrs.clear();
    }

    // ── plan38 S2：EAV 属性 + validity 时间窗 ────────────────────────────

    /// 写一条属性（内存 + 调用方负责写表；upsert 语义）。
    pub fn set_attr(&self, agent_id: &str, key: &str, value: &str) {
        self.attrs
            .entry(agent_id.to_string())
            .or_default()
            .insert(key.to_string(), value.to_string());
    }

    /// 删一条属性（内存；不存在 = no-op）。
    pub fn remove_attr(&self, agent_id: &str, key: &str) {
        if let Some(mut m) = self.attrs.get_mut(agent_id) {
            m.remove(key);
        }
    }

    /// 读一条属性（透传语义：本模块只消费 validity 两个保留键）。
    pub fn attr_of(&self, agent_id: &str, key: &str) -> Option<String> {
        self.attrs.get(agent_id).and_then(|m| m.get(key).cloned())
    }

    /// 该 link 当前是否在 validity 窗口内（无窗口属性 = 永久有效，现状语义）。
    pub fn link_active_at(&self, agent_id: &str, now: i64) -> bool {
        let parse =
            |k: &str| -> Option<i64> { self.attr_of(agent_id, k).and_then(|v| v.parse().ok()) };
        if let Some(start) = parse("validity_start")
            && now < start
        {
            return false;
        }
        if let Some(end) = parse("validity_end")
            && now > end
        {
            return false;
        }
        true
    }

    /// **核心判定**：principal 的身份组（owner 值集合）= **同一用户身份的
    /// 整个等价类**：`{主身份 user} ∪ {该 user 名下全部 agent}`，含 p 自身。
    ///
    /// - agent 有映射：`[user, ...兄弟agents..., self]`——agent 能看见
    ///   用户本人的行和**其它兄弟 agent** 的行（组语义：都是同一身份的数据）；
    /// - 用户身份（无映射，但其名下挂了 agents）：`[self, ...agents]`——
    ///   用户能看见全部 agent 写的行；
    /// - 孤立主体（无映射且无挂载）：`[self]`（v1 语义不变）；
    /// - **一层即止**：user 自身再被 link 到别的 user 不递归解析（链式 link
    ///   是配置错误，按"无额外扩展"处理——环/长链防御）。
    pub fn owners_of(&self, p: &Principal) -> Vec<String> {
        let now = now_unix_secs();
        let tenant = p.tenant_id.as_deref().unwrap_or("_");
        let me = format!("{}:{}", tenant, p.id);
        // 主身份：p 有映射（且 link 在 validity 窗口内）→ 其 user；否则 p 自身。
        let head_id = self
            .linked_user(&p.id)
            .filter(|u| u != &p.id)
            .filter(|_| self.link_active_at(&p.id, now))
            .unwrap_or_else(|| p.id.clone());
        let mut group = vec![format!("{}:{}", tenant, head_id)];
        // 全体成员：主身份 + 名下全部 agent（p 自身必在集合内——p 是 agent
        // 时在 user_agents 里，p 是 user 时就是 head）。plan38 S2：过期 link
        // 的 agent 从组里摘除（组收缩 = 委派到期即失效）。
        for a in self.agents_of(&head_id) {
            if !self.link_active_at(&a, now) {
                continue;
            }
            let v = format!("{}:{}", tenant, a);
            if !group.contains(&v) {
                group.push(v);
            }
        }
        if !group.contains(&me) {
            group.push(me);
        }
        group
    }

    /// 从 `__pks_identity_links` 系统表加载全部映射（builder 启动时调用）。
    ///
    /// **权威重载**：先清空再加载——该 Db 之外残留的映射（同进程先后
    /// build 多个 PksDb，测试即此形态）不得泄入本实例的判定。
    /// 表不存在（首次部署）→ 空注册表，Ok(0)。字段类型异常的行跳过并告警
    /// （脏数据不阻断启动——映射缺失只影响组扩展，不影响隔离底线）。
    pub fn load_from_storage(
        &self,
        storage: &dyn pks_common::storage_backend::StorageBackend,
    ) -> pks_common::error::PksResult<usize> {
        use pks_common::value::CompactValue;
        self.clear();
        let rows = match storage.scan(SYS_IDENTITY_LINKS) {
            Ok(rows) => rows,
            Err(e) if is_table_missing(&e) => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut n = 0;
        for row in rows {
            let get = |name: &str| -> Option<String> {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .and_then(|v| match v {
                        CompactValue::SmallStr(s) => Some(s.as_str().to_string()),
                        CompactValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
            };
            match (get("agent_id"), get("user_id")) {
                (Some(a), Some(u)) if !a.is_empty() && !u.is_empty() => {
                    self.link(a, u);
                    n += 1;
                }
                _ => {
                    tracing::warn!(
                        key = row.key,
                        table = "identity_links",
                        "identity_links dirty row skipped (missing fields or non-string values)"
                    );
                }
            }
        }
        // plan38 S2：属性表随行加载（表不存在 = 无属性 = 现状语义）。
        let _ = self.load_attrs_from_storage(storage);
        Ok(n)
    }

    /// 从 `__pks_identity_attrs` 加载属性（内部：load_from_storage 尾部调用；
    /// 测试可单独调用）。行以 agent_id 列为归属（key = agent_id 的稳定哈希，
    /// 与 links 表同源，但读侧直接用 agent_id 列更可调试）。
    pub fn load_attrs_from_storage(
        &self,
        storage: &dyn pks_common::storage_backend::StorageBackend,
    ) -> pks_common::error::PksResult<usize> {
        use pks_common::value::CompactValue;
        self.attrs.clear();
        let rows = match storage.scan(SYS_IDENTITY_ATTRS) {
            Ok(rows) => rows,
            Err(e) if is_table_missing(&e) => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut n = 0;
        for row in rows {
            let get = |name: &str| -> Option<String> {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .and_then(|v| match v {
                        CompactValue::SmallStr(s) => Some(s.as_str().to_string()),
                        CompactValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
            };
            match (get("agent_id"), get("attr_key"), get("attr_value")) {
                (Some(a), Some(k), Some(v)) if !a.is_empty() && !k.is_empty() => {
                    self.attrs.entry(a).or_default().insert(k, v);
                    n += 1;
                }
                _ => tracing::warn!(key = row.key, table = "identity_attrs", "identity_attrs dirty row skipped"),
            }
        }
        Ok(n)
    }
}

pub use attrs::{
    clear_identity_attr, ensure_identity_attrs_table, identity_attrs_entity_def, set_identity_attr,
};
pub use links::{
    current_owners, ensure_identity_links_table, global_registry, identity_links_entity_def,
    link_identity, unlink_identity,
};

mod attrs;
mod links;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod load_storage_tests {
    use super::*;
    use pks_common::entity::EntityDef;
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::{CompactValue, Row};
    use smallvec::SmallVec;
    use std::collections::HashMap;
    use std::sync::{Arc, RwLock};

    /// 内存存储桩（persist.rs 同款模式）：真存数据，scan 未建表回 not found
    struct MemStorage {
        tables: RwLock<HashMap<String, HashMap<i64, Row>>>,
    }

    impl MemStorage {
        fn new() -> Self {
            Self { tables: RwLock::new(HashMap::new()) }
        }
        fn insert_row(&self, table: &str, key: i64, fields: &[(&str, &str)]) {
            let names: Vec<String> = fields.iter().map(|(k, _)| k.to_string()).collect();
            let values: SmallVec<[CompactValue; 8]> = fields
                .iter()
                .map(|(_, v)| CompactValue::String(v.to_string()))
                .collect();
            self.tables
                .write()
                .unwrap()
                .entry(table.to_string())
                .or_default()
                .insert(key, Row { key, field_names: Arc::new(names), values ,
 system_values: std::collections::HashMap::new(),
 });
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
        fn insert(&self, _: &str, _: i64, _: HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }
        fn get(&self, _: &str, _: i64) -> pks_common::error::PksResult<Option<Arc<Row>>> { unreachable!() }
        fn delete(&self, _: &str, _: i64) -> pks_common::error::PksResult<()> { unreachable!() }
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

    fn seed_links(st: &MemStorage, rows: &[(&str, &str)]) {
        for (i, (a, u)) in rows.iter().enumerate() {
            st.insert_row(
                SYS_IDENTITY_LINKS,
                (i + 1) as i64,
                &[("agent_id", a), ("user_id", u)],
            );
        }
    }

    #[test]
    fn load_from_missing_tables_returns_zero() {
        let reg = IdentityGroupRegistry::new();
        let st = MemStorage::new();
        // 两表都不存在（首次部署）→ Ok(0) 空注册表
        assert_eq!(reg.load_from_storage(&st).unwrap(), 0);
        assert!(reg.is_empty());
    }

    #[test]
    fn load_links_authoritative_clear_and_fill() {
        let reg = IdentityGroupRegistry::new();
        // 预置残留映射（同进程先 build 的脏数据）——权威重载必须清掉
        reg.link("stale", "old-user");
        reg.set_attr("stale", "k", "v");

        let st = MemStorage::new();
        seed_links(&st, &[("agent-a", "user1"), ("agent-b", "user1")]);
        assert_eq!(reg.load_from_storage(&st).unwrap(), 2);

        assert!(reg.is_empty() == false);
        assert_eq!(reg.linked_user("stale"), None, "残留映射必须被清掉");
        assert_eq!(reg.linked_user("agent-a"), Some("user1".into()));
        assert_eq!(reg.linked_user("agent-b"), Some("user1".into()));
        assert_eq!(reg.attr_of("stale", "k"), None, "属性也随权威重载清空");
    }

    #[test]
    fn load_skips_dirty_rows() {
        let reg = IdentityGroupRegistry::new();
        let st = MemStorage::new();
        seed_links(&st, &[("good-agent", "u1")]);
        // 脏行：缺 user_id
        st.insert_row(SYS_IDENTITY_LINKS, 99, &[("agent_id", "bad")]);
        assert_eq!(reg.load_from_storage(&st).unwrap(), 1, "脏行跳过不阻断");
        assert!(reg.linked_user("bad").is_none());
    }

    #[test]
    fn load_attrs_and_full_group_roundtrip() {
        let reg = IdentityGroupRegistry::new();
        let st = MemStorage::new();
        seed_links(&st, &[("agent-a", "user1"), ("agent-b", "user1")]);
        st.insert_row(
            SYS_IDENTITY_ATTRS,
            1,
            &[("agent_id", "agent-a"), ("attr_key", "dept"), ("attr_value", "eng")],
        );

        assert_eq!(reg.load_from_storage(&st).unwrap(), 2);
        // 属性随行加载
        assert_eq!(reg.attr_of("agent-a", "dept"), Some("eng".into()));
        // 组语义完整：agent-a 视角 = {user1, agent-b, agent-a}
        let p = Principal::super_admin("agent-a");
        let owners = reg.owners_of(&p);
        assert_eq!(owners.len(), 3, "完整等价类：{owners:?}");
    }

    #[test]
    fn load_attrs_only_clears_stale_attrs() {
        let reg = IdentityGroupRegistry::new();
        reg.set_attr("old", "k", "v");
        let st = MemStorage::new();
        // 属性表不存在 → Ok(0)，但旧属性已清
        assert_eq!(reg.load_attrs_from_storage(&st).unwrap(), 0);
        assert_eq!(reg.attr_of("old", "k"), None, "属性重载先清后载");
    }
}
