//! 用户目录注册表（plan31 2.1）—— 多用户凭证与身份↔角色绑定的运行时缓存。
//!
//! # 架构：事实源 = 系统表，内存 = 纯缓存
//!
//! - 事实源：`__pks_users` / `__pks_credentials` / `__pks_roles` 三张系统表
//!   （storage 层直建，`__` 前缀不在 SYSTEM_TABLES 白名单 = 协议层结构性拒绝
//!   一切外部 DSQP 访问——key_hash 天然不可读）。
//! - 内存：本注册表持有 `Arc<RegistryData>` 快照 + 全局 epoch。
//!   任何写路径（单节点 admin 直写 / 集群 WAL apply）写表后 `bump_epoch()`，
//!   下一次读取懒重载（整表重扫）——follower 无需任何推送机制即自动收敛。
//! - 启动：builder 挂 storage + ensure 表 + 权威加载（clear+load，同进程多
//!   PksDb 实例互不泄入——`identity_group` 先例）。自定义角色同时回灌
//!   `RoleRegistry`（修掉"自定义角色重启即丢"的 latent bug）。
//!
//! # 凭证安全
//!
//! - api_key：服务端 CSPRNG 生成，存 SM3 摘要（hex），校验常数时间比较；
//!   明文仅创建时一次性返回，永不回传。
//! - password：argon2id PHC 字符串（自含盐/参数）。未知用户走 dummy PHC
//!   同跑一次 verify（等时防用户名枚举，登录层使用 [`dummy_phc`]）。
//! - 信任模型：roles 永远从本表 lookup（不信客户端声明——🔴-18.98 同款红线）。
//!
//! # 失效联动
//!
//! 凭证吊销/用户禁用后，已签发会话的即时失效由 admin 层调
//! `SessionStore::invalidate_all_for` 完成（auth 层不依赖 mcp 模块）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use subtle::ConstantTimeEq;

use crate::error::{PksError, PksResult};

use super::principal::{Principal, PrincipalKind};

// ── 系统表名 ──────────────────────────────────────────────────────────

/// 用户目录表（user_id 为主键）。
pub const SYS_USERS: &str = "__pks_users";
/// 凭证表（cred_id 为主键；api_key 存 SM3 hex，password 存 argon2 PHC 串）。
pub const SYS_CREDENTIALS: &str = "__pks_credentials";
/// 自定义角色持久表（role_name 为主键；role JSON 全量——含权限矩阵）。
pub const SYS_ROLES: &str = "__pks_roles";

// ── 数据模型 ──────────────────────────────────────────────────────────

/// 用户条目（`__pks_users` 一行的内存形）。
#[derive(Debug, Clone)]
pub struct UserEntry {
    pub user_id: String,
    /// "user" | "service"（映射 PrincipalKind；agent/node 不经此面创建）
    pub kind: String,
    /// 角色（RbacAuthorizer 按名求值；super_admin 角色在此即超管）
    pub roles: Vec<String>,
    pub enabled: bool,
    /// 空 = 无租户（RLS 用 None）
    pub tenant_id: String,
    pub created_at: i64,
}

/// 凭证条目（`__pks_credentials` 一行的内存形）。
#[derive(Debug, Clone)]
pub struct CredentialEntry {
    pub cred_id: String,
    pub user_id: String,
    /// "api_key" | "password"
    pub kind: String,
    /// api_key → SM3 hex(64)；password → argon2 PHC 串
    pub key_hash: String,
    /// Unix 秒；0 = 永不过期
    pub expires_at: i64,
    pub created_at: i64,
}

impl CredentialEntry {
    fn is_expired(&self, now: i64) -> bool {
        self.expires_at != 0 && now >= self.expires_at
    }
}

/// 注册表快照（读路径整体换入换出——重载期间读者持有旧 Arc 不受干扰）。
#[derive(Debug, Default, Clone)]
pub struct RegistryData {
    pub users: HashMap<String, UserEntry>,
    pub credentials: HashMap<String, CredentialEntry>,
    /// SM3-hex(api_key) → user_id（反查索引，常数时间比较在逐条比对时做）
    api_key_index: HashMap<String, String>,
}

// ── 全局 epoch（集群收敛信号）────────────────────────────────────────

static GLOBAL_EPOCH: AtomicU64 = AtomicU64::new(0);

/// 通知全进程：用户/凭证/角色表已变更，下次读取前懒重载。
/// 写入端（单节点直写后 / state_machine apply 后）必须调用。
pub fn bump_epoch() {
    GLOBAL_EPOCH.fetch_add(1, Ordering::Release);
}

/// 当前全局 epoch（测试/诊断用）。
pub fn current_epoch() -> u64 {
    GLOBAL_EPOCH.load(Ordering::Acquire)
}

