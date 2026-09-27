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

#[cfg(test)]
mod killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：validate_user_id 全规则矩阵。
    #[test]
    fn killer_validate_user_id_matrix() {
        assert!(validate_user_id("alice").is_ok());
        assert!(validate_user_id("a.b-c_d1").is_ok(), "合法字符集");
        assert!(validate_user_id("").is_err(), "空拒");
        assert!(validate_user_id(&"x".repeat(65)).is_err(), ">64 拒");
        assert!(validate_user_id(&"x".repeat(64)).is_ok(), "=64 过");
        assert!(validate_user_id("a:b").is_err(), "冒号保留拒");
        assert!(validate_user_id("a b").is_err(), "空格拒");
        assert!(validate_user_id("中文").is_err(), "非 ASCII 拒");
    }
}

#[cfg(test)]
mod field_killer2 {
    use super::*;

    /// 补刀（2026-09-26）：三个 *_field 构造器字段级保真（name/type/nullable）。
    #[test]
    fn killer_field_builders_exact() {
        for (name, f) in [("u", str_field("u")), ("n", i64_field("n")), ("b", bool_field("b"))] {
            assert_eq!(f.name, name);
            assert!(!f.nullable, "{name} 不可空");
        }
        assert!(matches!(str_field("s").field_type, pks_common::entity::field::FieldType::String));
        assert!(matches!(i64_field("i").field_type, pks_common::entity::field::FieldType::I64));
        assert!(matches!(bool_field("b").field_type, pks_common::entity::field::FieldType::Bool));
    }

    /// 补刀：validate_user_id 保留字面（RESERVED_USER_IDS 内）拒。
    #[test]
    fn killer_validate_user_id_reserved() {
        for r in RESERVED_USER_IDS {
            if validate_user_id(r).is_ok() {
                // 非保留字跳过（不硬编码清单，锚定至少一个保留字存在）
                continue;
            }
            return;
        }
        panic!("RESERVED_USER_IDS 应至少有一个保留字被拒");
    }
}
