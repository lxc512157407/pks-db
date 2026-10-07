//! Admin ALTER 动作实现——`alter_add_column` / `alter_rename_column` / `alter_rename_table`。
//!
//! 与 `pks-engine/src/alter.rs`（Plan52）同语义的 executor 侧实现（DSQP Admin
//! 通道入口），两条路径的校验/副作用序列逐条对齐：
//!
//! | 步骤 | add_column | rename_column | rename_table |
//! |------|-----------|---------------|--------------|
//! | 校验 | 表存在 / 新列名冲突 / 系统列名保留 / NOT NULL 无 DEFAULT 强制 nullable | 系统列禁改 / 旧列存在 / 新名冲突 / relation 引用拒绝 | 表名合法性 / 旧表存在 / 新名空闲 / 不可变系统表 / 自重命名 no-op |
//! | storage | `alter_add_column`（PaxTable 元数据尾追加，零块重写） | `alter_rename_column`（仅重建 field_names/index） | `rename_table`（namespace 改名，零数据迁移） |
//! | graph | entity_graph 尾追加 | entity_graph 字段改名（位置不动，V3 列序绑定） | entity_graph 键迁移 + relation_graph 级联 |
//! | 缓存 | plan_cache 全清 + cache invalidate | 同左 | 新旧表名双失效 |
//! | 持久化 | entity_graph 落盘（persist_dir，内存实例跳过） | 同左 | 同左 |
//! | 审计 | audit_manager（fail-open，失败仅 tracing::error） | 同左 | 同左 |
//!
//! 已知边界（与 DSQP drop_table 同级豁免，非本层缺陷）：
//! - table_handle 迁移是引擎层 `pub(crate)` 能力（`register/remove_table_handle`），
//!   executor 不可达——DSQP `drop_table`（paper_ops）同样不清理 table_handle。
//! - rename_column 的新名字未重复校验系统列保留（引擎 SQL 路径同款行为，
//!   双通道语义一致优先；引擎侧补严时本层同步）。

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::DsqpResponse;
use serde_json::{Value, json};

use super::ddl::parse_field_def;

/// 系统列保护（与引擎 alter.rs 同款）：_pks_uid/_pks_owner 禁止改名/占用。
fn is_system_column(name: &str) -> bool {
    matches!(name, "_pks_uid" | "_pks_owner")
}

