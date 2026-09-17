//! 系统不可变表保护机制
//!
//! 某些内置系统表（如审计表 `__audit_log`）一旦写入即不可篡改——
//! 只允许 `INSERT` 与 `SELECT`，禁止 `DELETE/UPDATE/UPSERT/DROP/TRUNCATE/clear`。
//!
//! 这是审计表区别于普通表的本质约束：审计记录必须保持完整的证据链，
//! 任何篡改（包括管理员）都会使审计失去举证价值。
//!
//! # 三层防御
//!
//! 协议层、DataFusion provider 层、engine/分布式层分别独立校验，
//! 任一层失效仍有其他层兜底（defense-in-depth）。所有层复用本模块的
//! [`IMMUTABLE_TABLES`] 与 [`is_immutable_table`]，保证表名/规则不散落。
//!
//! | 层 | 位置 | 覆盖路径 |
//! |----|------|----------|
//! | 1. 协议层 | `protocol::validate::validate_request` | 所有 DSQP 操作（Delete/Update/Upsert/DropTable/Forget 等） |
//! | 2. provider 层 | `datafusion::pks_provider` DML override | SQL DELETE/UPDATE/TRUNCATE/INSERT OVERWRITE |
//! | 3. engine 层 | `engine::PksDb::drop_table`/`clear_all_schemas` + 分布式 state_machine | 公共 DDL API 与 WAL 回放 |

use super::operation::DsqpOperation;

/// 系统不可变表清单。
///
/// 这些表只允许 `INSERT` 与 `SELECT`，禁止任何修改/删除操作。
/// 审计表是首个成员；未来其他需要 append-only 语义的系统表可加入此列表。
pub const IMMUTABLE_TABLES: &[&str] = &["__audit_log"];

/// 凭证敏感系统表清单（plan31 2.1）。
///
/// 与 [`IMMUTABLE_TABLES`] 的语义区分：不可变表是"限改不限读"（`__audit_log`
/// 的设计目标就是允许外部 Select 审计）；本清单是"**拒一切外部 DSQP 操作**
/// （含读）"——表内含 key_hash（SM3/argon2 PHC）等凭证材料，外部读取即
/// 凭证泄露。管理面走内部 storage 扫描（`mcp::admin::users`），不经 DSQP。
/// 白名单建表（`validate_table_name_system`）与外部访问拦截是两件事：
/// 前者凭 SYSTEM_TABLES 精确表名放行建表，后者凭本清单拒绝协议面访问。
pub const CREDENTIAL_SENSITIVE_TABLES: &[&str] = &[
    "__pks_users",
    "__pks_credentials",
    "__pks_roles",
];

/// 判断表名是否为凭证敏感表（外部 DSQP 一切操作拒绝，含 Select）。
pub fn is_credential_sensitive_table(table: &str) -> bool {
    CREDENTIAL_SENSITIVE_TABLES.contains(&table)
}

