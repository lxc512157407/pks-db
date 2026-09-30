//! 行构造辅助（自 persist/mod.rs 1:1 下沉）：user/credential/role 行值构造 + ensure_user_tables。

use super::GLOBAL_EPOCH;
use super::RegistryData;
use super::bump_epoch;
use super::super::crypto::{
    RESERVED_USER_IDS, credential_hash, generate_api_key, generate_cred_id, hash_password,
    now_secs_i64,
};
use super::{CredentialEntry, SYS_CREDENTIALS, SYS_ROLES, SYS_USERS, UserEntry};
use pks_common::error::{PksError, PksResult};
use std::collections::HashMap;


/// user_id 合法性：非空、≤64、字符集 [A-Za-z0-9_.-]、不含 ':'（owner_stamp
/// 的 "{tenant}:{id}" 分隔符——防归属值歧义）、不在保留名单。

pub use super::fields::validate_user_id;
pub(crate) use super::fields::{is_table_missing, stable_str_key, str_field, i64_field, bool_field, entity_def};

pub fn ensure_user_tables(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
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

pub(crate) fn user_row_values(u: &UserEntry) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        (
            "user_id".into(),
            serde_json::Value::String(u.user_id.clone()),
        ),
        ("kind".into(), serde_json::Value::String(u.kind.clone())),
        (
            "roles".into(),
            serde_json::Value::String(serde_json::to_string(&u.roles).unwrap_or_default()),
        ),
        ("enabled".into(), serde_json::Value::Bool(u.enabled)),
        (
            "tenant_id".into(),
            serde_json::Value::String(u.tenant_id.clone()),
        ),
        ("created_at".into(), serde_json::Value::from(u.created_at)),
    ])
}

pub(crate) fn credential_row_values(c: &CredentialEntry) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        (
            "cred_id".into(),
            serde_json::Value::String(c.cred_id.clone()),
        ),
        (
            "user_id".into(),
            serde_json::Value::String(c.user_id.clone()),
        ),
        ("kind".into(), serde_json::Value::String(c.kind.clone())),
        (
            "key_hash".into(),
            serde_json::Value::String(c.key_hash.clone()),
        ),
        ("expires_at".into(), serde_json::Value::from(c.expires_at)),
        ("created_at".into(), serde_json::Value::from(c.created_at)),
    ])
}

pub(crate) fn role_row_values(
    role: &crate::rbac::Role,
    created_at: i64,
) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        (
            "role_name".into(),
            serde_json::Value::String(role.name.clone()),
        ),
        (
            "role_json".into(),
            serde_json::Value::String(serde_json::to_string(role).unwrap_or_default()),
        ),
        (
            "is_builtin".into(),
            serde_json::Value::Bool(role.is_builtin),
        ),
        ("created_at".into(), serde_json::Value::from(created_at)),
    ])
}

/// 整表扫描构建快照（脏行跳过告警，不阻断——凭证缺失只影响该用户认证，
/// 不影响其他用户与隔离底线）。
pub fn scan_registry_data(
    storage: &dyn pks_common::storage_backend::StorageBackend,
) -> PksResult<RegistryData> {
    use pks_common::value::CompactValue;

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
    fn field<'a>(row: &'a pks_common::value::Row, name: &str) -> Option<&'a CompactValue> {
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
                    tracing::warn!(
                        key = row.key,
                        table = SYS_USERS,
                        "dirty row skipped (user_id/kind missing)"
                    );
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
                        tenant_id: field(&row, "tenant_id")
                            .and_then(cv_str)
                            .unwrap_or_default(),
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
                    tracing::warn!(
                        key = row.key,
                        table = SYS_CREDENTIALS,
                        "dirty row skipped (fields missing)"
                    );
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
