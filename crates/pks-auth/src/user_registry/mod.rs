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

use pks_common::error::{PksError, PksResult};

use super::principal::{Principal, PrincipalKind};

// ── 系统表名 ──────────────────────────────────────────────────────────

/// 用户目录表（user_id 为主键）。
pub use crypto::{credential_hash, dummy_phc, generate_api_key, hash_password, verify_phc};
pub use persist::{
    create_api_key_credential, create_api_key_credential_from_password, create_password_credential,
    delete_credential_row, delete_role_row,
    delete_user_rows, ensure_user_tables, load_custom_roles_into, validate_user_id,
    write_credential_row_direct, write_role_row, write_user_row,
};
pub use registry::global;

mod crypto;
mod persist;
mod registry;

#[cfg(test)]
mod tests;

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
    storage: RwLock<Option<Arc<dyn pks_common::storage_backend::StorageBackend>>>,
    data: RwLock<Arc<RegistryData>>,
    loaded_epoch: AtomicU64,
    reload_lock: Mutex<()>,
}

#[cfg(test)]
mod killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：epoch bump 后 current 同步递增。
    #[test]
    fn killer_epoch_bump_monotonic() {
        let before = current_epoch();
        bump_epoch();
        assert_eq!(current_epoch(), before + 1, "bump 恰 +1");
        bump_epoch();
        assert_eq!(current_epoch(), before + 2, "再 bump 再 +1");
    }
}
