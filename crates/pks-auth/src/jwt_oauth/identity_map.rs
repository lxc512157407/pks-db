//! 外部身份→本地 principal 映射注册表（__pks_identity_map 系统表 + 内存 DashMap）。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

use super::SYS_IDENTITY_MAP;

// ── 内存映射注册表 ──────────────────────────────────────────────────────

/// 外部身份→本地 principal 映射条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityMapEntry {
    pub issuer: String,
    pub subject: String,
    /// 本地 principal id（UserRegistry 用户目录权威源）
    pub principal_id: String,
    /// 空 = 默认租户（None）
    #[serde(default)]
    pub tenant_id: String,
    /// 软吊销位（即时生效，审计留痕）
    #[serde(default)]
    pub revoked: bool,
    /// 签发密迹（轮换后批量吊销追踪用，P1 生效，P0b 记录）
    #[serde(default)]
    pub kid: String,
}

/// `(issuer, subject)` → entry 内存注册表（启动加载 + 超管 DML 写穿，
/// `IdentityGroupRegistry` 同款进程级先例）。
#[derive(Default)]
pub struct IdentityMapRegistry {
    map: DashMap<(String, String), IdentityMapEntry>,
}

impl IdentityMapRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, entry: IdentityMapEntry) {
        self.map
            .insert((entry.issuer.clone(), entry.subject.clone()), entry);
    }

    pub fn get(&self, issuer: &str, subject: &str) -> Option<IdentityMapEntry> {
        self.map
            .get(&(issuer.to_string(), subject.to_string()))
            .map(|r| r.clone())
    }

    /// 吊销（软删）；幂等。返回是否存在。
    pub fn revoke(&self, issuer: &str, subject: &str) -> bool {
        self.map
            .get_mut(&(issuer.to_string(), subject.to_string()))
            .map(|mut e| {
                e.revoked = true;
                true
            })
            .unwrap_or(false)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&self) {
        self.map.clear();
    }

    /// 从 `__pks_identity_map` 系统表全量重载（builder 启动时调用；
    /// `IdentityGroupRegistry::load_from_storage` 同款权威清空再灌语义）。
    pub fn load_from_storage(
        &self,
        storage: &dyn pks_common::storage_backend::StorageBackend,
    ) -> pks_common::error::PksResult<usize> {
        use pks_common::value::CompactValue;
        self.clear();
        let rows = match storage.scan(SYS_IDENTITY_MAP) {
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
            let revoked = |name: &str| -> bool {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .is_some_and(|v| matches!(v, CompactValue::Bool(true)))
            };
            match (get("issuer"), get("subject"), get("principal_id")) {
                (Some(iss), Some(sub), Some(pid))
                    if !iss.is_empty() && !sub.is_empty() && !pid.is_empty() =>
                {
                    self.upsert(IdentityMapEntry {
                        issuer: iss,
                        subject: sub,
                        principal_id: pid,
                        tenant_id: get("tenant_id").unwrap_or_default(),
                        revoked: revoked("revoked"),
                        kid: get("kid").unwrap_or_default(),
                    });
                    n += 1;
                }
                _ => tracing::warn!(key = row.key, "identity_map 脏数据行跳过"),
            }
        }
        Ok(n)
    }
}

/// 进程级注册表实例（认证分支与超管 DML API 共享同一份）。
pub fn global_map_registry() -> Arc<IdentityMapRegistry> {
    static REG: once_cell::sync::Lazy<Arc<IdentityMapRegistry>> =
        once_cell::sync::Lazy::new(|| Arc::new(IdentityMapRegistry::new()));
    Arc::clone(&REG)
}

// ── 系统表定义与持久化（identity_links 全套先例）────────────────────────

/// 判断错误是否表示"表/命名空间不存在"。
fn is_table_missing(e: &pks_common::error::PksError) -> bool {
    use pks_common::error::PksError;
    match e {
        PksError::TableNotFound(_) => true,
        // PaxBackend 对缺失表的 scan 报 StorageError("table X not found")。
        PksError::StorageError(msg) if msg.contains(" not found") || msg.contains("不存在") => {
            true
        }
        PksError::BitcaskEngine(inner) => {
            let msg = inner.to_string();
            msg.contains("namespace not found")
                || msg.contains("不存在")
                || (msg.contains("table ") && msg.contains(" not found"))
        }
        _ => false,
    }
}