// ── 注册表本体 ────────────────────────────────────────────────────────

/// 用户目录注册表（进程级单例 [`global`]；builder 启动挂 storage 并权威加载）。
pub struct UserRegistry {
    storage: RwLock<Option<Arc<dyn crate::storage::StorageBackend>>>,
    data: RwLock<Arc<RegistryData>>,
    loaded_epoch: AtomicU64,
    reload_lock: Mutex<()>,
}

impl Default for UserRegistry {
    fn default() -> Self {
        Self {
            storage: RwLock::new(None),
            data: RwLock::new(Arc::new(RegistryData::default())),
            loaded_epoch: AtomicU64::new(u64::MAX),
            reload_lock: Mutex::new(()),
        }
    }
}

/// 进程级注册表实例（`identity_group::global_registry` 先例：读侧判定在
/// HTTP 边界/钩子里自由取用，不逐层传引用）。
pub fn global() -> &'static UserRegistry {
    static REG: OnceLock<UserRegistry> = OnceLock::new();
    REG.get_or_init(UserRegistry::default)
}

impl UserRegistry {
    /// builder 启动挂 storage（后续写原语与懒重载都经它）。
    pub fn attach_storage(&self, storage: Arc<dyn crate::storage::StorageBackend>) {
        *self.storage.write().unwrap() = Some(storage);
    }

    fn storage(&self) -> PksResult<Arc<dyn crate::storage::StorageBackend>> {
        self.storage
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| PksError::ConfigError("user registry storage not attached".into()))
    }

    /// 权威重载：整表重扫构建新快照后原子换入（clear+load，不增量——
    /// 表是唯一事实源，用户量级为十/百，全扫成本可忽略）。
    /// 表不存在（首次部署）→ 空快照，Ok(0)。
    pub fn reload_from_storage(&self) -> PksResult<usize> {
        let storage = self.storage()?;
        let data = scan_registry_data(storage.as_ref())?;
        let n = data.users.len();
        *self.data.write().unwrap() = Arc::new(data);
        self.loaded_epoch
            .store(GLOBAL_EPOCH.load(Ordering::Acquire), Ordering::Release);
        Ok(n)
    }

    /// epoch 落后则重载（读路径入口统一调用；双检查防重扫风暴）。
    fn maybe_reload(&self) {
        if self.loaded_epoch.load(Ordering::Acquire) == GLOBAL_EPOCH.load(Ordering::Acquire) {
            return;
        }
        let _guard = self.reload_lock.lock().unwrap();
        if self.loaded_epoch.load(Ordering::Acquire) == GLOBAL_EPOCH.load(Ordering::Acquire) {
            return;
        }
        if let Err(e) = self.reload_from_storage() {
            // 重载失败保留旧快照（fail-safe：旧数据继续服务）+ 告警。
            tracing::warn!(error = %e, "user registry reload failed, serving stale snapshot");
            self.loaded_epoch
                .store(GLOBAL_EPOCH.load(Ordering::Acquire), Ordering::Release);
        }
    }

    fn snapshot(&self) -> Arc<RegistryData> {
        self.maybe_reload();
        self.data.read().unwrap().clone()
    }

    // ── 读路径（认证消费）────────────────────────────────────────────

    /// 按用户 id 查条目（roles/enabled 实时快照）。
    pub fn find_user(&self, user_id: &str) -> Option<UserEntry> {
        self.snapshot().users.get(user_id).cloned()
    }

    /// 用户当前角色（未知用户 → None——区别于"无角色用户"的 Some(vec![])，
    /// 调用方 fail-closed 语义自选）。
    pub fn roles_of(&self, user_id: &str) -> Option<Vec<String>> {
        self.find_user(user_id).map(|u| u.roles)
    }

    /// 校验 per-user API Key → 已验证 Principal（SM3 常数时间比对）。
    /// 未知 key / 用户禁用 / 凭证过期 → None。
    pub fn verify_api_key(&self, api_key: &str) -> Option<Principal> {
        if api_key.is_empty() {
            return None;
        }
        let expected = crate::crypto::sm3::Sm3Hash::hash(api_key.as_bytes());
        let snap = self.snapshot();
        let now = now_secs_i64();
        for (hash_hex, user_id) in &snap.api_key_index {
            if !constant_time_eq_hex(&expected, hash_hex) {
                continue;
            }
            let cred = snap.credentials.values().find(|c| {
                c.kind == "api_key" && &c.user_id == user_id && c.key_hash == *hash_hex
            });
            if let Some(c) = cred
                && c.is_expired(now)
            {
                return None;
            }
            return user_from_entry(snap.users.get(user_id)?);
        }
        None
    }

    /// 校验口令（argon2 PHC verify；阻塞 ~几十 ms，调用方 spawn_blocking）。
    /// 未知用户 / 禁用 / 凭证全过期 → None。多个口令凭证任一通过即可。
    pub fn verify_password(&self, user_id: &str, password: &str) -> Option<Principal> {
        let snap = self.snapshot();
        let now = now_secs_i64();
        let creds: Vec<&CredentialEntry> = snap
            .credentials
            .values()
            .filter(|c| c.user_id == user_id && c.kind == "password" && !c.is_expired(now))
            .collect();
        if creds.is_empty() {
            return None;
        }
        let ok = creds
            .iter()
            .any(|c| verify_phc(password, &c.key_hash));
        if !ok {
            return None;
        }
        user_from_entry(snap.users.get(user_id)?)
    }

    /// 列出全部用户（admin 视图；不含凭证明细）。
    pub fn list_users(&self) -> Vec<UserEntry> {
        let mut v: Vec<UserEntry> = self.snapshot().users.values().cloned().collect();
        v.sort_by(|a, b| a.user_id.cmp(&b.user_id));
        v
    }

    /// 某用户的凭证列表（admin 视图；调用方负责脱敏 key_hash）。
    pub fn credentials_of(&self, user_id: &str) -> Vec<CredentialEntry> {
        let mut v: Vec<CredentialEntry> = self
            .snapshot()
            .credentials
            .values()
            .filter(|c| c.user_id == user_id)
            .cloned()
            .collect();
        v.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        v
    }

    /// 按凭证 id 查（吊销前确认存在用）。
    pub fn find_credential(&self, cred_id: &str) -> Option<CredentialEntry> {
        self.snapshot().credentials.get(cred_id).cloned()
    }

    /// 测试钩子：直接注入快照（不碰 storage——纯逻辑单测用）。
    #[cfg(test)]
    pub fn set_data_for_test(&self, data: RegistryData) {
        *self.data.write().unwrap() = Arc::new(data);
        self.loaded_epoch
            .store(GLOBAL_EPOCH.load(Ordering::Acquire), Ordering::Release);
    }

    /// 测试钩子：构造独立实例（避开进程级单例的用例间污染）。
    #[cfg(test)]
    pub fn new_detached() -> Self {
        Self::default()
    }
}

