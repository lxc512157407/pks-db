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

fn str_field(name: &str) -> pks_common::entity::field::FieldDef {
    pks_common::entity::field::FieldDef {
        name: name.into(),
        field_type: pks_common::entity::field::FieldType::String,
        nullable: false,
        ..Default::default()
    }
}

fn i64_field(name: &str) -> pks_common::entity::field::FieldDef {
    pks_common::entity::field::FieldDef {
        name: name.into(),
        field_type: pks_common::entity::field::FieldType::I64,
        nullable: false,
        ..Default::default()
    }
}

fn bool_field(name: &str) -> pks_common::entity::field::FieldDef {
    pks_common::entity::field::FieldDef {
        name: name.into(),
        field_type: pks_common::entity::field::FieldType::Bool,
        nullable: false,
        ..Default::default()
    }
}

fn entity_def(
    table: &str,
    fields: Vec<pks_common::entity::field::FieldDef>,
) -> pks_common::entity::EntityDef {
    pks_common::entity::EntityDef {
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

fn user_row_values(u: &UserEntry) -> HashMap<String, serde_json::Value> {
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

fn credential_row_values(c: &CredentialEntry) -> HashMap<String, serde_json::Value> {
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

fn role_row_values(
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
pub(super) fn scan_registry_data(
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
                        "{} 脏数据行跳过（user_id/kind 缺失）",
                        SYS_USERS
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
                        "{} 脏数据行跳过（字段缺失）",
                        SYS_CREDENTIALS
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
                "{} 脏数据行跳过（role_json 缺失）",
                SYS_ROLES
            );
            continue;
        };
        let Ok(role) = serde_json::from_str::<crate::rbac::Role>(&role_json) else {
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
