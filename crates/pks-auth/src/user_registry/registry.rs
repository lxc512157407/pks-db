use super::GLOBAL_EPOCH;
use super::crypto::verify_phc;
use super::crypto::{constant_time_eq_hex, credential_hash, now_secs_i64};
use super::persist::scan_registry_data;
use super::{CredentialEntry, RegistryData, UserEntry, UserRegistry};
use crate::principal::{Principal, PrincipalKind};
use pks_common::error::{PksError, PksResult};
use pks_common::lock_util::{read_or_recover, write_or_recover};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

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
    pub fn attach_storage(&self, storage: Arc<dyn pks_common::storage_backend::StorageBackend>) {
        *write_or_recover(&self.storage) = Some(storage);
    }

    fn storage(&self) -> PksResult<Arc<dyn pks_common::storage_backend::StorageBackend>> {
        read_or_recover(&self.storage)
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
        *write_or_recover(&self.data) = Arc::new(data);
        self.loaded_epoch
            .store(GLOBAL_EPOCH.load(Ordering::Acquire), Ordering::Release);
        Ok(n)
    }

    /// epoch 落后则重载（读路径入口统一调用；双检查防重扫风暴）。
    fn maybe_reload(&self) {
        if self.loaded_epoch.load(Ordering::Acquire) == GLOBAL_EPOCH.load(Ordering::Acquire) {
            return;
        }
        // 锁中毒 = 前持锁线程 panic；降级恢复继续重载（注册表数据可全量重建，无毒可言）
        let _guard = self
            .reload_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        read_or_recover(&self.data).clone()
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
        let expected = credential_hash(api_key.as_bytes());
        let snap = self.snapshot();
        let now = now_secs_i64();
        for (hash_hex, user_id) in &snap.api_key_index {
            if !constant_time_eq_hex(&expected, hash_hex) {
                continue;
            }
            let cred = snap
                .credentials
                .values()
                .find(|c| c.kind == "api_key" && &c.user_id == user_id && c.key_hash == *hash_hex);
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
        let ok = creds.iter().any(|c| verify_phc(password, &c.key_hash));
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
        v.sort_by_key(|c| c.created_at);
        v
    }

    /// 按凭证 id 查（吊销前确认存在用）。
    pub fn find_credential(&self, cred_id: &str) -> Option<CredentialEntry> {
        self.snapshot().credentials.get(cred_id).cloned()
    }

    /// 测试钩子：直接注入快照（不碰 storage——纯逻辑单测用）。
    /// （Plan34 S4-1：去 cfg(test) 门——回根集成测试经根包也需构造独立实例）
    pub fn set_data_for_test(&self, data: RegistryData) {
        *write_or_recover(&self.data) = Arc::new(data);
        self.loaded_epoch
            .store(GLOBAL_EPOCH.load(Ordering::Acquire), Ordering::Release);
    }

    /// 测试钩子：构造独立实例（避开进程级单例的用例间污染）。
    /// （Plan34 S4-1：去 cfg(test) 门——回根集成测试经根包也需构造独立实例）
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