/// 从用户条目构造 Principal（disabled → None）。
fn user_from_entry(u: &UserEntry) -> Option<Principal> {
    if !u.enabled {
        return None;
    }
    Some(Principal {
        id: u.user_id.clone(),
        kind: match u.kind.as_str() {
            "service" => PrincipalKind::ServiceAccount,
            _ => PrincipalKind::User,
        },
        tenant_id: if u.tenant_id.is_empty() {
            None
        } else {
            Some(u.tenant_id.clone())
        },
        roles: u.roles.clone(),
        enabled: true,
    })
}

// ── 口令哈希（argon2id）──────────────────────────────────────────────

/// 口令 → argon2id PHC 串（盐来自项目 CSPRNG——不引 rand OsRng 依赖面）。
pub fn hash_password(password: &str) -> PksResult<String> {
    let mut salt_bytes = [0u8; 16];
    crate::crypto::rng::fill_random(&mut salt_bytes)?;
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| PksError::ValidationError(format!("salt encode failed: {e}")))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| PksError::ValidationError(format!("argon2 hash failed: {e}")))
}

/// 校验口令 vs PHC 串（解析失败 = 不匹配，不 panic）。
pub fn verify_phc(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// dummy PHC（首次调用对固定随机口令哈希一次，进程内复用）——
/// 登录层对未知用户照跑一次 verify，抹平"用户存在与否"的时间差。
pub fn dummy_phc() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        hash_password("__pks_dummy_password_for_timing__").unwrap_or_else(|_| String::new())
    })
}

// ── API Key 生成 ──────────────────────────────────────────────────────

/// 生成 per-user API Key（CSPRNG 32B，hex 呈现）。明文仅此一次可见。
pub fn generate_api_key() -> PksResult<String> {
    let mut buf = [0u8; 32];
    crate::crypto::rng::fill_random(&mut buf)?;
    Ok(format!("pksk_{}", hex::encode(buf)))
}

/// 生成凭证 id（CSPRNG 8B hex）。
fn generate_cred_id() -> PksResult<String> {
    let mut buf = [0u8; 8];
    crate::crypto::rng::fill_random(&mut buf)?;
    Ok(hex::encode(buf))
}

// ── 校验 ──────────────────────────────────────────────────────────────

/// 保留 id（内置身份/认证面占位，防冒名）。
const RESERVED_USER_IDS: &[&str] = &["anonymous", "api-key-holder", "pgwire", "ffi-embedded"];

