//! 审计日志内置系统表（`__audit_log`）定义与惰性建表。
//!
//! 审计表把原本存于内存环形 buffer / JSONL 文件的审计记录迁移为一张真正的
//! 内置表，与普通用户表走完全一致的存储路径（Bitcask journal 内存 buffer +
//! 阈值刷盘 + 崩溃重放），从而：
//!
//! - 重启后审计记录持久留存、可 SQL 查询
//! - 天然享有冷热区（内存热区 + 磁盘冷区），无需额外持久化代码
//! - 通过 [`crate::protocol::system_tables`] 的不可变表保护，只增不删不改（留在 protocol：纯常量清单）
//!
//! # 与现有内置系统表的关系
//!
//! 模式与 `__foreign_tables` / `__migration_tasks` 等完全一致（见
//! `src/datafusion/copy_engine.rs` 的 `ensure_foreign_tables_table`）：
//! `SYS_*` 常量 + `*_entity_def()` + `ensure_*_table`（scan 探测 + create 回退）。
//!
//! # 循环依赖规避
//!
//! 本模块直接走 `storage.create_table` + `register_entity`（底层），
//! **不经过** `PksDb::create_table`——否则建审计表本身会触发审计调用，
//! 形成"建表→审计→写审计表→建表"死循环。

use std::sync::Arc;

use dashmap::DashMap;

use crate::entity::entity_def::EntityDef;
use crate::entity::field::{FieldDef, FieldType};
use crate::entity::graph::RelationGraph;
use crate::entity::registry::register_entity;
use crate::error::PksResult;
use crate::storage::pks_backend::StorageBackend;

/// 审计日志系统表名（双下划线前缀 = 系统内部表）。
pub const SYS_AUDIT_LOG: &str = "__audit_log";

/// 审计日志表的字段名常量（供写入/读取时按名定位，避免散落字符串字面量）。
pub mod fields {
    /// I64 主键（与存储 key 同值，自增）。
    pub const ID: &str = "id";
    pub const TIMESTAMP: &str = "timestamp";
    pub const AGENT_ID: &str = "agent_id";
    pub const OPERATION: &str = "operation";
    pub const TABLE: &str = "table";
    pub const FILTERS: &str = "filters";
    pub const RESULT: &str = "result";
    pub const ROWS_AFFECTED: &str = "rows_affected";
    pub const TRACE_ID: &str = "trace_id";
    pub const IP: &str = "ip";
    /// 扩展字段：元数据/额外参数/会话信息/用户自定义标签等任意 JSON。
    pub const EXTEND: &str = "extend";
    /// 变更前旧值（UPDATE/DELETE 有值，INSERT 为 NULL）。
    pub const OLD_VALUE: &str = "old_value";
    /// 变更后新值（INSERT/UPDATE 有值，DELETE 为 NULL）。
    pub const NEW_VALUE: &str = "new_value";
    /// 记录类型：access（访问记录）/ audit（审计日志）。
    pub const RECORD_TYPE: &str = "record_type";
    /// SM3 哈希链：本条目的链式哈希（防篡改）。旧数据迁移期为 NULL。
    pub const PREV_HASH: &str = "prev_hash";
}

/// `__audit_log` 系统表定义。
///
/// 显式声明 `id` 为 I64 主键（与存储 key 同值，由 AuditLogManager 的自增计数器分配）。
/// 必须有 primary_key 字段——Bitcask 的 scan/region 路径依赖主键存在性，
/// 无主键时 scan 会漏读（已验证）。`table` 字段标记 `indexed: true` 加速过滤查询。
pub fn audit_log_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_AUDIT_LOG.into(),
        fields: vec![
            FieldDef {
                name: fields::ID.into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: fields::TIMESTAMP.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: fields::AGENT_ID.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: fields::OPERATION.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: fields::TABLE.into(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: fields::FILTERS.into(),
                field_type: FieldType::Json,
                ..Default::default()
            },
            FieldDef {
                name: fields::RESULT.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: fields::ROWS_AFFECTED.into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: fields::TRACE_ID.into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: fields::IP.into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            // 扩展字段：元数据/额外参数/会话信息/用户自定义标签等任意 JSON。
            // 审计记录生命周期长，业务上常有"想多记一点"的需求，用 JSON 字段
            // 兜底比频繁 ALTER 表加列更优雅，符合审计表 append-only + schema 灵活的特性。
            FieldDef {
                name: fields::EXTEND.into(),
                field_type: FieldType::Json,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: fields::OLD_VALUE.into(),
                field_type: FieldType::Json,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: fields::NEW_VALUE.into(),
                field_type: FieldType::Json,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: fields::RECORD_TYPE.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: fields::PREV_HASH.into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 判断某 `PksError` 是否表示"表不存在"（供 `ensure_audit_log_table` 回退建表）。
///
/// 与 `src/datafusion/mapping_engine.rs::is_table_missing` 等价，但本模块位于
/// protocol 层（不依赖 datafusion feature），故独立实现以避免 feature gate。
/// 唯一调用方已改用 intent_gate/policy.rs 同款实现；保留备查。
#[allow(dead_code)]
fn is_table_missing(e: &crate::error::PksError) -> bool {
    match e {
        crate::error::PksError::TableNotFound(_) => true,
        crate::error::PksError::StorageError(msg) => msg.contains("namespace not found"),
        _ => false,
    }
}

/// 确保 `__audit_log` 表存在（幂等）。
///
/// 同时保证两处一致：storage 层的 namespace + entity_graph 的 schema 注册。
/// 仅依赖 storage.scan 会漏判——某些路径（如 insert_binary 的懒建 namespace）
/// 可能使 namespace 存在但 entity_graph 未注册，导致 scan 漏读已写入的行。
///
/// **刻意绕开** `PksDb::create_table`，因为后者会触发审计调用，
/// 而建审计表本身不应被审计（否则死循环）。
///
/// 该函数在 `AuditLogManager::attach_storage` 时调用一次。
pub fn ensure_audit_log_table(
    storage: &Arc<dyn StorageBackend>,
    entity_graph: &DashMap<String, EntityDef>,
    relation_graph: &Arc<RelationGraph>,
) -> PksResult<()> {
    let registered = entity_graph.contains_key(SYS_AUDIT_LOG);
    // storage.scan 判断 namespace 是否存在；Ok = 已有（可能 entity 未注册）
    let ns_exists = storage.scan(SYS_AUDIT_LOG).is_ok();

    if registered && ns_exists {
        return Ok(()); // 双侧齐备
    }

    let entity = audit_log_entity_def();
    // namespace 不存在时建表；存在但 entity 未注册时仅补注册（create_table 会拒绝重复建）
    if !ns_exists {
        storage.create_table(&entity)?;
    }
    if !registered {
        register_entity(entity_graph, relation_graph, entity);
    }
    Ok(())
}