/// admin `alter_add_column`：args = { table_name, field: { name, field_type, ... } }。
///
/// 语义同 `PksDb::alter_table(AlterOp::AddColumn)`：NOT NULL 且无 DEFAULT 的列
/// 强制降为 nullable（V3 旧行该列位物理上只能补 Null），降级行为审计留痕。
pub(super) fn execute_alter_add_column(
    exec: &DsqpExecutor,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args
        .get("table_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("missing table_name".into()))?
        .to_string();
    let field_val = args
        .get("field")
        .ok_or_else(|| PksError::ValidationError("missing field object".into()))?;
    let mut field = parse_field_def(field_val)?;

    // nullable 语义与 SQL ADD COLUMN 对齐（而非 create_table 的 JSON 契约）：
    // - 未声明 nullable → 默认可空（SQL 标准默认 NULL；旧行物理上只能补 Null）
    // - 显式 nullable:false 且无 default → 强制降级 nullable（V3 短行补 Null，
    //   响应 forced_nullable:true + 审计留痕——无法回填旧行 NOT NULL）
    // - 显式 nullable:false 且有 default → 保留 NOT NULL（引擎 Plan52 同款）
    let declared = field_val.get("nullable").and_then(|v| v.as_bool());
    // G-07：函数默认值（default_expr）也算"有默认"——旧行短读虽补 Null，
    // 但新插入缺列时会求值填充，语义上与静态 default 同级。
    let has_default = field.default.is_some() || field.default_expr.is_some();
    let forced_nullable = declared == Some(false) && !has_default;
    match declared {
        Some(false) if !has_default => field.nullable = true,
        Some(false) => {} // NOT NULL + default：保留
        _ => field.nullable = true, // 未声明 / 显式 true：可空
    }

    let mut entity_ref = exec
        .entity_graph
        .get_mut(&table)
        .ok_or_else(|| PksError::TableNotFound(table.clone()))?;

    if entity_ref.fields.iter().any(|f| f.name == field.name) {
        return Err(PksError::ValidationError(format!(
            "column '{}' already exists in table '{}'",
            field.name, table
        )));
    }
    if is_system_column(&field.name) {
        return Err(PksError::PermissionDenied(format!(
            "column name '{}' is reserved for system columns",
            field.name
        )));
    }

    // entity_graph 尾追加（V3 列序绑定：只加不插中）
    entity_ref.fields.push(field.clone());
    drop(entity_ref);

    // storage 层 PaxTable 尾追加（field_names/types/index + DirtyBitmap 扩）
    exec.storage
        .alter_add_column(&table, &field)
        .map_err(|e| PksError::DatabaseError(format!("alter_add_column storage failure: {e}")))?;

    // 双缓存失效 + 持久化 + 审计
    exec.clear_plan_cache();
    exec.cache_manager
        .invalidate_on_ddl(&format!("{}::{}", exec.instance_id, table));
    crate::executor::entity_persist::save_entity_graph(&exec.persist_dir, &exec.entity_graph)?;
    let extend = if forced_nullable {
        Some(json!({
            "note": "NOT NULL column forced nullable for V3 backward compatibility"
        }))
    } else {
        None
    };
    if let Err(e) = exec.audit_manager.audit(
        "system",
        crate::protocol::audit_log::AuditInput {
            operation: "alter_add_column",
            table: &table,
            filters: &std::collections::HashMap::new(),
            result: "success",
            rows_affected: 0,
            trace_id: None,
            ip: None,
            extend: extend.as_ref(),
            old_value: None,
            new_value: Some(&json!({"column": field.name, "field_type": format!("{:?}", field.field_type)})),
        },
    ) {
        tracing::error!(error = %e, table = %table, "alter_add_column audit write failed");
    }

    Ok(DsqpResponse {
        status: "success".into(),
        operation: super::actions::ALTER_ADD_COLUMN.into(),
        data: vec![serde_json::from_value(json!({
            "table": table,
            "column": field.name,
            "forced_nullable": forced_nullable,
        }))
        .map_err(PksError::from)?],
        ..Default::default()
    })
}

/// admin `alter_rename_column`：args = { table_name, old_name, new_name }。
///
/// 语义同 `PksDb::alter_table(AlterOp::RenameColumn)`：被 relation 声明引用的列
/// 改名会断 JOIN 路径，拒绝。
pub(super) fn execute_alter_rename_column(
    exec: &DsqpExecutor,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args
        .get("table_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("missing table_name".into()))?
        .to_string();
    let old = args
        .get("old_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("missing old_name".into()))?
        .to_string();
    let new = args
        .get("new_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("missing new_name".into()))?
        .to_string();

    if is_system_column(&old) {
        return Err(PksError::PermissionDenied(format!(
            "column '{}' is a system column, rename forbidden",
            old
        )));
    }
    let entity_ref = exec
        .entity_graph
        .get_mut(&table)
        .ok_or_else(|| PksError::TableNotFound(table.clone()))?;

    if !entity_ref.fields.iter().any(|f| f.name == old) {
        return Err(PksError::FieldNotFound(old.clone()));
    }
    if entity_ref.fields.iter().any(|f| f.name == new) {
        return Err(PksError::ValidationError(format!(
            "column '{}' already exists in table '{}'",
            new, table
        )));
    }

    // relation 引用检查：被关系声明引用的列改名会断 JOIN 路径，拒绝
    drop(entity_ref);
    if exec.relation_graph.is_column_referenced(&table, &old) {
        return Err(PksError::ValidationError(format!(
            "column '{}' is referenced by a relation; rename not supported yet",
            old
        )));
    }

    // entity_graph 改名（位置不动，V3 列序绑定）
    let mut entity_ref = exec
        .entity_graph
        .get_mut(&table)
        .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
    let field = entity_ref
        .fields
        .iter_mut()
        .find(|f| f.name == old)
        .ok_or_else(|| PksError::FieldNotFound(old.clone()))?;
    field.name = new.clone();
    drop(entity_ref);

    // storage 层 PaxTable 元数据改名（表级 Mutex 内重建 field_names/index）
    exec.storage
        .alter_rename_column(&table, &old, &new)
        .map_err(|e| PksError::DatabaseError(format!("alter_rename_column storage failure: {e}")))?;

    // 双缓存失效 + 持久化 + 审计
    exec.clear_plan_cache();
    exec.cache_manager
        .invalidate_on_ddl(&format!("{}::{}", exec.instance_id, table));
    crate::executor::entity_persist::save_entity_graph(&exec.persist_dir, &exec.entity_graph)?;
    if let Err(e) = exec.audit_manager.audit(
        "system",
        crate::protocol::audit_log::AuditInput {
            operation: "alter_rename_column",
            table: &table,
            filters: &std::collections::HashMap::new(),
            result: "success",
            rows_affected: 0,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: Some(&json!({"column": old})),
            new_value: Some(&json!({"column": new})),
        },
    ) {
        tracing::error!(error = %e, table = %table, "alter_rename_column audit write failed");
    }

    Ok(DsqpResponse {
        status: "success".into(),
        operation: super::actions::ALTER_RENAME_COLUMN.into(),
        data: vec![serde_json::from_value(json!({
            "table": table,
            "old_name": old,
            "new_name": new,
        }))
        .map_err(PksError::from)?],
        ..Default::default()
    })
}

/// admin `alter_rename_table`：args = { table_name, new_name }。
///
/// 语义同 `PksDb::alter_table(AlterOp::RenameTable)`：自重命名 no-op 短路
/// （MySQL `ALTER TABLE t1;` 类 no-op 转换语义），relation_graph 级联改名。
pub(super) fn execute_alter_rename_table(
    exec: &DsqpExecutor,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let old = args
        .get("table_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("missing table_name".into()))?
        .to_string();
    let new = args
        .get("new_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("missing new_name".into()))?
        .to_string();

    // 自重命名 no-op 短路（BATCH-23，与引擎对齐）
    if old == new {
        return Ok(DsqpResponse {
            status: "success".into(),
            operation: super::actions::ALTER_RENAME_TABLE.into(),
            data: vec![serde_json::from_value(json!({"table": old, "renamed": false, "note": "self-rename is a no-op"}))
                .map_err(PksError::from)?],
            ..Default::default()
        });
    }

    // 1. 校验：表名合法性（路径遍历）+ 存在性 + 新名空闲 + 不可变表保护
    crate::protocol::validate::validate_table_name_system(&new)?;
    if !exec.entity_graph.contains_key(&old) {
        return Err(PksError::TableNotFound(old.clone()));
    }
    if exec.entity_graph.contains_key(&new) {
        return Err(PksError::ValidationError(format!(
            "table '{}' already exists; rename target must be free",
            new
        )));
    }
    if crate::protocol::system_tables::is_immutable_table(&old) {
        return Err(PksError::PermissionDenied(format!(
            "table '{}' is an immutable system table, rename forbidden",
            old
        )));
    }

    // 2. storage 物理改名（.pax/schema.json / bitcask namespace，零数据迁移）
    exec.storage.rename_table(&old, &new).map_err(|e| {
        PksError::DatabaseError(format!("rename_table storage failure: {e}"))
    })?;

    // 3. entity_graph 键迁移 + 内部 table_name 同步
    if let Some((_, mut entity)) = exec.entity_graph.remove(&old) {
        entity.table_name = new.clone();
        exec.entity_graph.insert(new.clone(), entity);
    }

    // 4. relation_graph 级联（relations_raw 事实源改名 + adjacency 全量重建）
    exec.relation_graph.rename_table(&old, &new);

    // 5. 双缓存失效（新旧表名都失效——旧名查询结果缓存也必须死）
    exec.clear_plan_cache();
    let prefix = exec.instance_id;
    exec.cache_manager
        .invalidate_on_ddl(&format!("{prefix}::{old}"));
    exec.cache_manager
        .invalidate_on_ddl(&format!("{prefix}::{new}"));

    // 6. 持久化 entity_graph 快照
    crate::executor::entity_persist::save_entity_graph(&exec.persist_dir, &exec.entity_graph)?;

    // 7. 审计
    if let Err(e) = exec.audit_manager.audit(
        "system",
        crate::protocol::audit_log::AuditInput {
            operation: "alter_rename_table",
            table: &old,
            filters: &std::collections::HashMap::new(),
            result: "success",
            rows_affected: 0,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: None,
            new_value: Some(&serde_json::Value::String(new.clone())),
        },
    ) {
        tracing::error!(error = %e, table = %old, "alter_rename_table audit write failed");
    }

    Ok(DsqpResponse {
        status: "success".into(),
        operation: super::actions::ALTER_RENAME_TABLE.into(),
        data: vec![serde_json::from_value(json!({
            "table": old,
            "new_name": new,
            "renamed": true,
        }))
        .map_err(PksError::from)?],
        ..Default::default()
    })
}