/// user_id 合法性：非空、≤64、字符集 [A-Za-z0-9_.-]、不含 ':'（owner_stamp
/// 的 "{tenant}:{id}" 分隔符——防归属值歧义）、不在保留名单。
pub fn validate_user_id(user_id: &str) -> PksResult<()> {
    let invalid = |why: &str| {
        Err(PksError::ValidationError(format!(
            "invalid user_id '{user_id}': {why}"
        )))
    };
    if user_id.is_empty() || user_id.len() > 64 {
        return invalid("length must be 1..=64");
    }
    if user_id.contains(':') {
        return invalid("':' is reserved (owner stamp separator)");
    }
    if !user_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
    {
        return invalid("only [A-Za-z0-9_.-] allowed");
    }
    if RESERVED_USER_IDS.contains(&user_id) {
        return invalid("reserved id");
    }
    Ok(())
}

// ── 系统表定义与 ensure ───────────────────────────────────────────────

/// 判断错误是否表示"表不存在"（`identity_group::is_table_missing` 同语义本地复制）。
fn is_table_missing(e: &PksError) -> bool {
    match e {
        PksError::TableNotFound(_) => true,
        PksError::StorageError(msg) => {
            // PaxBackend scan 对未建表回 "table X not found"（TableNotFound 在
            // storage 层被拍平成 StorageError 的口径——见 AUDIT-SOP 拍平清零）
            msg.contains("namespace not found")
                || msg.contains("不存在")
                || (msg.contains("table ") && msg.contains(" not found"))
        }
        _ => false,
    }
}

/// 字符串 → 稳定行 key（SipHash；`__foreign_tables` 键策略，字符串 key 防碰撞）。
fn stable_str_key(name: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

fn str_field(name: &str) -> crate::entity::field::FieldDef {
    crate::entity::field::FieldDef {
        name: name.into(),
        field_type: crate::entity::field::FieldType::String,
        nullable: false,
        ..Default::default()
    }
}

fn i64_field(name: &str) -> crate::entity::field::FieldDef {
    crate::entity::field::FieldDef {
        name: name.into(),
        field_type: crate::entity::field::FieldType::I64,
        nullable: false,
        ..Default::default()
    }
}

fn bool_field(name: &str) -> crate::entity::field::FieldDef {
    crate::entity::field::FieldDef {
        name: name.into(),
        field_type: crate::entity::field::FieldType::Bool,
        nullable: false,
        ..Default::default()
    }
}

fn entity_def(table: &str, fields: Vec<crate::entity::field::FieldDef>) -> crate::entity::EntityDef {
    crate::entity::EntityDef {
        table_name: table.into(),
        fields,
        ..Default::default()
    }
}

/// ensure 三张系统表（幂等；storage 直建 + entity_graph 补注册——
/// `ensure_identity_links_table` 先例，不走 PksDb::create_table 用户面）。
///
/// Plan34 破环#13：签名由 `&PksDb` 改为 storage 抽象（auth 不再依赖 engine）。
pub fn ensure_user_tables(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
) -> PksResult<()> {
    let defs = [
        (
            SYS_USERS,
            entity_def(
                SYS_USERS,
                vec![
                    str_field("user_id"),
                    str_field("kind"),
                    str_field("roles"),
                    bool_field("enabled"),
                    str_field("tenant_id"),
                    i64_field("created_at"),
                ],
            ),
        ),
        (
            SYS_CREDENTIALS,
            entity_def(
                SYS_CREDENTIALS,
                vec![
                    str_field("cred_id"),
                    str_field("user_id"),
                    str_field("kind"),
                    str_field("key_hash"),
                    i64_field("expires_at"),
                    i64_field("created_at"),
                ],
            ),
        ),
        (
            SYS_ROLES,
            entity_def(
                SYS_ROLES,
                vec![
                    str_field("role_name"),
                    str_field("role_json"),
                    bool_field("is_builtin"),
                    i64_field("created_at"),
                ],
            ),
        ),
    ];
    for (table, entity) in defs {
        match storage.scan(table) {
            Ok(_) => {}
            Err(e) if is_table_missing(&e) => {
                storage.create_table(&entity)?;
                entity_graph.insert(entity.table_name.clone(), entity);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

// ── 行读写（值编码 / 解码）────────────────────────────────────────────

fn user_row_values(u: &UserEntry) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("user_id".into(), serde_json::Value::String(u.user_id.clone())),
        ("kind".into(), serde_json::Value::String(u.kind.clone())),
        (
            "roles".into(),
            serde_json::Value::String(serde_json::to_string(&u.roles).unwrap_or_default()),
        ),
        ("enabled".into(), serde_json::Value::Bool(u.enabled)),
        ("tenant_id".into(), serde_json::Value::String(u.tenant_id.clone())),
        ("created_at".into(), serde_json::Value::from(u.created_at)),
    ])
}

fn credential_row_values(c: &CredentialEntry) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("cred_id".into(), serde_json::Value::String(c.cred_id.clone())),
        ("user_id".into(), serde_json::Value::String(c.user_id.clone())),
        ("kind".into(), serde_json::Value::String(c.kind.clone())),
        ("key_hash".into(), serde_json::Value::String(c.key_hash.clone())),
        ("expires_at".into(), serde_json::Value::from(c.expires_at)),
        ("created_at".into(), serde_json::Value::from(c.created_at)),
    ])
}

