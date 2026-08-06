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
