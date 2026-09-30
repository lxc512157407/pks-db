//! ALTER TABLE 执行逻辑（Plan52）。
//!
//! 支持操作：RENAME TABLE / RENAME COLUMN / ADD COLUMN。
//! 实现照抄 create_table/drop_table 的 DDL 八连模板：
//! schema_lock → 校验 → storage 物理操作 → entity_graph/relation_graph →
//! table_handle → 双缓存失效 → entity_graph.json 持久化 → 审计。

use pks_common::entity::FieldDef;

use crate::error::{PksError, PksResult};

/// ALTER TABLE 操作类型（router 层解析 SQL AST 后构造）。
#[derive(Debug, Clone)]
pub enum AlterOp {
    RenameTable { old: String, new: String },
    RenameColumn {
        table: String,
        old: String,
        new: String,
    },
    AddColumn { table: String, field: FieldDef },
    /// 元数据级操作（Plan52 扩展，2026-09-29）：仅改 EntityDef 字段元数据，
    /// 不改 PAX 块结构——nullable/default 都是 schema 层属性，存储按列存值，
    /// 与是否 nullable 无关。PaxBackend 的 entity_graph 是注入的共享 Arc，
    /// 改 engine 侧即双方可见，无需 storage 格式变更。
    SetNotNull { table: String, column: String },
    DropNotNull { table: String, column: String },
    SetDefault {
        table: String,
        column: String,
        value: Option<serde_json::Value>,
    },
    DropDefault { table: String, column: String },
}

/// 系统列保护：_pks_uid/_pks_owner 禁止改名（运行时身份/归属语义）。
fn is_system_column(name: &str) -> bool {
    matches!(name, "_pks_uid" | "_pks_owner")
}

impl super::PksDb {
    /// ALTER TABLE 入口（schema_lock 串行化，与 create/drop 互斥）。
    pub fn alter_table(&self, op: AlterOp) -> PksResult<()> {
        let _schema_guard = self.schema_lock.lock();
        match op {
            AlterOp::RenameTable { old, new } => self.alter_rename_table_impl(old, new),
            AlterOp::RenameColumn { table, old, new } => {
                self.alter_rename_column_impl(table, old, new)
            }
            AlterOp::AddColumn { table, field } => self.alter_add_column_impl(table, field),
            AlterOp::SetNotNull { table, column } => {
                self.alter_set_not_null_impl(table, column)
            }
            AlterOp::DropNotNull { table, column } => {
                self.alter_drop_not_null_impl(table, column)
            }
            AlterOp::SetDefault {
                table,
                column,
                value,
            } => self.alter_set_default_impl(table, column, value),
            AlterOp::DropDefault { table, column } => {
                self.alter_drop_default_impl(table, column)
            }
        }
    }

    fn alter_rename_table_impl(&self, old: String, new: String) -> PksResult<()> {
        // 自重命名 no-op 短路（BATCH-23）：MySQL `ALTER TABLE t1;` /
        // `REMOVE PARTITIONING` / 表选项（ENGINE= 等）均为 schema 不变的 no-op，
        // 转换器预处理成 `ALTER TABLE t1 RENAME TO t1;`（语义等同）——本短路
        // 让它安全通过（原路径会撞下方 "rename target must be free" 拒绝）。
        if old == new {
            return Ok(());
        }
        // 1. 校验：表名合法性（路径遍历）+ 存在性 + 不可变表保护
        crate::protocol::validate::validate_table_name_system(&new)?;
        if !self.entity_graph.contains_key(&old) {
            return Err(PksError::TableNotFound(old.clone()));
        }
        if self.entity_graph.contains_key(&new) {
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

        // 2. storage 物理改名（.pax/schema.json/ bitcask namespace，零数据迁移）
        self.storage.rename_table(&old, &new).map_err(|e| {
            PksError::DatabaseError(format!("rename_table storage failure: {e}"))
        })?;

        // 3. entity_graph 键迁移 + 内部 table_name 同步
        if let Some((_, mut entity)) = self.entity_graph.remove(&old) {
            entity.table_name = new.clone();
            self.entity_graph.insert(new.clone(), entity);
        }

        // 4. relation_graph 级联（relations_raw 事实源改名 + adjacency 全量重建）
        self.relation_graph.rename_table(&old, &new);

        // 5. table_handle 迁移
        self.remove_table_handle(&old);
        if let Some(entity) = self.entity_graph.get(&new) {
            self.register_table_handle(entity.clone());
        }

        // 6. 双缓存失效（新旧表名都失效——旧名查询结果缓存也必须死）
        self.executor.clear_plan_cache();
        let prefix = &self.executor.instance_id;
        self.cache_manager
            .invalidate_on_ddl(&format!("{prefix}::{old}"));
        self.cache_manager
            .invalidate_on_ddl(&format!("{prefix}::{new}"));

        // 7. 持久化 entity_graph 快照
        crate::executor::entity_persist::save_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
        )?;

        // 8. 审计（失败不阻塞，留痕可观测——同 drop_table 🟡-1 政策）
        if let Err(e) = self.executor.audit_manager.audit(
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
            tracing::error!(error = %e, table = %old, "alter_rename_table 审计写入失败");
        }
        Ok(())
    }