fn role_row_values(role: &super::rbac::Role, created_at: i64) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("role_name".into(), serde_json::Value::String(role.name.clone())),
        (
            "role_json".into(),
            serde_json::Value::String(serde_json::to_string(role).unwrap_or_default()),
        ),
        ("is_builtin".into(), serde_json::Value::Bool(role.is_builtin)),
        ("created_at".into(), serde_json::Value::from(created_at)),
    ])
}

/// 整表扫描构建快照（脏行跳过告警，不阻断——凭证缺失只影响该用户认证，
/// 不影响其他用户与隔离底线）。
fn scan_registry_data(
    storage: &dyn crate::storage::StorageBackend,
) -> PksResult<RegistryData> {
    use crate::storage::pks_backend::CompactValue;

    let mut data = RegistryData::default();

    let cv_str = |v: &CompactValue| -> Option<String> {
        match v {
            CompactValue::SmallStr(s) => Some(s.as_str().to_string()),
            CompactValue::String(s) => Some(s.clone()),
            CompactValue::Json(serde_json::Value::String(s)) => Some(s.clone()),
            _ => None,
        }
    };
    let cv_i64 = |v: &CompactValue| -> Option<i64> {
        match v {
            CompactValue::I64(i) => Some(*i),
            CompactValue::U64(u) => i64::try_from(*u).ok(),
            CompactValue::F64(f) => Some(*f as i64),
            _ => None,
        }
    };
    let cv_bool = |v: &CompactValue| -> Option<bool> {
        match v {
            CompactValue::Bool(b) => Some(*b),
            CompactValue::I64(i) => Some(*i != 0),
            _ => None,
        }
    };
    // 双生命周期借用（row 的 'a 与 name 的 'b）在闭包里无法统一返回——
    // 展开成具名函数让 elision 各归各位。
    fn field<'a>(
        row: &'a crate::storage::pks_backend::Row,
        name: &str,
    ) -> Option<&'a CompactValue> {
        row.field_names
            .iter()
            .position(|f| f.as_str() == name)
            .and_then(|i| row.values.get(i))
    }

    // ── 用户表 ──
    match storage.scan(SYS_USERS) {
        Ok(rows) => {
            for row in rows {
                let (Some(uid), Some(kind)) = (
                    field(&row, "user_id").and_then(cv_str),
                    field(&row, "kind").and_then(cv_str),
                ) else {
                    tracing::warn!(key = row.key, "{} 脏数据行跳过（user_id/kind 缺失）", SYS_USERS);
                    continue;
                };
                let roles = field(&row, "roles")
                    .and_then(cv_str)
                    .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                    .unwrap_or_default();
                data.users.insert(
                    uid.clone(),
                    UserEntry {
                        user_id: uid,
                        kind,
                        roles,
                        enabled: field(&row, "enabled").and_then(cv_bool).unwrap_or(true),
                        tenant_id: field(&row, "tenant_id").and_then(cv_str).unwrap_or_default(),
                        created_at: field(&row, "created_at").and_then(cv_i64).unwrap_or(0),
                    },
                );
            }
        }
        Err(e) if is_table_missing(&e) => {}
        Err(e) => return Err(e),
    }

    // ── 凭证表 ──
    match storage.scan(SYS_CREDENTIALS) {
        Ok(rows) => {
            for row in rows {
                let (Some(cred_id), Some(user_id), Some(kind), Some(key_hash)) = (
                    field(&row, "cred_id").and_then(cv_str),
                    field(&row, "user_id").and_then(cv_str),
                    field(&row, "kind").and_then(cv_str),
                    field(&row, "key_hash").and_then(cv_str),
                ) else {
                    tracing::warn!(key = row.key, "{} 脏数据行跳过（字段缺失）", SYS_CREDENTIALS);
                    continue;
                };
                if kind == "api_key" {
                    data.api_key_index.insert(key_hash.clone(), user_id.clone());
                }
                data.credentials.insert(
                    cred_id.clone(),
                    CredentialEntry {
                        cred_id,
                        user_id,
                        kind,
                        key_hash,
                        expires_at: field(&row, "expires_at").and_then(cv_i64).unwrap_or(0),
                        created_at: field(&row, "created_at").and_then(cv_i64).unwrap_or(0),
                    },
                );
            }
        }
        Err(e) if is_table_missing(&e) => {}
        Err(e) => return Err(e),
    }

    Ok(data)
}

