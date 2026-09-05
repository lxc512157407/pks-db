//! 用户/角色管理变更的 WAL 复制通道（plan31 2.1）。
//!
//! # 双路径
//!
//! - **集群多节点**：构造 WalEntry 投 Raft（`replication_hook().on_batch_flushed`，
//!   `run_migration` 同款模板）。Leader 本地 apply + Follower 复制 apply 都由
//!   `state_machine::apply_wal_entry` 驱动：角色走 ACL op（CreateRole/Grant…，
//!   消费端既有），用户/凭证走 DML op（Insert/Update/Delete 通用写表），
//!   尾部 epoch bump 使各节点 UserRegistry 懒重载收敛。
//! - **单节点/嵌入式**：NoopReplicationHook 会静默丢弃 entry（假成功）——
//!   必须分支直写。本模块不直写：由 [`submit`] 返回 [`ApplyPath::Local`]，
//!   调用方（admin handler）执行本地写原语（`user_registry::write_user_row` 等，
//!   内置 bump epoch）。
//!
//! # 编码契约
//!
//! - ACL entry data 与 `state_machine.rs` apply 反序列化严格对齐：
//!   CreateRole = serde_json(Role)；DropRole = 裸 UTF-8 role_name；
//!   GrantPermission = serde_json((role_name, Permission))；
//!   RevokePermission = serde_json((role_name, Privilege, Resource))。
//! - DML entry data = `encode_value_to_bytes` 逐条拼接（`leader_dml::serialize_values`
//!   同编码），**值数组必须按建表字段序**（insert_binary 无字段名，按 schema 序）。
//!
//! # 已知限制（记录入 plan31 债务清单）
//!
//! Multi-Raft 按 `(table, key)` 分片路由——多 shard 部署下一条 ACL entry 只
//! 复制到目标 shard 的 Raft 组；若 shard 是节点分区，非该组节点的 RoleRegistry
//! 不更新（`run_migration` 的 ShardConfigChange 同款限制，非本模块引入）。
//! 单 shard / 复制因子=全节点部署不受影响。mini 集群验证覆盖单 shard 形态。

use crate::engine::PksDb;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::CompactValue;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

/// 变更实际走到的路径（admin handler 据此决定是否还要本地直写）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyPath {
    /// 已投 Raft：Leader/Follower 的 apply 链写表 + 更新注册表，调用方勿再直写
    /// （再写 = 双写竞态）。
    Raft,
    /// 无 runtime / 单节点 / 非 leader：调用方必须执行本地写原语完成变更。
    Local {
        /// Local 的原因（错误消息/审计用）。
        reason: &'static str,
    },
}

/// 判定并投递一批用户/角色变更 entry。
///
/// 集群多节点且本节点是 leader → 投 Raft 返回 [`ApplyPath::Raft`]；
/// 否则返回 [`ApplyPath::Local`]，由调用方走单节点直写原语
/// （`user_registry::write_*` / `RoleRegistry` 直调——单节点无复制需求）。
/// 非 leader 节点收到管理请求时明确报错（不静默转发——HTTP 层无转发先例，
/// 集群部署的管理流量应指向 leader，错误消息给出指引）。
pub fn submit(db: &PksDb, entries: Vec<WalEntry>) -> PksResult<ApplyPath> {
    #[cfg(feature = "distributed")]
    {
        use crate::distributed::types::AckLevel;
        let Some(rt) = db.distributed.as_ref() else {
            return Ok(ApplyPath::Local {
                reason: "no distributed runtime (embedded/single-process)",
            });
        };
        let cfg = rt.config();
        let is_single = cfg.replication.is_single_node();
        if is_single {
            return Ok(ApplyPath::Local {
                reason: "single-node cluster (no Raft replication)",
            });
        }
        if !rt.is_leader() {
            return Err(PksError::PermissionDenied(
                "auth change must be submitted to the leader node".into(),
            ));
        }
        rt.replication_hook()
            .on_batch_flushed(&entries, AckLevel::Majority)
            .map_err(|e| PksError::Internal(format!("raft replicate auth change failed: {e}")))?;
        Ok(ApplyPath::Raft)
    }
    #[cfg(not(feature = "distributed"))]
    {
        let _ = db;
        Ok(ApplyPath::Local {
            reason: "distributed feature not compiled",
        })
    }
}

// ── entry 构造器（admin handler 用）──────────────────────────────────

fn new_entry(op: WalOpType, table: &str, key: i64, data: Vec<u8>) -> WalEntry {
    WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        op,
        table.to_string(),
        key,
        data,
    )
}