/// 内部系统表白名单（`__` 前缀且由可信启动路径建表）。
///
/// B9 防仿冒：用户表不得使用 `__`/`_pks_` 前缀（`validate_table_name` 拒绝），
/// 否则可混淆内部表豁免判定（`is_internal_table` 的 `__` 前缀免归属注入/过滤）。
/// 但真正的系统表（审计/身份组映射等）本身就是 `__` 前缀，由可信内部
/// ensure 路径在 storage 层建表——storage 层校验（`validate_table_name_system`）
/// 凭本白名单放行**精确表名**（非前缀匹配），`__fake` 之类的仿冒名仍被拒绝。
pub const SYSTEM_TABLES: &[&str] = &[
    "__audit_log",
    "__pks_cdc",
    "__foreign_tables",
    "__mapping_templates",
    "__pks_identity_links",
    // plan24 P0b：外部身份映射（auth/jwt_oauth.rs ensure 路径建表；承载
    // iss+sub↔principal_id 绑定，超管 DML 面，协议面不可直访）。
    "__pks_identity_map",
    // plan38 S2：link 属性表（identity_group.rs EAV：validity 时间窗 +
    // 业务键透传）。超管 DML 面，协议面不可直访。
    "__pks_identity_attrs",
    // datafusion 迁移域三系统表（migration_tasks.rs / migration_scheduler.rs
    // 的内部 ensure 路径建表）：任务与调度元数据，B9 精确表名放行。
    // __migration_versions 于 2026-09-17 R6 补登记：rollback_version →
    // create_version → ensure_versions_table 的 ensure 建表路径此前被用户
    // 表名校验拒绝（ValidationError: system-reserved prefix）——版本回滚
    // 功能生产不可用（表已存在时可绕过），属白名单遗漏而非设计豁免。
    "__migration_tasks",
    "__migration_schedules",
    "__migration_versions",
    // plan31 2.1：用户目录三系统表（src/auth/user_registry.rs）。进白名单 =
    // 双重效果：storage 层放行建表 + 协议层 validate 拒绝一切外部 DSQP 访问
    // （含 Select）——key_hash（SM3/argon2 PHC）结构性不可读，管理面走内部
    // storage 扫描（admin::users）。
    "__pks_users",
    "__pks_credentials",
    "__pks_roles",
    // plan37 v1.6 S3/S5：意图策略系统表（intent_gate/policy.rs ensure 路径建，
    // admin set_intent_policy / IntentDefenseHook 读）。策略治理元数据，
    // 协议面不可直访（管理走 admin 双通道）。
    "__pks_intent_policy",
    // DSQP v1.6 §2.6 spec 对拍（2026-08-27 e2e 收口）：AI 记忆专用内部表。
    // memory wire 不带 table（spec 形态），executor execute_remember 懒建此表
    // 落储；协议面经由 memory 操作访问，不开放直访。
    "__agent_memory",
];

/// 判断表名是否为白名单内部系统表（精确匹配，非前缀）。
pub fn is_system_table(table: &str) -> bool {
    SYSTEM_TABLES.contains(&table)
}

/// 判断表名是否为不可变系统表。
///
/// 供三层防御（validate / provider / engine）统一调用，避免表名硬编码散落。
pub fn is_immutable_table(table: &str) -> bool {
    IMMUTABLE_TABLES.contains(&table)
}

/// 判断某 DSQP 操作是否被允许对不可变表执行。
///
/// 不可变表仅允许读取与追加：
/// - `Select` / `Insert` / `BulkInsert` —— 允许
/// - 其他一切（Delete/Update/Upsert/DropTable/Forget/...）—— 拒绝
///
/// 按引用接收 `&DsqpOperation`（该枚举未实现 `Copy`），避免调用方 clone。
pub fn is_op_allowed_on_immutable(op: &DsqpOperation) -> bool {
    matches!(
        op,
        DsqpOperation::Select | DsqpOperation::Insert | DsqpOperation::BulkInsert
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_is_immutable() {
        assert!(is_immutable_table("__audit_log"));
    }

    #[test]
    fn user_tables_are_mutable() {
        assert!(!is_immutable_table("users"));
        assert!(!is_immutable_table("__schema")); // 系统表但不在不可变清单
        assert!(!is_immutable_table(""));
    }

    #[test]
    fn only_select_insert_allowed_on_immutable() {
        assert!(is_op_allowed_on_immutable(&DsqpOperation::Select));
        assert!(is_op_allowed_on_immutable(&DsqpOperation::Insert));
        assert!(is_op_allowed_on_immutable(&DsqpOperation::BulkInsert));
        // 其余一律拒绝
        assert!(!is_op_allowed_on_immutable(&DsqpOperation::Delete));
        assert!(!is_op_allowed_on_immutable(&DsqpOperation::Update));
        assert!(!is_op_allowed_on_immutable(&DsqpOperation::Upsert));
        assert!(!is_op_allowed_on_immutable(&DsqpOperation::BulkUpsert));
        assert!(!is_op_allowed_on_immutable(&DsqpOperation::DropTable));
        assert!(!is_op_allowed_on_immutable(&DsqpOperation::Forget));
    }
}