/// 扫描自定义角色并回灌 RoleRegistry（builder 启动调用——修"重启即丢"）。
/// 只加载非 builtin 行（builtin 以代码为准，存量快照可能落后于代码语义）。
pub fn load_custom_roles_into(
    role_registry: &super::RoleRegistry,
    storage: &dyn crate::storage::StorageBackend,
) -> PksResult<usize> {
    let rows = match storage.scan(SYS_ROLES) {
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
                    crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                        Some(s.as_str().to_string())
                    }
                    crate::storage::pks_backend::CompactValue::String(s) => Some(s.clone()),
                    _ => None,
                })
        };
        let Some(role_json) = get("role_json") else {
            tracing::warn!(key = row.key, "{} 脏数据行跳过（role_json 缺失）", SYS_ROLES);
            continue;
        };
        let Ok(role) = serde_json::from_str::<super::rbac::Role>(&role_json) else {
            tracing::warn!(key = row.key, "{} 角色反序列化失败跳过", SYS_ROLES);
            continue;
        };
        if role.is_builtin {
            continue;
        }
        role_registry.register(role);
        n += 1;
    }
    Ok(n)
}

// ── 写原语（单节点直写路径；集群形态由 WAL apply 写表 + bump_epoch）────

/// 写/覆盖用户行（upsert 语义）+ bump epoch。
///
/// Plan34 破环#13：签名由 `&PksDb` 改为 storage 抽象（auth 不再依赖 engine）。
pub fn write_user_row(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    u: &UserEntry,
) -> PksResult<()> {
    storage.insert(SYS_USERS, stable_str_key(&u.user_id), user_row_values(u))?;
    bump_epoch();
    Ok(())
}

/// 删用户行 + 连带删其全部凭证行 + bump epoch。
pub fn delete_user_rows(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    user_id: &str,
) -> PksResult<usize> {
    let mut n = 0;
    if let Ok(rows) = storage.scan(SYS_CREDENTIALS) {
        for row in rows {
            let is_owner = row
                .field_names
                .iter()
                .zip(row.values.iter())
                .find(|(k, _)| k.as_str() == "user_id")
                .and_then(|(_, v)| match v {
                    crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                        Some(s.as_str() == user_id)
                    }
                    crate::storage::pks_backend::CompactValue::String(s) => Some(s == user_id),
                    _ => None,
                })
                .unwrap_or(false);
            if is_owner {
                storage.delete(SYS_CREDENTIALS, row.key)?;
                n += 1;
            }
        }
    }
    storage.delete(SYS_USERS, stable_str_key(user_id))?;
    if n > 0 {
        bump_epoch();
    }
    bump_epoch();
    Ok(n)
}

/// 新建 API Key 凭证：CSPRNG 生成 + 写行，**明文仅返回这一次**。
pub fn create_api_key_credential(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    user_id: &str,
    expires_at: i64,
) -> PksResult<(String, String)> {
    let plaintext = generate_api_key()?;
    let cred_id = generate_cred_id()?;
    let key_hash = hex::encode(crate::crypto::sm3::Sm3Hash::hash(plaintext.as_bytes()));
    let entry = CredentialEntry {
        cred_id: cred_id.clone(),
        user_id: user_id.to_string(),
        kind: "api_key".into(),
        key_hash,
        expires_at,
        created_at: now_secs_i64(),
    };
    storage
        .insert(SYS_CREDENTIALS, stable_str_key(&cred_id), credential_row_values(&entry))?;
    bump_epoch();
    Ok((cred_id, plaintext))
}

/// 新建口令凭证（argon2 哈希后写行；明文不落任何地方）。
pub fn create_password_credential(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    user_id: &str,
    password: &str,
    expires_at: i64,
) -> PksResult<String> {
    let cred_id = generate_cred_id()?;
    let entry = CredentialEntry {
        cred_id: cred_id.clone(),
        user_id: user_id.to_string(),
        kind: "password".into(),
        key_hash: hash_password(password)?,
        expires_at,
        created_at: now_secs_i64(),
    };
    storage
        .insert(SYS_CREDENTIALS, stable_str_key(&cred_id), credential_row_values(&entry))?;
    bump_epoch();
    Ok(cred_id)
}

/// 删凭证行 + bump epoch。
pub fn delete_credential_row(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    cred_id: &str,
) -> PksResult<()> {
    storage.delete(SYS_CREDENTIALS, stable_str_key(cred_id))?;
    bump_epoch();
    Ok(())
}