/// serde_json::Value → CompactValue（DML entry 值数组用；Json 变体兜底）。
pub fn value_to_compact(v: &serde_json::Value) -> CompactValue {
    match v {
        serde_json::Value::Null => CompactValue::Null,
        serde_json::Value::Bool(b) => CompactValue::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                CompactValue::I64(i)
            } else if let Some(u) = n.as_u64() {
                CompactValue::U64(u)
            } else {
                CompactValue::F64(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => CompactValue::String(s.clone()),
        other => CompactValue::Json(other.clone()),
    }
}

/// 按建表字段序把行值编码成 DML entry 的 data 载荷。
///
/// `field_order` 必须与 ensure_user_tables 的 EntityDef 字段序一致——
/// insert_binary/update_binary 无字段名，按 schema 序落列。
pub fn dml_entry(
    op: WalOpType,
    table: &str,
    key: i64,
    field_order: &[&str],
    row: &std::collections::HashMap<String, serde_json::Value>,
) -> PksResult<WalEntry> {
    debug_assert!(matches!(op, WalOpType::Insert | WalOpType::Update));
    let mut buf = Vec::new();
    use crate::storage::binary_codec::encoding::encode_value_to_bytes;
    for name in field_order {
        let v = row.get(*name).ok_or_else(|| {
            PksError::ValidationError(format!("dml entry missing field '{name}' for {table}"))
        })?;
        encode_value_to_bytes(&value_to_compact(v), &mut buf);
    }
    Ok(new_entry(op, table, key, buf))
}

/// Delete entry（data 空，key 定位行）。
pub fn delete_entry(table: &str, key: i64) -> WalEntry {
    new_entry(WalOpType::Delete, table, key, Vec::new())
}

pub fn create_role_entry(role: &crate::auth::rbac::Role) -> PksResult<WalEntry> {
    let data = serde_json::to_vec(role)
        .map_err(|e| PksError::Internal(format!("serialize role failed: {e}")))?;
    Ok(new_entry(
        WalOpType::CreateRole,
        crate::auth::user_registry::SYS_ROLES,
        0,
        data,
    ))
}

pub fn drop_role_entry(role_name: &str) -> WalEntry {
    new_entry(
        WalOpType::DropRole,
        crate::auth::user_registry::SYS_ROLES,
        0,
        role_name.as_bytes().to_vec(),
    )
}

pub fn grant_permission_entry(
    role_name: &str,
    permission: &crate::auth::rbac::Permission,
) -> PksResult<WalEntry> {
    let data = serde_json::to_vec(&(role_name.to_string(), permission.clone()))
        .map_err(|e| PksError::Internal(format!("serialize permission failed: {e}")))?;
    Ok(new_entry(
        WalOpType::GrantPermission,
        crate::auth::user_registry::SYS_ROLES,
        0,
        data,
    ))
}

pub fn revoke_permission_entry(
    role_name: &str,
    privilege: crate::auth::rbac::Privilege,
    resource: &crate::auth::rbac::Resource,
) -> PksResult<WalEntry> {
    let data = serde_json::to_vec(&(role_name.to_string(), privilege, resource.clone()))
        .map_err(|e| PksError::Internal(format!("serialize revoke failed: {e}")))?;
    Ok(new_entry(
        WalOpType::RevokePermission,
        crate::auth::user_registry::SYS_ROLES,
        0,
        data,
    ))
}

// ── 字段序常量（与 user_registry::ensure_user_tables 严格一致）────────

pub const USERS_FIELD_ORDER: &[&str] = &[
    "user_id",
    "kind",
    "roles",
    "enabled",
    "tenant_id",
    "created_at",
];
pub const CREDENTIALS_FIELD_ORDER: &[&str] = &[
    "cred_id",
    "user_id",
    "kind",
    "key_hash",
    "expires_at",
    "created_at",
];
pub const ROLES_FIELD_ORDER: &[&str] = &["role_name", "role_json", "is_builtin", "created_at"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_shapes_match_apply_contract() {
        // CreateRole data 可被 apply 端同款反序列化还原
        let role = crate::auth::rbac::Role {
            name: "r1".into(),
            permissions: vec![],
            is_builtin: false,
        };
        let e = create_role_entry(&role).unwrap();
        assert_eq!(e.op_type, WalOpType::CreateRole);
        let back: crate::auth::rbac::Role = serde_json::from_slice(&e.data).unwrap();
        assert_eq!(back.name, "r1");

        // DropRole data = 裸 UTF-8
        let e = drop_role_entry("r1");
        assert_eq!(String::from_utf8(e.data).unwrap(), "r1");

        // Grant/Revoke 元组形状
        let perm = crate::auth::rbac::Permission {
            privilege: crate::auth::rbac::Privilege::Select,
            resource: crate::auth::rbac::Resource::Cluster,
            grantable: true,
        };
        let e = grant_permission_entry("r1", &perm).unwrap();
        let (_, p): (String, crate::auth::rbac::Permission) =
            serde_json::from_slice(&e.data).unwrap();
        assert_eq!(p.privilege, crate::auth::rbac::Privilege::Select);

        let e = revoke_permission_entry(
            "r1",
            crate::auth::rbac::Privilege::Select,
            &crate::auth::rbac::Resource::Cluster,
        )
        .unwrap();
        let (_, priv_, res): (
            String,
            crate::auth::rbac::Privilege,
            crate::auth::rbac::Resource,
        ) = serde_json::from_slice(&e.data).unwrap();
        assert_eq!(priv_, crate::auth::rbac::Privilege::Select);
        assert_eq!(res, crate::auth::rbac::Resource::Cluster);
    }

    #[test]
    fn dml_entry_requires_all_fields_in_order() {
        let mut row = std::collections::HashMap::new();
        row.insert("user_id".to_string(), serde_json::json!("alice"));
        // 缺其他字段 → 报错
        assert!(dml_entry(WalOpType::Insert, "t", 1, USERS_FIELD_ORDER, &row).is_err());

        let full: std::collections::HashMap<_, _> = [
            ("user_id", serde_json::json!("alice")),
            ("kind", serde_json::json!("user")),
            ("roles", serde_json::json!("[\"read_only\"]")),
            ("enabled", serde_json::json!(true)),
            ("tenant_id", serde_json::json!("")),
            ("created_at", serde_json::json!(123i64)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let e = dml_entry(WalOpType::Insert, "t", 1, USERS_FIELD_ORDER, &full).unwrap();
        assert_eq!(e.op_type, WalOpType::Insert);
        assert!(!e.data.is_empty());
    }
}
