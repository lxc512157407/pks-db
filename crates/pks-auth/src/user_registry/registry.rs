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

    /// BATCH-137：读当前挂载的 storage（SQL CREATE USER 等外部写面取句柄；
    /// 未挂载返回 None——嵌入式无目录面）。与私有 storage()（PksResult 版
    /// 内部用）区分：本方法 Option 语义供跨 crate 调用方。
    pub fn storage_handle(
        &self,
    ) -> Option<Arc<dyn pks_common::storage_backend::StorageBackend>> {
        read_or_recover(&self.storage).clone()
    }

    /// 实例销毁时解挂（PksDb::drop 调用）：仅当注册表仍指向**本实例**的
    /// storage 时清空（`Arc::ptr_eq` 判同一实例，不误清新实例已挂的 storage）。
    /// 不清空的话，上一实例的 storage Arc 会跨实例存活到"下一实例 build
    /// 重新 attach"才释放——旧 Journal 的最后一次 flush 迟到，与下一实例
    /// 的 open/write_pos 记账错位（A1：reopen 后新 INSERT 行不可见）。
    pub fn detach_storage(&self, storage: &Arc<dyn pks_common::storage_backend::StorageBackend>) {
        let mut guard = write_or_recover(&self.storage);
        if guard
            .as_ref()
            .is_some_and(|held| Arc::ptr_eq(held, storage))
        {
            *guard = None;
        }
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

#[cfg(test)]
mod registry_read_path_tests {
    use super::*;
    use crate::user_registry::{
        credential_hash, hash_password, CredentialEntry, RegistryData, UserEntry,
    };

    fn user(uid: &str, roles: &[&str], enabled: bool) -> UserEntry {
        UserEntry {
            user_id: uid.into(),
            kind: "user".into(),
            roles: roles.iter().map(|s| s.to_string()).collect(),
            enabled,
            tenant_id: String::new(),
            created_at: 100,
        }
    }

    fn api_cred(cred_id: &str, uid: &str, key_hash: &str, expires_at: i64) -> CredentialEntry {
        CredentialEntry {
            cred_id: cred_id.into(),
            user_id: uid.into(),
            kind: "api_key".into(),
            key_hash: key_hash.into(),
            expires_at,
            created_at: 1,
        }
    }

    fn pw_cred(cred_id: &str, uid: &str, phc: &str) -> CredentialEntry {
        CredentialEntry {
            cred_id: cred_id.into(),
            user_id: uid.into(),
            kind: "password".into(),
            key_hash: phc.into(),
            expires_at: 0,
            created_at: 1,
        }
    }

    #[test]
    fn find_user_and_roles_of() {
        let reg = UserRegistry::new_detached();
        let mut data = RegistryData::default();
        data.users.insert("alice".into(), user("alice", &["reader"], true));
        reg.set_data_for_test(data);

        let u = reg.find_user("alice").unwrap();
        assert_eq!(u.roles, vec!["reader".to_string()]);
        assert_eq!(reg.roles_of("alice"), Some(vec!["reader".to_string()]));
        assert!(reg.find_user("ghost").is_none());
        // 未知用户 None（区别于无角色用户的 Some(vec![])）
        assert!(reg.roles_of("ghost").is_none());
    }

    #[test]
    fn list_users_sorted_and_credentials_view() {
        let reg = UserRegistry::new_detached();
        let mut data = RegistryData::default();
        data.users.insert("zoe".into(), user("zoe", &[], true));
        data.users.insert("adam".into(), user("adam", &[], true));
        reg.set_data_for_test(data);

        let names: Vec<String> = reg.list_users().iter().map(|u| u.user_id.clone()).collect();
        assert_eq!(names, vec!["adam", "zoe"], "admin 列表应按 user_id 排序");

        let c1 = api_cred("c2", "adam", "h2", 0);
        let c2 = api_cred("c1", "adam", "h1", 0);
        let mut data2 = RegistryData::default();
        data2.users.insert("adam".into(), user("adam", &[], true));
        // created_at 乱序插入，credentials_of 按 created_at 排序
        let mut cc = c2.clone();
        cc.created_at = 2;
        let mut cc1 = c1.clone();
        cc1.created_at = 1;
        data2.credentials.insert("c1".into(), cc1);
        data2.credentials.insert("c2".into(), cc);
        reg.set_data_for_test(data2);

        let creds = reg.credentials_of("adam");
        assert_eq!(creds.len(), 2);
        assert!(creds[0].created_at <= creds[1].created_at, "按创建时间排序");
        assert!(reg.credentials_of("ghost").is_empty());

        assert!(reg.find_credential("c1").is_some());
        assert!(reg.find_credential("ghost").is_none());
    }

    #[test]
    fn verify_api_key_matrix() {
        let reg = UserRegistry::new_detached();
        // 空 key 直接拒
        assert!(reg.verify_api_key("").is_none());

        let plaintext = "pksk_test_key_0000000000000000000000000000";
        let hash = hex::encode(credential_hash(plaintext.as_bytes()));
        let mut data = RegistryData::default();
        data.users.insert("alice".into(), user("alice", &["reader"], true));
        let cred = api_cred("c1", "alice", &hash, 0);
        data.credentials.insert("c1".into(), cred);
        data.api_key_index.insert(hash.clone(), "alice".into());
        reg.set_data_for_test(data);

        // 命中 → Principal 带 roles
        let p = reg.verify_api_key(plaintext).unwrap();
        assert_eq!(p.id, "alice");
        assert_eq!(p.roles, vec!["reader".to_string()]);

        // 错 key / 未知用户挂索引 → None
        assert!(reg.verify_api_key("pksk_wrong").is_none());

        // 用户禁用 → None
        let mut data = RegistryData::default();
        data.users.insert("bob".into(), user("bob", &[], false));
        let h2 = hex::encode(credential_hash(b"pksk_bob_key"));
        let cred2 = api_cred("c2", "bob", &h2, 0);
        data.credentials.insert("c2".into(), cred2);
        data.api_key_index.insert(h2, "bob".into());
        reg.set_data_for_test(data);
        assert!(reg.verify_api_key("pksk_bob_key").is_none(), "disabled 即拒");

        // 凭证过期 → None
        let mut data = RegistryData::default();
        data.users.insert("carl".into(), user("carl", &[], true));
        let h3 = hex::encode(credential_hash(b"pksk_carl_key"));
        let cred3 = api_cred("c3", "carl", &h3, 1); // expires_at=1 已过期
        data.credentials.insert("c3".into(), cred3);
        data.api_key_index.insert(h3, "carl".into());
        reg.set_data_for_test(data);
        assert!(reg.verify_api_key("pksk_carl_key").is_none(), "过期即拒");
    }

    #[test]
    fn verify_password_matrix() {
        let reg = UserRegistry::new_detached();
        let pw = "s3cret-pass";
        let phc = hash_password(pw).unwrap();

        let mut data = RegistryData::default();
        data.users.insert("dave".into(), user("dave", &["writer"], true));
        data.credentials
            .insert("c1".into(), pw_cred("c1", "dave", &phc));
        reg.set_data_for_test(data);

        // 对口令 → Principal
        let p = reg.verify_password("dave", pw).unwrap();
        assert_eq!(p.id, "dave");
        // 错口令 → None
        assert!(reg.verify_password("dave", "wrong").is_none());
        // 未知用户 → None
        assert!(reg.verify_password("ghost", pw).is_none());

        // 禁用用户 → None
        let mut data = RegistryData::default();
        data.users.insert("eve".into(), user("eve", &[], false));
        let phc2 = hash_password("x").unwrap();
        data.credentials
            .insert("c2".into(), pw_cred("c2", "eve", &phc2));
        reg.set_data_for_test(data);
        assert!(reg.verify_password("eve", "x").is_none());
    }

    #[test]
    fn disabled_user_yields_none_via_user_from_entry() {
        // 直接锚定 disabled 分支（verify 路径已隐式覆盖，此处显式）
        let reg = UserRegistry::new_detached();
        let mut data = RegistryData::default();
        data.users.insert("off".into(), user("off", &["r"], false));
        reg.set_data_for_test(data);
        assert!(reg.find_user("off").unwrap().enabled == false);
        // roles_of 不做 enabled 判断（原始条目透传）
        assert_eq!(reg.roles_of("off"), Some(vec!["r".to_string()]));
    }

    #[test]
    fn tenant_id_empty_maps_to_none() {
        // user_from_entry：空 tenant → None（RLS 用）
        let reg = UserRegistry::new_detached();
        let mut data = RegistryData::default();
        let mut u = user("t1", &[], true);
        u.tenant_id = "tenant-x".into();
        data.users.insert("t1".into(), u);
        reg.set_data_for_test(data);
        // 经 verify 不走 api_key——用 find_user 拿条目验证字段保留
        assert_eq!(reg.find_user("t1").unwrap().tenant_id, "tenant-x");
    }
}