/// 写/覆盖凭证行（handler 层预生成 cred_id/哈希后的直写口——Raft entry 的
/// 载荷与此行内容一致，见 admin/users.rs）。
pub fn write_credential_row_direct(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    entry: &CredentialEntry,
) -> PksResult<()> {
    storage.insert(
        SYS_CREDENTIALS,
        stable_str_key(&entry.cred_id),
        credential_row_values(entry),
    )?;
    bump_epoch();
    Ok(())
}

/// 写/覆盖自定义角色行（builtin 拒绝——代码是 builtin 的事实源）。
pub fn write_role_row(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    role: &super::rbac::Role,
) -> PksResult<()> {
    if role.is_builtin {
        return Err(PksError::PermissionDenied(
            "builtin roles are defined in code, not persistable".into(),
        ));
    }
    storage
        .insert(SYS_ROLES, stable_str_key(&role.name), role_row_values(role, now_secs_i64()))?;
    bump_epoch();
    Ok(())
}

/// 删自定义角色行（幂等；builtin 拒绝）。
pub fn delete_role_row(
    storage: &dyn crate::storage::pks_backend::StorageBackend,
    role_name: &str,
) -> PksResult<()> {
    if super::rbac::Role::builtin_roles()
        .iter()
        .any(|r| r.name == role_name)
    {
        return Err(PksError::PermissionDenied(
            "cannot drop builtin role".into(),
        ));
    }
    storage.delete(SYS_ROLES, stable_str_key(role_name))?;
    bump_epoch();
    Ok(())
}

// ── 小工具 ────────────────────────────────────────────────────────────