/// `(issuer, subject)` → 稳定行 key（SipHash，identity_links 同策略）。
fn stable_pair_key(issuer: &str, subject: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{issuer}\u{0}{subject}").hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

/// `__pks_identity_map` 表定义（8 字段，见设计文档 §2.1；kid/expires_at 由
/// mapping 行与 token 各自兜底——`expires_at` 列留 P1 接 IdP 无 exp 场景）。
pub fn identity_map_entity_def() -> pks_common::entity::EntityDef {
    use pks_common::entity::field::{FieldDef, FieldType};
    pks_common::entity::EntityDef {
        table_name: SYS_IDENTITY_MAP.into(),
        fields: vec![
            FieldDef {
                name: "issuer".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "subject".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "principal_id".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "tenant_id".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "revoked".into(),
                field_type: FieldType::Bool,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "kid".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保系统表存在（幂等；storage 层直建 + entity_graph 补注册，
/// `ensure_identity_links_table` 同款——不走用户 DDL 入口避免 B9 前缀拦截）。
pub fn ensure_identity_map_table(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> pks_common::error::PksResult<()> {
    match storage.scan(SYS_IDENTITY_MAP) {
        Ok(_) => Ok(()),
        Err(e) if is_table_missing(&e) => {
            let entity = identity_map_entity_def();
            storage.create_table(&entity)?;
            entity_graph.insert(entity.table_name.clone(), entity);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 超管 DML：写入映射（upsert 写穿内存 + 系统表）。
///
/// 非超管直接拒绝（映射是外部身份的信任根）。
pub fn upsert_identity_mapping(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
    registry: &IdentityMapRegistry,
    entry: IdentityMapEntry,
) -> pks_common::error::PksResult<()> {
    require_super_admin()?;
    ensure_identity_map_table(storage, entity_graph)?;
    let values: HashMap<String, serde_json::Value> = HashMap::from([
        (
            "issuer".into(),
            serde_json::Value::String(entry.issuer.clone()),
        ),
        (
            "subject".into(),
            serde_json::Value::String(entry.subject.clone()),
        ),
        (
            "principal_id".into(),
            serde_json::Value::String(entry.principal_id.clone()),
        ),
        (
            "tenant_id".into(),
            serde_json::Value::String(entry.tenant_id.clone()),
        ),
        ("revoked".into(), serde_json::Value::Bool(entry.revoked)),
        ("kid".into(), serde_json::Value::String(entry.kid.clone())),
    ]);
    storage.insert(
        SYS_IDENTITY_MAP,
        stable_pair_key(&entry.issuer, &entry.subject),
        values,
    )?;
    registry.upsert(entry);
    Ok(())
}

/// 超管 DML：软吊销映射（内存位翻转 + 表行更新；未知映射 → NotFound）。
pub fn revoke_identity(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    registry: &IdentityMapRegistry,
    issuer: &str,
    subject: &str,
) -> pks_common::error::PksResult<()> {
    require_super_admin()?;
    let entry = registry.get(issuer, subject).ok_or_else(|| {
        pks_common::error::PksError::TableNotFound(format!(
            "identity mapping not found: {issuer}/{subject}"
        ))
    })?;
    let updated = IdentityMapEntry {
        revoked: true,
        ..entry
    };
    let values: HashMap<String, serde_json::Value> = HashMap::from([
        (
            "issuer".into(),
            serde_json::Value::String(updated.issuer.clone()),
        ),
        (
            "subject".into(),
            serde_json::Value::String(updated.subject.clone()),
        ),
        (
            "principal_id".into(),
            serde_json::Value::String(updated.principal_id.clone()),
        ),
        (
            "tenant_id".into(),
            serde_json::Value::String(updated.tenant_id.clone()),
        ),
        ("revoked".into(), serde_json::Value::Bool(true)),
        ("kid".into(), serde_json::Value::String(updated.kid.clone())),
    ]);
    storage.insert(SYS_IDENTITY_MAP, stable_pair_key(issuer, subject), values)?;
    registry.revoke(issuer, subject);
    Ok(())
}

// ── Bearer token 验证主入口 ────────────────────────────────────────────

/// task-local 超管校验（DML 门；link_identity 同款语义）。
fn require_super_admin() -> pks_common::error::PksResult<()> {
    match crate::principal_context::current() {
        Some(p) if p.is_super_admin() => Ok(()),
        _ => Err(pks_common::error::PksError::PermissionDenied(
            "身份映射管理仅超管可用（外部身份信任根不能自证）".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use crate::jwt_oauth::identity_map::{is_table_missing, stable_pair_key};

    /// is_table_missing 判定矩阵（本副本含第四形态 BitcaskEngine 包装）：
    /// bitcask 懒建表路径下 NamespaceNotFound 经 `From<EngineError>` 包成
    /// `PksError::BitcaskEngine(Box<dyn Error>)`，靠 Display 消息识别。
    #[test]
    fn is_table_missing_matrix_incl_bitcask() {
        use pks_common::error::PksError;
        // 变体直判
        assert!(is_table_missing(&PksError::TableNotFound("t".into())));
        // StorageError 宽匹配口径（本副本单 contains(" not found")）
        assert!(is_table_missing(&PksError::StorageError(
            "table t not found".into()
        )));
        assert!(is_table_missing(&PksError::StorageError(
            "namespace not found: x".into()
        )));
        // 第四形态：BitcaskEngine 包装（NamespaceNotFound 的 Display）
        let engine_err = std::io::Error::other("namespace not found: __pks_identity_map");
        assert!(is_table_missing(&PksError::BitcaskEngine(Box::new(engine_err))));
        // 中文形态
        assert!(is_table_missing(&PksError::StorageError("表 t 不存在".into())));
        // 非缺表错误
        assert!(!is_table_missing(&PksError::StorageError("disk full".into())));
        assert!(!is_table_missing(&PksError::ValidationError("v".into())));
        // BitcaskEngine 包装的非缺表错误（如 IO）→ false
        let io_err = std::io::Error::other("IO: permission denied");
        assert!(!is_table_missing(&PksError::BitcaskEngine(Box::new(io_err))));
    }

    /// stable_pair_key：确定性 + 不同 (issuer, subject) 不碰撞。
    #[test]
    fn stable_pair_key_deterministic_and_distinct() {
        assert_eq!(
            stable_pair_key("iss-a", "sub-1"),
            stable_pair_key("iss-a", "sub-1")
        );
        assert_ne!(
            stable_pair_key("iss-a", "sub-1"),
            stable_pair_key("iss-a", "sub-2")
        );
        assert_ne!(
            stable_pair_key("iss-a", "sub-1"),
            stable_pair_key("iss-b", "sub-1")
        );
    }
}
