use super::GLOBAL_EPOCH;
use super::RegistryData;
use super::bump_epoch;
use super::crypto::{
    RESERVED_USER_IDS, credential_hash, generate_api_key, generate_cred_id, hash_password,
    now_secs_i64,
};
use super::{CredentialEntry, SYS_CREDENTIALS, SYS_ROLES, SYS_USERS, UserEntry};
use pks_common::error::{PksError, PksResult};
use std::collections::HashMap;

/// 扫描自定义角色并回灌 RoleRegistry（builder 启动调用——修"重启即丢"）。
/// 只加载非 builtin 行（builtin 以代码为准，存量快照可能落后于代码语义）。
pub fn load_custom_roles_into(
    role_registry: &crate::RoleRegistry,
    storage: &dyn pks_common::storage_backend::StorageBackend,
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
                    pks_common::value::CompactValue::SmallStr(s) => Some(s.as_str().to_string()),
                    pks_common::value::CompactValue::String(s) => Some(s.clone()),
                    _ => None,
                })
        };
        let Some(role_json) = get("role_json") else {
            tracing::warn!(
                key = row.key,
                table = SYS_ROLES,
                "dirty row skipped (role_json missing)"
            );
            continue;
        };
        let Ok(role) = serde_json::from_str::<crate::rbac::Role>(&role_json) else {
            tracing::warn!(key = row.key, table = SYS_ROLES, "role deserialization failed, skipped");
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
    storage: &dyn pks_common::storage_backend::StorageBackend,
    u: &UserEntry,
) -> PksResult<()> {
    storage.insert(SYS_USERS, stable_str_key(&u.user_id), user_row_values(u))?;
    bump_epoch();
    Ok(())
}

/// 删用户行 + 连带删其全部凭证行 + bump epoch。
pub fn delete_user_rows(
    storage: &dyn pks_common::storage_backend::StorageBackend,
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
                    pks_common::value::CompactValue::SmallStr(s) => Some(s.as_str() == user_id),
                    pks_common::value::CompactValue::String(s) => Some(s == user_id),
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
    storage: &dyn pks_common::storage_backend::StorageBackend,
    user_id: &str,
    expires_at: i64,
) -> PksResult<(String, String)> {
    let plaintext = generate_api_key()?;
    let cred_id = generate_cred_id()?;
    let key_hash = hex::encode(credential_hash(plaintext.as_bytes()));
    let entry = CredentialEntry {
        cred_id: cred_id.clone(),
        user_id: user_id.to_string(),
        kind: "api_key".into(),
        key_hash,
        expires_at,
        created_at: now_secs_i64(),
    };
    storage.insert(
        SYS_CREDENTIALS,
        stable_str_key(&cred_id),
        credential_row_values(&entry),
    )?;
    bump_epoch();
    Ok((cred_id, plaintext))
}

/// BATCH-137：以**指定明文**建 api_key 类凭证（SM3(明文) 落盘）——
/// SQL CREATE USER 的密码双凭证之一：pgwire cleartext 面经
/// `verify_api_key`（常量时间 SM3 比对）校验「密码=API Key」语义。
/// 与 `create_api_key_credential`（随机生成、返回明文一次）的区别：
/// 明文由调用方给定（用户输入的密码），本函数不产生也不返回明文。
pub fn create_api_key_credential_from_password(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    user_id: &str,
    password: &str,
    expires_at: i64,
) -> PksResult<String> {
    let cred_id = generate_cred_id()?;
    let entry = CredentialEntry {
        cred_id: cred_id.clone(),
        user_id: user_id.to_string(),
        kind: "api_key".into(),
        key_hash: hex::encode(credential_hash(password.as_bytes())),
        expires_at,
        created_at: now_secs_i64(),
    };
    storage.insert(
        SYS_CREDENTIALS,
        stable_str_key(&cred_id),
        credential_row_values(&entry),
    )?;
    bump_epoch();
    Ok(cred_id)
}

/// 新建口令凭证（argon2 哈希后写行；明文不落任何地方）。
pub fn create_password_credential(
    storage: &dyn pks_common::storage_backend::StorageBackend,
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
    storage.insert(
        SYS_CREDENTIALS,
        stable_str_key(&cred_id),
        credential_row_values(&entry),
    )?;
    bump_epoch();
    Ok(cred_id)
}

/// 删凭证行 + bump epoch。
pub fn delete_credential_row(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    cred_id: &str,
) -> PksResult<()> {
    storage.delete(SYS_CREDENTIALS, stable_str_key(cred_id))?;
    bump_epoch();
    Ok(())
}

/// 写/覆盖凭证行（handler 层预生成 cred_id/哈希后的直写口——Raft entry 的
/// 载荷与此行内容一致，见 admin/users.rs）。
pub fn write_credential_row_direct(
    storage: &dyn pks_common::storage_backend::StorageBackend,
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
    storage: &dyn pks_common::storage_backend::StorageBackend,
    role: &crate::rbac::Role,
) -> PksResult<()> {
    if role.is_builtin {
        return Err(PksError::PermissionDenied(
            "builtin roles are defined in code, not persistable".into(),
        ));
    }
    storage.insert(
        SYS_ROLES,
        stable_str_key(&role.name),
        role_row_values(role, now_secs_i64()),
    )?;
    bump_epoch();
    Ok(())
}

/// 删自定义角色行（幂等；builtin 拒绝）。
pub fn delete_role_row(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    role_name: &str,
) -> PksResult<()> {
    if crate::rbac::Role::builtin_roles()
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

#[cfg(test)]
mod tests;

mod row_helpers;
pub use row_helpers::ensure_user_tables;
pub(crate) use row_helpers::{user_row_values, credential_row_values, role_row_values};
pub use row_helpers::validate_user_id;
pub(crate) use row_helpers::is_table_missing;
pub use row_helpers::scan_registry_data;
mod fields;
use fields::stable_str_key;