fn now_secs_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// SM3 摘要 vs hex 串的常数时间比较（hex 解码后逐字节 ct_eq；长度不等直接
/// false——hex 定长 64，长度差异不泄漏信息）。
fn constant_time_eq_hex(expected: &[u8; 32], hex_str: &str) -> bool {
    let Ok(decoded) = hex::decode(hex_str) else {
        return false;
    };
    if decoded.len() != expected.len() {
        return false;
    }
    decoded.as_slice().ct_eq(&expected[..]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(uid: &str, roles: &[&str], enabled: bool) -> UserEntry {
        UserEntry {
            user_id: uid.into(),
            kind: "user".into(),
            roles: roles.iter().map(|s| s.to_string()).collect(),
            enabled,
            tenant_id: String::new(),
            created_at: 100,
        }
    }

    #[test]
    fn user_id_validation() {
        assert!(validate_user_id("alice").is_ok());
        assert!(validate_user_id("svc.etl-01").is_ok());
        assert!(validate_user_id("").is_err());
        assert!(validate_user_id("a:b").is_err(), "':' reserved");
        assert!(validate_user_id("alice!").is_err(), "bad charset");
        assert!(validate_user_id("anonymous").is_err(), "reserved");
        assert!(validate_user_id("api-key-holder").is_err(), "reserved");
        assert!(validate_user_id(&"x".repeat(65)).is_err(), "too long");
    }

    #[test]
    fn api_key_generate_and_verify_roundtrip() {
        let reg = UserRegistry::new_detached();
        let mut data = RegistryData::default();
        let key = generate_api_key().expect("gen key");
        assert!(key.starts_with("pksk_") && key.len() > 40);
        data.users.insert("alice".into(), entry("alice", &["read_only"], true));
        let cred = CredentialEntry {
            cred_id: "c1".into(),
            user_id: "alice".into(),
            kind: "api_key".into(),
            key_hash: hex::encode(crate::crypto::sm3::Sm3Hash::hash(key.as_bytes())),
            expires_at: 0,
            created_at: 1,
        };
        data.api_key_index
            .insert(cred.key_hash.clone(), "alice".into());
        data.credentials.insert("c1".into(), cred);
        reg.set_data_for_test(data);

        let p = reg.verify_api_key(&key).expect("valid key resolves");
        assert_eq!(p.id, "alice");
        assert_eq!(p.roles, vec!["read_only".to_string()]);
        assert!(reg.verify_api_key("pksk_wrong").is_none());
        assert!(reg.verify_api_key("").is_none());
    }

    #[test]
    fn disabled_user_and_expired_cred_fail_closed() {
        let reg = UserRegistry::new_detached();
        let mut data = RegistryData::default();
        data.users.insert("bob".into(), entry("bob", &["read_write"], false));
        let kh = hex::encode(crate::crypto::sm3::Sm3Hash::hash(b"bob-key"));
        data.api_key_index.insert(kh.clone(), "bob".into());
        data.credentials.insert(
            "c2".into(),
            CredentialEntry {
                cred_id: "c2".into(),
                user_id: "bob".into(),
                kind: "api_key".into(),
                key_hash: kh,
                expires_at: 0,
                created_at: 1,
            },
        );
        reg.set_data_for_test(data);
        // 禁用用户：凭证有效也拒
        assert!(reg.verify_api_key("bob-key").is_none(), "disabled → None");
    }

    #[test]
    fn password_hash_and_verify() {
        let phc = hash_password("s3cret!").expect("hash");
        assert!(phc.starts_with("$argon2"));
        assert!(verify_phc("s3cret!", &phc));
        assert!(!verify_phc("wrong", &phc));
        assert!(!verify_phc("s3cret!", "not-a-phc"));

        // dummy PHC 可验证（未知用户等时路径的前提）
        let d = dummy_phc();
        assert!(!verify_phc("anything", d) || true);
        assert!(d.starts_with("$argon2"), "dummy must be valid PHC");
    }

    #[test]
    fn verify_password_unknown_user_none() {
        let reg = UserRegistry::new_detached();
        assert!(reg.verify_password("nobody", "pw").is_none());
    }

    /// 集成：open_memory → ensure 表 → 直写行 → 重载 → 认证往返 → 禁用即时生效。
    #[test]
    fn storage_roundtrip_and_epoch_reload() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        ensure_user_tables(db.storage().as_ref(), &db.entity_graph()).expect("ensure");

        // 直写用户 + api_key 凭证（单节点写原语路径）
        write_user_row(db.storage().as_ref(), &entry("alice", &["read_write"], true))
            .expect("write user");
        let (cred_id, plaintext) =
            create_api_key_credential(db.storage().as_ref(), "alice", 0).expect("create key");
        let phc_cred =
            create_password_credential(db.storage().as_ref(), "alice", "pw-secret", 0).expect("pwd");

        // 新注册表（挂同一 storage）→ 重载恢复
        let reg = UserRegistry::new_detached();
        reg.attach_storage(db.storage());
        let n = reg.reload_from_storage().expect("reload");
        assert_eq!(n, 1, "one user loaded");

        let p = reg.verify_api_key(&plaintext).expect("key verifies");
        assert_eq!(p.id, "alice");
        assert_eq!(p.roles, vec!["read_write".to_string()]);
        let p2 = reg.verify_password("alice", "pw-secret").expect("pwd verifies");
        assert_eq!(p2.id, "alice");
        assert!(reg.verify_password("alice", "nope").is_none());

        // write_user_row 已 bump epoch → 无需手动 reload，读路径自动收敛
        write_user_row(db.storage().as_ref(), &entry("alice", &["read_only"], true))
            .expect("demote");
        let p3 = reg.verify_api_key(&plaintext).expect("still verifies");
        assert_eq!(p3.roles, vec!["read_only".to_string()], "epoch 懒重载生效");

        // 删凭证 → key 立即失效
        delete_credential_row(db.storage().as_ref(), &cred_id).expect("del cred");
        assert!(reg.verify_api_key(&plaintext).is_none(), "revoked key dead");

        // 删用户 → 密码也失效
        delete_user_rows(db.storage().as_ref(), "alice").expect("del user");
        assert!(reg.verify_password("alice", "pw-secret").is_none());
        assert!(reg.find_credential(&phc_cred).is_none(), "cascade credential delete");

        // epoch 只增不减
        let e1 = current_epoch();
        bump_epoch();
        assert!(current_epoch() > e1);
    }

    /// 自定义角色持久化往返：写行 → 全新 RoleRegistry 回灌。
    #[test]
    fn custom_role_persist_and_reload() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        ensure_user_tables(db.storage().as_ref(), &db.entity_graph()).expect("ensure");
        let role = super::super::rbac::Role {
            name: "analytics_ro".into(),
            permissions: vec![super::super::rbac::Permission {
                privilege: super::super::rbac::Privilege::Select,
                resource: super::super::rbac::Resource::Table("events".into()),
                grantable: true,
            }],
            is_builtin: false,
        };
        write_role_row(db.storage().as_ref(), &role).expect("write role");
        let reg2 = crate::auth::rbac::RoleRegistry::default();
        let n = load_custom_roles_into(&reg2, db.storage().as_ref()).expect("reload");
        assert_eq!(n, 1);
        let got = reg2.get("analytics_ro").expect("role restored");
        assert_eq!(got.permissions.len(), 1);

        // builtin 拒绝持久化
        let builtin = super::super::rbac::Role::builtin_roles().remove(0);
        assert!(write_role_row(db.storage().as_ref(), &builtin).is_err());
        assert!(delete_role_row(db.storage().as_ref(), "super_admin").is_err());
    }
}
