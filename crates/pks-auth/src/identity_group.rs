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
        let parse = |k: &str| -> Option<i64> {
            self.attr_of(agent_id, k).and_then(|v| v.parse().ok())
        };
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
                        "identity_links 脏数据行跳过（字段缺失/非字符串）"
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
                _ => tracing::warn!(key = row.key, "identity_attrs 脏数据行跳过"),
            }
        }
        Ok(n)
    }
}

// ── 系统表定义与持久化（`__foreign_tables` 先例）─────────────────────────

/// 判断错误是否表示"表/命名空间不存在"。
/// - bitcask scan：`StorageError("namespace not found: X")` 或 `TableNotFound`；
/// - pax scan/insert：`StorageError("表 X 不存在")`（backend_helpers.rs do_scan）。
/// 本地复制（datafusion::mapping_engine::is_table_missing 同语义 + pax 形态）——
/// auth 模块不得依赖 feature 门控的 datafusion 模块。
fn is_table_missing(e: &pks_common::error::PksError) -> bool {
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
fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn stable_str_key(name: &str) -> i64 {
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


// ── plan38 S2：__pks_identity_attrs 表定义 + 超管 DML ───────────────────

/// `__pks_identity_attrs` 表定义（EAV：agent_id + attr_key + attr_value）。
pub fn identity_attrs_entity_def() -> pks_common::entity::EntityDef {
    use pks_common::entity::field::{FieldDef, FieldType};
    pks_common::entity::EntityDef {
        table_name: SYS_IDENTITY_ATTRS.into(),
        fields: vec![
            FieldDef { name: "agent_id".into(), field_type: FieldType::String, nullable: false, ..Default::default() },
            FieldDef { name: "attr_key".into(), field_type: FieldType::String, nullable: false, ..Default::default() },
            FieldDef { name: "attr_value".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 确保属性表存在（幂等；storage 直建 + entity_graph 补注册，同 links 先例）。
pub fn ensure_identity_attrs_table(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> pks_common::error::PksResult<()> {
    match storage.scan(SYS_IDENTITY_ATTRS) {
        Ok(_) => Ok(()),
        Err(e) if is_table_missing(&e) => {
            let entity = identity_attrs_entity_def();
            storage.create_table(&entity)?;
            entity_graph.insert(entity.table_name.clone(), entity);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 超管 DML：设置 link 属性（写穿内存 + 属性表，upsert 语义）。
/// 保留键 validity_start/validity_end 值须为可解析 Unix 秒（防脚枪）。
pub fn set_identity_attr(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
    registry: &IdentityGroupRegistry,
    agent_id: &str,
    attr_key: &str,
    attr_value: &str,
) -> pks_common::error::PksResult<()> {
    let p = principal_context::current();
    if !p.as_ref().is_some_and(|p| p.is_super_admin()) {
        return Err(pks_common::error::PksError::PermissionDenied(
            "身份属性管理仅超管可用（委派窗口是信任根，不能自证）".into(),
        ));
    }
    if agent_id.is_empty() || attr_key.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            "agent_id/attr_key 不得为空".into(),
        ));
    }
    if attr_key == "validity_start" || attr_key == "validity_end" {
        if attr_value.parse::<i64>().is_err() {
            return Err(pks_common::error::PksError::ValidationError(format!(
                "{attr_key} 值必须为 Unix 秒数字符串（实际 {attr_value:?}）"
            )));
        }
    }
    ensure_identity_attrs_table(storage, entity_graph)?;
    let key = stable_pair_key(agent_id, attr_key);
    let values: HashMap<String, Value> = HashMap::from([
        ("agent_id".into(), Value::String(agent_id.into())),
        ("attr_key".into(), Value::String(attr_key.into())),
        ("attr_value".into(), Value::String(attr_value.into())),
    ]);
    storage.insert(SYS_IDENTITY_ATTRS, key, values)?;
    registry.set_attr(agent_id, attr_key, attr_value);
    Ok(())
}

/// 超管 DML：删除 link 属性（内存 + 表行删除；幂等）。
pub fn clear_identity_attr(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    registry: &IdentityGroupRegistry,
    agent_id: &str,
    attr_key: &str,
) -> pks_common::error::PksResult<()> {
    let p = principal_context::current();
    if !p.as_ref().is_some_and(|p| p.is_super_admin()) {
        return Err(pks_common::error::PksError::PermissionDenied(
            "身份属性管理仅超管可用".into(),
        ));
    }
    registry.remove_attr(agent_id, attr_key);
    if let Ok(rows) = storage.scan(SYS_IDENTITY_ATTRS) {
        use pks_common::value::CompactValue;
        for row in rows {
            let val = |name: &str| -> Option<String> {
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
            if val("agent_id").as_deref() == Some(agent_id)
                && val("attr_key").as_deref() == Some(attr_key)
            {
                storage.delete(SYS_IDENTITY_ATTRS, row.key)?;
            }
        }
    }
    Ok(())
}

/// `(agent_id, attr_key)` -> 稳定行 key（SipHash，复合键防碰撞）。
fn stable_pair_key(a: &str, b: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{a} {b}").hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, tenant: Option<&str>) -> Principal {
        Principal {
            id: id.into(),
            kind: crate::PrincipalKind::Agent,
            tenant_id: tenant.map(Into::into),
            roles: vec![],
            enabled: true,
        }
    }

    /// 无映射 → 单元素组（v1 语义回归锚）。
    #[test]
    fn unlinked_principal_is_singleton() {
        let reg = IdentityGroupRegistry::new();
        assert_eq!(
            reg.owners_of(&user("agent-1", Some("t1"))),
            vec!["t1:agent-1"]
        );
    }

    /// 有映射 → [user, ...]（用户身份首位），无兄弟 agent 时 = [user, self]。
    #[test]
    fn linked_agent_group_contains_user_and_self() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-1", "xiaowang");
        assert_eq!(
            reg.owners_of(&user("agent-1", Some("t1"))),
            vec!["t1:xiaowang", "t1:agent-1"]
        );
    }

    /// **等价类核心**：同 user 的兄弟 agent 互相在组内（agent-2 能读
    /// agent-1 写的行——都是同一身份的数据）；用户本人的组含全部 agent
    /// （小王能读 agent-1/agent-2 写的行）。集成语义的单元锚。
    /// （成员来自 HashSet，顺序不定——断言集合相等而非序列相等。）
    #[test]
    fn full_equivalence_class_agents_and_user() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-1", "xiaowang");
        reg.link("agent-2", "xiaowang");

        let mut g1 = reg.owners_of(&user("agent-2", Some("t1")));
        g1.sort();
        assert_eq!(g1, vec!["t1:agent-1", "t1:agent-2", "t1:xiaowang"]);
        // 小王（用户身份）的组 = 同一等价类。
        let mut g2 = reg.owners_of(&user("xiaowang", Some("t1")));
        g2.sort();
        assert_eq!(g2, vec!["t1:agent-1", "t1:agent-2", "t1:xiaowang"]);
    }

    /// 用户无挂载 agent 时 → 单元素组（有映射的用户身份不额外扩展）。
    #[test]
    fn user_without_agents_is_singleton() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-1", "xiaowang");
        // 未挂任何 agent 的 bob 仍单元素；xiaowang 若 unlink 全部 agent 后同理。
        assert_eq!(reg.owners_of(&user("bob", Some("t1"))), vec!["t1:bob"]);
        reg.unlink("agent-1");
        assert_eq!(
            reg.owners_of(&user("xiaowang", Some("t1"))),
            vec!["t1:xiaowang"]
        );
    }

    /// 环防御：user→user 的链式映射不递归解析（一层即止）。
    #[test]
    fn chained_links_do_not_recurse() {
        let reg = IdentityGroupRegistry::new();
        reg.link("a", "b");
        reg.link("b", "c");
        // b 的组 = [c, b]，不继续解析 c 的映射。
        assert_eq!(reg.owners_of(&user("b", Some("t1"))), vec!["t1:c", "t1:b"]);
    }

    /// 自映射（agent link 到自己）→ 退化为单元素组。
    #[test]
    fn self_link_degrades_to_singleton() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-1", "agent-1");
        assert_eq!(
            reg.owners_of(&user("agent-1", Some("t1"))),
            vec!["t1:agent-1"]
        );
    }

    /// 解除映射回滚到单元素组。
    #[test]
    fn unlink_reverts_to_singleton() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-1", "xiaowang");
        reg.unlink("agent-1");
        assert_eq!(
            reg.owners_of(&user("agent-1", Some("t1"))),
            vec!["t1:agent-1"]
        );
        assert_eq!(reg.linked_user("agent-1"), None);
    }

    /// 跨租户：agent 与 user 的 owner 值同 tenant 前缀（组不跨租户混合）。
    #[test]
    fn group_is_tenant_scoped() {
        let reg = IdentityGroupRegistry::new();
        reg.link("agent-1", "xiaowang");
        // 同一映射下，无租户主体（超管式）的组也用 "_" 前缀，不与 t1 混。
        assert_eq!(
            reg.owners_of(&user("agent-1", None)),
            vec!["_:xiaowang", "_:agent-1"]
        );
    }
}