    fn alter_rename_column_impl(&self, table: String, old: String, new: String) -> PksResult<()> {
        // 1. 系统列保护 + 表存在性
        if is_system_column(&old) {
            return Err(PksError::PermissionDenied(format!(
                "column '{}' is a system column, rename forbidden",
                old
            )));
        }
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;

        // 2. 列存在性 + 新名冲突检查
        if !entity_ref.fields.iter().any(|f| f.name == old) {
            return Err(PksError::FieldNotFound(old.clone()));
        }
        if entity_ref.fields.iter().any(|f| f.name == new) {
            return Err(PksError::ValidationError(format!(
                "column '{}' already exists in table '{}'",
                new, table
            )));
        }

        // 3. relation 引用检查：被关系声明引用的列改名会断 JOIN 路径，拒绝
        drop(entity_ref);
        if self
            .relation_graph
            .is_column_referenced(&table, &old)
        {
            return Err(PksError::ValidationError(format!(
                "column '{}' is referenced by a relation; rename not supported yet",
                old
            )));
        }

        // 4. entity_graph 改名（位置不动，V3 列序绑定）
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let field = entity_ref
            .fields
            .iter_mut()
            .find(|f| f.name == old)
            .expect("existence checked above");
        field.name = new.clone();
        drop(entity_ref);

        // 5. storage 层 PaxTable 元数据改名（表级 Mutex 内重建 field_names/index）
        self.storage
            .alter_rename_column(&table, &old, &new)
            .map_err(|e| PksError::DatabaseError(format!("alter_rename_column storage failure: {e}")))?;

        // 6-8. 缓存失效 + 持久化 + 审计
        self.executor.clear_plan_cache();
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        crate::executor::entity_persist::save_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
        )?;
        if let Err(e) = self.executor.audit_manager.audit(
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
                old_value: None,
                new_value: Some(&serde_json::Value::String(new.clone())),
            },
        ) {
            tracing::error!(error = %e, table = %table, "alter_rename_column 审计写入失败");
        }
        Ok(())
    }

    fn alter_add_column_impl(&self, table: String, mut field: FieldDef) -> PksResult<()> {
        // 1. NOT NULL 无 DEFAULT → 强制 nullable（V3 旧行该列位补 Null，
        //    物理上无法回填 NOT NULL）。审计留痕降级行为。
        let forced_nullable = !field.nullable && field.default.is_none();
        if forced_nullable {
            field.nullable = true;
        }

        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;

        // 2. 新列名冲突检查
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

        // 3. entity_graph 尾追加（V3 列序绑定：只加不插中）
        entity_ref.fields.push(field.clone());
        drop(entity_ref);

        // 4. storage 层 PaxTable 尾追加（field_names/types/index + DirtyBitmap 扩）
        self.storage
            .alter_add_column(&table, &field)
            .map_err(|e| PksError::DatabaseError(format!("alter_add_column storage failure: {e}")))?;

        // 5-7. 缓存失效 + 持久化 + 审计（降级信息入 extend）
        self.executor.clear_plan_cache();
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        crate::executor::entity_persist::save_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
        )?;
        let extend = if forced_nullable {
            Some(serde_json::json!({
                "note": "NOT NULL column forced nullable for V3 backward compatibility"
            }))
        } else {
            None
        };
        if let Err(e) = self.executor.audit_manager.audit(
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
                new_value: Some(&serde_json::Value::String(field.name.clone())),
            },
        ) {
            tracing::error!(error = %e, table = %table, "alter_add_column 审计写入失败");
        }
        Ok(())
    }

    /// 公共辅助：校验列存在性 + 系统列保护（只读检查，不持锁跨调用）。
    fn alter_field_check(&self, table: &str, column: &str) -> PksResult<()> {
        if is_system_column(column) {
            return Err(PksError::PermissionDenied(format!(
                "column '{}' is a system column, ALTER forbidden",
                column
            )));
        }
        let exists = self
            .entity_graph
            .get(table)
            .map(|e| e.fields.iter().any(|f| f.name == column))
            .unwrap_or(false);
        if !exists {
            return Err(PksError::FieldNotFound(column.to_string()));
        }
        Ok(())
    }

    /// 元数据级：SET NOT NULL（仅改 EntityDef.nullable）。
    ///
    /// 注意（与 add_column 同口径）：V3 旧行该列可能已存 NULL，本操作不回填
    /// （不扫描全表），仅置元数据。语义同 MySQL 宽松面——用户须保证既有行无 NULL
    /// 或接受 latent 态。审计 extend 标注此行为。
    fn alter_set_not_null_impl(&self, table: String, column: String) -> PksResult<()> {
        self.alter_field_check(&table, &column)?;
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let field = entity_ref
            .fields
            .iter_mut()
            .find(|f| f.name == column)
            .expect("existence checked");
        if !field.nullable {
            return Ok(()); // 已是非空，no-op 短路（幂等）
        }
        field.nullable = false;
        drop(entity_ref);
        self.finish_metadata_alter(&table, "alter_set_not_null", &column, None)
    }

    /// 元数据级：DROP NOT NULL（仅改 EntityDef.nullable）。
    fn alter_drop_not_null_impl(&self, table: String, column: String) -> PksResult<()> {
        self.alter_field_check(&table, &column)?;
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let field = entity_ref
            .fields
            .iter_mut()
            .find(|f| f.name == column)
            .expect("existence checked");
        if field.nullable {
            return Ok(()); // 已是可空，no-op
        }
        field.nullable = true;
        drop(entity_ref);
        self.finish_metadata_alter(&table, "alter_drop_not_null", &column, None)
    }

    /// 元数据级：SET DEFAULT <expr>（字面值才支持；函数/子查询默认不支持）。
    fn alter_set_default_impl(
        &self,
        table: String,
        column: String,
        value: Option<serde_json::Value>,
    ) -> PksResult<()> {
        self.alter_field_check(&table, &column)?;
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let field = entity_ref
            .fields
            .iter_mut()
            .find(|f| f.name == column)
            .expect("existence checked");
        field.default = value;
        drop(entity_ref);
        self.finish_metadata_alter(&table, "alter_set_default", &column, None)
    }

    /// 元数据级：DROP DEFAULT。
    fn alter_drop_default_impl(&self, table: String, column: String) -> PksResult<()> {
        self.alter_field_check(&table, &column)?;
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let field = entity_ref
            .fields
            .iter_mut()
            .find(|f| f.name == column)
            .expect("existence checked");
        field.default = None;
        drop(entity_ref);
        self.finish_metadata_alter(&table, "alter_drop_default", &column, None)
    }

    /// 元数据级 ALTER 的公共收尾：缓存失效 + entity_graph 持久化 + 审计。
    fn finish_metadata_alter(
        &self,
        table: &str,
        operation: &str,
        column: &str,
        extend: Option<&serde_json::Value>,
    ) -> PksResult<()> {
        self.executor.clear_plan_cache();
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        crate::executor::entity_persist::save_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
        )?;
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation,
                table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend,
                old_value: None,
                new_value: Some(&serde_json::Value::String(column.to_string())),
            },
        ) {
            tracing::error!(error = %e, table = %table, "{} 审计写入失败", operation);
        }
        Ok(())
    }
}
