use super::super::GLOBAL_EPOCH;
use super::super::RegistryData;
use super::super::bump_epoch;
use super::super::crypto::{
    RESERVED_USER_IDS, credential_hash, generate_api_key, generate_cred_id, hash_password,
    now_secs_i64,
};
use super::super::{CredentialEntry, SYS_CREDENTIALS, SYS_ROLES, SYS_USERS, UserEntry};
use pks_common::error::{PksError, PksResult};
use std::collections::HashMap;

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
pub(crate) fn is_table_missing(e: &PksError) -> bool {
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
pub(crate) fn stable_str_key(name: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

pub(crate) fn str_field(name: &str) -> pks_common::entity::field::FieldDef {
    pks_common::entity::field::FieldDef {
        name: name.into(),
        field_type: pks_common::entity::field::FieldType::String,
        nullable: false,
        ..Default::default()
    }
}

pub(crate) fn i64_field(name: &str) -> pks_common::entity::field::FieldDef {
    pks_common::entity::field::FieldDef {
        name: name.into(),
        field_type: pks_common::entity::field::FieldType::I64,
        nullable: false,
        ..Default::default()
    }
}

pub(crate) fn bool_field(name: &str) -> pks_common::entity::field::FieldDef {
    pks_common::entity::field::FieldDef {
        name: name.into(),
        field_type: pks_common::entity::field::FieldType::Bool,
        nullable: false,
        ..Default::default()
    }
}

pub(crate) fn entity_def(
    table: &str,
    fields: Vec<pks_common::entity::field::FieldDef>,
) -> pks_common::entity::EntityDef {
    pks_common::entity::EntityDef {
        table_name: table.into(),
        fields,
        ..Default::default()
    }
}
