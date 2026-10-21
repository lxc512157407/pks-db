//! ALTER TABLE 执行逻辑（Plan52）。
//!
//! 支持操作：RENAME TABLE / RENAME COLUMN / ADD COLUMN。
//! 实现照抄 create_table/drop_table 的 DDL 八连模板：
//! schema_lock → 校验 → storage 物理操作 → entity_graph/relation_graph →
//! table_handle → 双缓存失效 → entity_graph.json 持久化 → 审计。

use pks_common::entity::CheckConstraint;
use pks_common::entity::FieldDef;
use pks_common::entity::FieldType;
use pks_common::entity::ForeignKeyConstraint;
use pks_common::entity::IndexKeyPart;
use pks_common::entity::IndexMeta;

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
        /// plan60 G-07：确定性时间函数默认表达式规范形（"CURRENT_TIMESTAMP" 等）。
        /// 与 value 互斥（设置一方清另一方）；INSERT 缺列填充时刻求值。
        #[allow(dead_code)]
        default_expr: Option<String>,
    },
    DropDefault { table: String, column: String },
    /// 摘列（ALTER TABLE DROP COLUMN）。
    ///
    /// 与 SetNotNull/SetDefault 等纯元数据操作**不同**：列schema 缩减会让被删列
    /// 之后的列下标前移 1，而既有行仍按旧位存 → 必须走 storage 物理列移除
    /// （`alter_drop_column`），只改 EntityDef 即全表读错位。
    DropColumn { table: String, column: String },
    /// #54 ADD CONSTRAINT：UNIQUE（建唯一索引）。
    AddUniqueConstraint {
        table: String,
        name: Option<String>,
        columns: Vec<String>,
    },
    /// #54 ADD CONSTRAINT：CHECK（挂入 entity.checks，写路径 fail-closed 求值）。
    AddCheckConstraint {
        table: String,
        name: Option<String>,
        expr: String,
    },
    /// #54 ADD CONSTRAINT：FOREIGN KEY（挂入 entity.foreign_keys）。
    AddForeignKey { table: String, fk: ForeignKeyConstraint },
    /// #54 ADD CONSTRAINT：PRIMARY KEY（仅单列且表当前无 PK 时设置字段标识）。
    AddPrimaryKey { table: String, columns: Vec<String> },
    /// #54 DROP CONSTRAINT：按名在 indexes / checks / foreign_keys 中查找并移除。
    DropConstraint {
        table: String,
        name: String,
        if_exists: bool,
    },
    /// #54 DROP FOREIGN KEY：从 foreign_keys 移除。
    DropForeignKey {
        table: String,
        name: String,
        if_exists: bool,
    },
    /// #56 MODIFY/CHANGE COLUMN：元数据级列类型重写 + 可选重命名。
    /// 改写 field_type/nullable/default/default_expr/auto_increment，
    /// new_name 非空时同步改名。现有行二进制表示不变，新类型自此刻起用于
    /// 读取（物理重写属引擎级，best-effort）。
    /// G-07：`default`（静态字面量）与 `default_expr`（函数默认值，如
    /// CURRENT_TIMESTAMP，每行插入时刻求值）互斥。
    ModifyColumn {
        table: String,
        column: String,
        new_name: Option<String>,
        field_type: FieldType,
        nullable: bool,
        default: Option<serde_json::Value>,
        default_expr: Option<String>,
        auto_increment: bool,
    },
    /// plan60 G-02：`ALTER COLUMN ... TYPE`（PG 语法）列类型变更。
    ///
    /// **storage 钩子已落地（plan61 §六.2，`0dde234cc`，2026-10-08）**：同型重述
    /// （新旧 FieldType 相同）→ no-op 成功；真实类型变更 → `PaxBackend::
    /// alter_column_type__shell` 物理重编码（热区排干 + 全块 schema 驱动重建 +
    /// bitcask 残留清理 + 双 graph 同步），storage 钩子成功返回后才落 entity
    /// metadata（零半程态）。`USING` 授权语义（收窄/跨族 cast 放行）由
    /// PaxTable 兼容矩阵消费（table_schema.rs）。剩余：failpoint 崩溃安全
    /// 验证测试（G-02 台账挂账项）。
    ChangeColumnType {
        table: String,
        column: String,
        field_type: FieldType,
        /// 用户是否显式提供 `USING` 子句（授权收窄/跨族 cast）
        using_cast: bool,
    },
}

/// 系统列保护：_pks_uid/_pks_owner 禁止改名（运行时身份/归属语义）。
/// _pks_seq：plan61 P0.2 无主键表注入的代理主键列（db_ddl.rs create_table）——
/// 同为系统列（注入物非用户数据）：ALTER 面禁改 + 单列保护不计入。
/// 漏列后果实锤：单列表 (a) 注入 _pks_seq 后 user_fields=2，DROP a 被放行
/// （drop_only_remaining_column_rejected 回归，2026-10-08 修）。
fn is_system_column(name: &str) -> bool {
    matches!(name, "_pks_uid" | "_pks_owner" | "_pks_seq")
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
                default_expr,
            } => self.alter_set_default_impl(table, column, value, default_expr),
            AlterOp::DropDefault { table, column } => {
                self.alter_drop_default_impl(table, column)
            }
            AlterOp::DropColumn { table, column } => self.alter_drop_column_impl(table, column),
            AlterOp::AddUniqueConstraint {
                table,
                name,
                columns,
            } => self.alter_add_unique_constraint_impl(table, name, columns),
            AlterOp::AddCheckConstraint {
                table,
                name,
                expr,
            } => self.alter_add_check_constraint_impl(table, name, expr),
            AlterOp::AddForeignKey { table, fk } => self.alter_add_foreign_key_impl(table, fk),
            AlterOp::AddPrimaryKey { table, columns } => {
                self.alter_add_primary_key_impl(table, columns)
            }
            AlterOp::DropConstraint {
                table,
                name,
                if_exists,
            } => self.alter_drop_constraint_impl(table, name, if_exists),
            AlterOp::DropForeignKey {
                table,
                name,
                if_exists,
            } => self.alter_drop_foreign_key_impl(table, name, if_exists),
            AlterOp::ModifyColumn {
                table,
                column,
                new_name,
                field_type,
                nullable,
                default,
                default_expr,
                auto_increment,
            } => self.alter_modify_column_impl(
                table,
                column,
                new_name,
                field_type,
                nullable,
                default,
                default_expr,
                auto_increment,
            ),
            AlterOp::ChangeColumnType {
                table,
                column,
                field_type,
                using_cast,
            } => self.alter_change_column_type_impl(table, column, field_type, using_cast),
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
        // DDL bump generation（plan53 §2.1 前置坑）：rename 后旧名凭据必须死
        // ——进行中事务若仍持旧名快照，乐观验证须能检出（新名 bump 覆盖新凭据）
        self.executor.bump_generation(&old);
        self.executor.bump_generation(&new);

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
        self.executor.bump_generation(&table);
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
        self.executor.bump_generation(&table);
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

    fn alter_drop_column_impl(&self, table: String, column: String) -> PksResult<()> {
        // 1. 系统列保护 + 列存在性（alter_field_check 只读，不持锁跨调用）
        self.alter_field_check(&table, &column)?;

        // 2. 主键列保护：主键是行定位的唯一锚点，摘掉即全行不可寻址
        let pk_name = self
            .entity_graph
            .get(&table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()));
        if pk_name.as_deref() == Some(column.as_str()) {
            return Err(PksError::ValidationError(format!(
                "column '{}' is the PRIMARY KEY of table '{}'; drop forbidden",
                column, table
            )));
        }

        // 3. 单列保护：删除后不得使表无任何用户列（系统列 _pks_* 不计入）
        let user_fields = self
            .entity_graph
            .get(&table)
            .map(|e| e.fields.iter().filter(|f| !is_system_column(&f.name)).count())
            .unwrap_or(0);
        if user_fields <= 1 {
            return Err(PksError::ValidationError(format!(
                "cannot drop column '{}': table '{}' must keep at least one user column",
                column, table
            )));
        }

        // 4. relation 引用检查：被关系声明引用的列摘掉会断 JOIN 路径，拒绝
        if self.relation_graph.is_column_referenced(&table, &column) {
            return Err(PksError::ValidationError(format!(
                "column '{}' is referenced by a relation; drop not supported yet",
                column
            )));
        }

        // 4.5 级联清理：键列 / INCLUDE 列 / 表达式键引用本列的 SQL 二级索引会随列摘除而失效
        // （列不在后 compute_key 取不到该列 → 行被静默跳过 → 索引结果错误，构成跨
        // 存储‑引擎边界的数据正确性风险）。按 SQL 标准 CASCADE 语义级联删除依赖索引，
        // 并失效执行器内存索引缓存，避免陈旧倒排残留污染后续查询。
        {
            let dependent: Vec<String> = {
                let eg = self
                    .entity_graph
                    .get(&table)
                    .expect("table existence checked by alter_field_check");
                eg.indexes
                    .values()
                    .filter(|idx| {
                        idx.keys.iter().any(|k| match k {
                            IndexKeyPart::Column(c) => c == &column,
                            IndexKeyPart::Expression(e) => e.contains(&column),
                        }) || idx.include.iter().any(|c| c == &column)
                    })
                    .map(|idx| idx.name.clone())
                    .collect()
            };
            if !dependent.is_empty() {
                let mut eg = self
                    .entity_graph
                    .get_mut(&table)
                    .expect("table existence checked by alter_field_check");
                for name in &dependent {
                    eg.indexes.remove(name);
                }
                drop(eg);
                // 失效执行器内存索引缓存（避免陈旧倒排残留）
                self.executor.drop_sql_index_cache(&table);
                self.executor.invalidate_sql_index(&table);
            }
        }

        // 5. entity_graph 摘列（V3 列序绑定，位置随 storage 同步收缩）
        let mut entity_ref = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let pos = entity_ref
            .fields
            .iter()
            .position(|f| f.name == column)
            .expect("existence checked by alter_field_check");
        entity_ref.fields.remove(pos);
        drop(entity_ref);

        // 6. storage 物理列移除（PAX 列存：删列数组 + 缓冲区位置槽，零行重写）
        self.storage
            .alter_drop_column(&table, &column)
            .map_err(|e| PksError::DatabaseError(format!("alter_drop_column storage failure: {e}")))?;

        // 7-9. 缓存失效 + 持久化 + 审计
        self.executor.clear_plan_cache();
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        self.executor.bump_generation(&table);
        crate::executor::entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "alter_drop_column",
                table: &table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: Some(&serde_json::Value::String(column.clone())),
                new_value: None,
            },
        ) {
            tracing::error!(error = %e, table = %table, "alter_drop_column 审计写入失败");
        }
        Ok(())
    }

    /// #3 索引增强：CREATE INDEX 执行（支持单列/多列/表达式/UNIQUE/INCLUDE/
    /// 部分索引/USING/WITH/CONCURRENTLY 全部形态）。
    ///
    /// 元数据（统一 `IndexMeta`）写入 `EntityDef.indexes`，随 `schema.json` 持久化；
    /// UNIQUE 索引在落盘前扫描既有行预检重复键；写后失效执行器内存索引 + 落盘 + 审计。
    pub fn create_index(&self, meta: IndexMeta, if_not_exists: bool) -> PksResult<()> {
        let _guard = self.schema_lock.lock();
        self.create_index_inner(meta, if_not_exists)
    }

    /// `create_index` 的无锁内部实现（调用方需已持有 `schema_lock`，
    /// 例如 `alter_table` 内复用，避免重复加锁死锁）。
    fn create_index_inner(&self, meta: IndexMeta, if_not_exists: bool) -> PksResult<()> {
        let index_name = meta.name.clone();
        let table_owned = meta.table.clone();
        let table = table_owned.as_str();

        // 1. 表存在性
        if !self.entity_graph.contains_key(table) {
            return Err(PksError::TableNotFound(table.to_string()));
        }
        // 2. 键列存在性 + 系统列保护（仅普通列键可校验；表达式键的列引用留待写路径求值）
        {
            let entity = self.entity_graph.get(table).unwrap();
            for kp in &meta.keys {
                if let IndexKeyPart::Column(c) = kp {
                    if is_system_column(c) {
                        return Err(PksError::PermissionDenied(format!(
                            "column '{}' is a system column, cannot create index on it",
                            c
                        )));
                    }
                    if !entity.fields.iter().any(|f| f.name == *c) {
                        return Err(PksError::FieldNotFound(c.clone()));
                    }
                }
            }
            for inc in &meta.include {
                if !entity.fields.iter().any(|f| f.name == *inc) {
                    return Err(PksError::FieldNotFound(inc.clone()));
                }
            }
        }
        // 3. 索引名唯一性（同一表内）
        {
            let entity = self.entity_graph.get(table).unwrap();
            if entity.indexes.contains_key(&meta.name) {
                if if_not_exists {
                    return Ok(()); // 幂等短路
                }
                return Err(PksError::ValidationError(format!(
                    "index '{}' already exists on table '{}'",
                    meta.name, table
                )));
            }
        }
        // 4. UNIQUE 预检：扫描既有行，确保无重复键（NULL 不计重复，符合 SQL 语义）
        if meta.unique {
            if let Some(dup) =
                self.executor
                    .index_unique_violation_on_create(table, &meta)?
            {
                return Err(PksError::ValidationError(format!(
                    "CREATE UNIQUE INDEX '{}' failed: duplicate key {:?} already exists",
                    meta.name, dup
                )));
            }
        }
        // 4.5 C-2 语法通道（2026-10-21）：`USING gin` = JSON 键 GIN 标记。
        // PG `CREATE INDEX ... USING gin (jsonb_col)` 语义等价物：键列置
        // FieldDef.json_gin = true（块构建/盘载时建 GinPosting 键倒排，
        // `@>`/`?`/`?|`/`?&` 据键剪枝）。类型面：Json/Array 直接收；
        // **String 也收**——SQL 面 JSON/JSONB 列设计上映射为 String（type_map
        // "Json→Utf8"，存储统一按 JSON 文本存，GinPosting 的 Str 通道按文本
        // 解析抽键，解析失败自键——剪枝仍是必要条件，方向安全）。表达式键
        // 诚实拒绝（无法定位单列）。
        if meta.using.as_deref() == Some("gin") {
            let entity = self.entity_graph.get(table).unwrap();
            for kp in &meta.keys {
                let IndexKeyPart::Column(c) = kp else {
                    return Err(PksError::ValidationError(format!(
                        "USING gin requires plain columns (expression key not supported)"
                    )));
                };
                let ft = entity
                    .fields
                    .iter()
                    .find(|f| f.name == *c)
                    .map(|f| &f.field_type);
                match ft {
                    Some(pks_common::entity::FieldType::Json)
                    | Some(pks_common::entity::FieldType::Array { .. })
                    | Some(pks_common::entity::FieldType::String) => {}
                    Some(other) => {
                        return Err(PksError::ValidationError(format!(
                            "USING gin requires a json/array/text column, but column '{}' is {:?} (use btree/hash for numeric columns)",
                            c, other
                        )))
                    }
                    None => return Err(PksError::FieldNotFound(c.clone())),
                }
            }
            drop(entity);
        }
        // 5. 元数据写入：表级 entity_graph 插入索引定义
        {
            let mut entity = self.entity_graph.get_mut(table).unwrap();
            // C-2 语法通道：gin 索引键列翻转 json_gin 标记（同一临界区 +
            // 同一次 entity_graph 持久化，标记与索引登记原子生效）。
            if meta.using.as_deref() == Some("gin") {
                for kp in &meta.keys {
                    if let IndexKeyPart::Column(c) = kp
                        && let Some(f) = entity.fields.iter_mut().find(|f| f.name == *c)
                    {
                        f.json_gin = true;
                    }
                }
            }
            entity.indexes.insert(meta.name.clone(), meta);
            drop(entity);
        }
        // 6. 持久化 + 缓存失效 + 内存索引失效 + 审计
        crate::executor::entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        self.executor.clear_plan_cache();
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        self.executor.bump_generation(&table);
        self.executor.invalidate_sql_index(table);
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "create_index",
                table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: Some(&serde_json::json!({"index": index_name})),
            },
        ) {
            tracing::error!(error = %e, table = %table, "create_index 审计写入失败");
        }
        Ok(())
    }

    /// #3 索引 MVP：DROP INDEX 执行。
    ///
    /// 摘除 `EntityDef.indexes` 中对应索引定义（持久化 + 缓存失效 + 内存索引失效）。
    /// `table` 可空（未提供时跨表查找索引名）；`if_exists` 时索引不存在则静默跳过。
    pub fn drop_index(
        &self,
        name: &str,
        table: Option<&str>,
        if_exists: bool,
    ) -> PksResult<()> {
        let _guard = self.schema_lock.lock();

        // 1. 定位索引所属表
        let target_table: String = match table {
            Some(t) => {
                if !self.entity_graph.contains_key(t) {
                    if if_exists {
                        return Ok(());
                    }
                    return Err(PksError::TableNotFound(t.to_string()));
                }
                t.to_string()
            }
            None => {
                // 未提供表名：跨表查找包含该索引名的表
                match self
                    .entity_graph
                    .iter()
                    .find(|e| e.indexes.contains_key(name))
                {
                    Some(e) => e.key().clone(),
                    None => {
                        if if_exists {
                            return Ok(()); // IF EXISTS：索引不存在静默跳过
                        }
                        return Err(PksError::ValidationError(format!(
                            "index '{}' does not exist",
                            name
                        )));
                    }
                }
            }
        };
        if !self.entity_graph.contains_key(&target_table) {
            if if_exists {
                return Ok(());
            }
            return Err(PksError::TableNotFound(target_table));
        }

        // 2. 摘除索引元数据
        {
            let mut entity = self.entity_graph.get_mut(&target_table).unwrap();
            let removed = entity.indexes.remove(name);
            if removed.is_none() {
                if if_exists {
                    drop(entity);
                    return Ok(());
                }
                drop(entity);
                return Err(PksError::ValidationError(format!(
                    "index '{}' does not exist on table '{}'",
                    name, target_table
                )));
            }
            // C-2 语法通道对称面：被摘的是 gin 索引 → 回收键列 json_gin 标记
            //（仅当无其它 gin 索引仍覆盖该列——PG 语义：索引删则标记失效）。
            if let Some(meta) = removed
                && meta.using.as_deref() == Some("gin")
            {
                for kp in &meta.keys {
                    if let IndexKeyPart::Column(c) = kp {
                        let still_covered = entity.indexes.values().any(|m| {
                            m.using.as_deref() == Some("gin")
                                && m.keys.iter().any(|k| matches!(k, IndexKeyPart::Column(kc) if kc == c))
                        });
                        if !still_covered
                            && let Some(f) = entity.fields.iter_mut().find(|f| f.name == *c)
                        {
                            f.json_gin = false;
                        }
                    }
                }
            }
            drop(entity);
        }
        // 3. 持久化 + 缓存失效 + 内存索引移除 + 审计
        crate::executor::entity_persist::save_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
        )?;
        self.executor.clear_plan_cache();
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, target_table));
        self.executor.bump_generation(&target_table);
        self.executor.drop_sql_index_cache(&target_table);
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "drop_index",
                table: &target_table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: Some(&serde_json::json!({"index": name})),
                new_value: None,
            },
        ) {
            tracing::error!(error = %e, table = %target_table, "drop_index 审计写入失败");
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
        default_expr: Option<String>,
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
        // G-07：字面量默认与函数默认表达式互斥——设置一方清另一方
        field.default = if default_expr.is_some() { None } else { value };
        field.default_expr = default_expr;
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
        field.default_expr = None;
        drop(entity_ref);
        self.finish_metadata_alter(&table, "alter_drop_default", &column, None)
    }

    // === #54 ADD / DROP CONSTRAINT 实现 ===

    /// #54 ADD CONSTRAINT (UNIQUE)：复用 `create_index_inner` 建唯一索引
    /// （`create_index` 自带加锁；此处已在 `alter_table` 锁内，故调无锁内部版）。
    fn alter_add_unique_constraint_impl(
        &self,
        table: String,
        name: Option<String>,
        columns: Vec<String>,
    ) -> PksResult<()> {
        if columns.is_empty() {
            return Err(PksError::ValidationError(
                "ADD CONSTRAINT UNIQUE requires at least one column".into(),
            ));
        }
        let index_name = name.unwrap_or_else(|| format!("uniq_{}_{}", table, columns.join("_")));
        let keys: Vec<IndexKeyPart> = columns
            .iter()
            .map(|c| IndexKeyPart::Column(c.clone()))
            .collect();
        let meta = IndexMeta {
            name: index_name,
            table: table.clone(),
            keys,
            unique: true,
            include: vec![],
            predicate: None,
            using: None,
            with_options: std::collections::HashMap::new(),
            concurrently: false,
        };
        self.create_index_inner(meta, false)
    }

    /// #54 ADD CONSTRAINT (CHECK)：挂入 `entity.checks`，写路径 fail-closed 求值。
    ///
    /// SQL 标准语义（PG/MySQL 同）：ADD 时**校验存量行**——任一存量行使 CHECK
    /// 求值为 FALSE/不可求值则 ADD 整体失败（constraint 未挂上），避免"挂上后
    /// 存量违例行继续躺着、约束只拦新写入"的半吊子状态。求值复用写路径同一
    /// 表达式求值器（`sql_index_expr::eval_predicate`），口径一致。
    fn alter_add_check_constraint_impl(
        &self,
        table: String,
        name: Option<String>,
        expr: String,
    ) -> PksResult<()> {
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table));
        }
        // 存量行预检（fail-closed：求值 FALSE/不可求值即拒）
        {
            let entity = self.entity_graph.get(&table).unwrap();
            let cname_preview =
                name.clone().unwrap_or_else(|| format!("chk_{}_{}", table, entity.checks.len() + 1));
            let rows = self.storage().scan(&table)?;
            for row in &rows {
                let resolve = |c: &str| -> Option<serde_json::Value> {
                    // 大小写不敏感列解析（与 executor enforce_row_constraints 同口径）
                    let target = c.to_ascii_lowercase();
                    row.iter()
                        .find(|(n, _)| n.to_ascii_lowercase() == target)
                        .map(|(_, v)| v.to_json_value())
                };
                if !pks_executor::sql_index_expr::eval_predicate(&expr, &resolve) {
                    return Err(PksError::ValidationError(format!(
                        "check constraint '{}' is violated by existing row key={} in table '{}' (rows_affected: {})",
                        cname_preview,
                        row.key,
                        table,
                        rows.len()
                    )));
                }
            }
        }
        let mut entity = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let cname = name.unwrap_or_else(|| format!("chk_{}_{}", table, entity.checks.len() + 1));
        entity.checks.insert(
            cname.clone(),
            CheckConstraint {
                name: cname.clone(),
                expr: expr.clone(),
            },
        );
        drop(entity);
        self.finish_metadata_alter(
            &table,
            "alter_add_check_constraint",
            &cname,
            Some(&serde_json::json!({"expr": expr})),
        )
    }

    /// #54 ADD CONSTRAINT (FOREIGN KEY)：挂入 `entity.foreign_keys`。
    fn alter_add_foreign_key_impl(
        &self,
        table: String,
        fk: ForeignKeyConstraint,
    ) -> PksResult<()> {
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table.clone()));
        }
        // 存量孤儿行预检（SQL 标准语义）：ADD FK 时子表既有行在父表引用列中
        // 必须存在（NULL 豁免），任一孤儿 → ADD 整体失败。
        {
            let child = self.entity_graph.get(&table).unwrap();
            let _ = child; // 仅确认表存在；键集合用父表全扫构建
            let parent_rows = self.storage().scan(&fk.ref_table)?;
            let mut parent_keys: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for prow in &parent_rows {
                let mut parts = Vec::with_capacity(fk.ref_columns.len());
                let mut ok = true;
                for rc in &fk.ref_columns {
                    let target = rc.to_ascii_lowercase();
                    match prow
                        .iter()
                        .find(|(n, _)| n.to_ascii_lowercase() == target)
                        .map(|(_, v)| v.to_json_value())
                    {
                        Some(v) if !v.is_null() => parts.push(v.to_string()),
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    parent_keys.insert(parts.join("\u{1f}"));
                }
            }
            let child_rows = self.storage().scan(&table)?;
            for row in &child_rows {
                let mut parts = Vec::with_capacity(fk.columns.len());
                let mut all_present = true;
                for lc in &fk.columns {
                    let target = lc.to_ascii_lowercase();
                    match row
                        .iter()
                        .find(|(n, _)| n.to_ascii_lowercase() == target)
                        .map(|(_, v)| v.to_json_value())
                    {
                        Some(v) if !v.is_null() => parts.push(v.to_string()),
                        _ => {
                            all_present = false;
                            break;
                        }
                    }
                }
                if !all_present {
                    continue; // NULL 豁免（与写路径 enforce_foreign_keys 同口径）
                }
                let key = parts.join("\u{1f}");
                if !parent_keys.contains(&key) {
                    return Err(PksError::ValidationError(format!(
                        "foreign key '{}' is violated by existing row key={} in table '{}': value ({}) not found in parent table '{}'",
                        fk.name,
                        row.key,
                        table,
                        key,
                        fk.ref_table
                    )));
                }
            }
        }
        let mut entity = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        entity
            .foreign_keys
            .insert(fk.name.clone(), fk.clone());
        drop(entity);
        self.finish_metadata_alter(
            &table,
            "alter_add_foreign_key",
            &fk.name,
            Some(&serde_json::json!({"ref_table": fk.ref_table})),
        )
    }

    /// #54 ADD CONSTRAINT (PRIMARY KEY)：仅单列且当前无 PK 时设置字段标识。
    fn alter_add_primary_key_impl(
        &self,
        table: String,
        columns: Vec<String>,
    ) -> PksResult<()> {
        if columns.len() != 1 {
            return Err(PksError::ValidationError(
                "ALTER ADD PRIMARY KEY: only single-column primary key is supported".into(),
            ));
        }
        let col = &columns[0];
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table.clone()));
        }
        let mut entity = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        if entity.primary_key().is_some() {
            return Err(PksError::ValidationError(format!(
                "table '{}' already has a primary key",
                table
            )));
        }
        let field = entity
            .fields
            .iter_mut()
            .find(|f| &f.name == col)
            .ok_or_else(|| PksError::FieldNotFound(col.clone()))?;
        field.primary_key = true;
        drop(entity);
        self.finish_metadata_alter(&table, "alter_add_primary_key", col, None)
    }

    /// #54 DROP CONSTRAINT：按名在 indexes / checks / foreign_keys 中查找并移除。
    fn alter_drop_constraint_impl(
        &self,
        table: String,
        name: String,
        if_exists: bool,
    ) -> PksResult<()> {
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table.clone()));
        }
        let mut entity = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let removed = entity.indexes.remove(&name).is_some()
            || entity.checks.remove(&name).is_some()
            || entity.foreign_keys.remove(&name).is_some();
        drop(entity);
        if !removed {
            if if_exists {
                return Ok(());
            }
            return Err(PksError::ValidationError(format!(
                "constraint '{}' does not exist on table '{}'",
                name, table
            )));
        }
        self.finish_metadata_alter(&table, "alter_drop_constraint", &name, None)
    }

    /// #54 DROP FOREIGN KEY：从 `foreign_keys` 移除。
    fn alter_drop_foreign_key_impl(
        &self,
        table: String,
        name: String,
        if_exists: bool,
    ) -> PksResult<()> {
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table.clone()));
        }
        let mut entity = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        let removed = entity.foreign_keys.remove(&name).is_some();
        drop(entity);
        if !removed {
            if if_exists {
                return Ok(());
            }
            return Err(PksError::ValidationError(format!(
                "foreign key '{}' does not exist on table '{}'",
                name, table
            )));
        }
        self.finish_metadata_alter(&table, "alter_drop_foreign_key", &name, None)
    }

    /// #56 MODIFY/CHANGE COLUMN：元数据级列类型重写 + 可选重命名。
    ///
    /// 仅改 EntityDef 字段元数据（field_type/nullable/default/auto_increment），
    /// 不改 PAX 块结构；现有行二进制表示保持不变，新类型自此刻起用于读取
    /// （best-effort）。物理级数据重写（按新类型重编码既有行）属 Plan53 引擎级，
    /// 不在本路径范围内。改名时同步物理层 PaxTable 列元数据。
    fn alter_modify_column_impl(
        &self,
        table: String,
        column: String,
        new_name: Option<String>,
        field_type: FieldType,
        nullable: bool,
        default: Option<serde_json::Value>,
        default_expr: Option<String>,
        auto_increment: bool,
    ) -> PksResult<()> {
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table.clone()));
        }
        let mut entity = self
            .entity_graph
            .get_mut(&table)
            .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
        // 系统列保护：禁止改写 _pks_uid/_pks_owner 的类型或改名
        if is_system_column(&column) {
            return Err(PksError::PermissionDenied(format!(
                "column '{}' is a system column, MODIFY/CHANGE forbidden",
                column
            )));
        }
        // 新名冲突检查（排除自身）：先于可变借用，避免借用冲突
        if let Some(nn) = &new_name {
            if entity
                .fields
                .iter()
                .any(|f| f.name == *nn && f.name != column)
            {
                return Err(PksError::ValidationError(format!(
                    "column '{}' already exists in table '{}'",
                    nn, table
                )));
            }
        }
        let field = entity
            .fields
            .iter_mut()
            .find(|f| f.name == column)
            .ok_or_else(|| PksError::FieldNotFound(column.clone()))?;
        // AUTO_INCREMENT 强制 NOT NULL
        let nullable = if auto_increment { false } else { nullable };
        field.field_type = field_type;
        field.nullable = nullable;
        // G-07：字面量默认与函数默认表达式互斥
        field.default = if default_expr.is_some() { None } else { default };
        field.default_expr = default_expr;
        field.auto_increment = auto_increment;
        if let Some(nn) = &new_name {
            field.name = nn.clone();
        }
        // 释放 entity_graph 的借用，再走 storage 物理层（避免同时持有两把锁）
        drop(entity);
        // 物理层 PaxTable 元数据同步（改名需重建列元数据）
        if let Some(nn) = &new_name {
            self.storage
                .alter_rename_column(&table, &column, nn)
                .map_err(|e| {
                    PksError::DatabaseError(format!("alter_rename_column storage failure: {e}"))
                })?;
        }
        self.finish_metadata_alter(&table, "alter_modify_column", &column, None)
    }

    /// plan60 G-02：`ALTER COLUMN ... TYPE` —— 诚实子集（fail-closed）。
    ///
    /// **同型重述**（新 FieldType 与现类型相同，如 `INT TYPE INT`、
    /// `VARCHAR(10) TYPE VARCHAR(20)` 均映射 `FieldType::String`）：no-op 成功。
    ///
    /// **真实类型变更**：诚实拒绝。证据（2026-10-02 实测）：bitcask 热区与 PAX
    /// 块均按 `PaxTable.field_types` 槽位编解码——entity 元数据先行更新 +
    /// 逐行 update 重写会让新值按新类型编码、旧读路径按旧槽位解码（f64 位型
    /// 被 i64 槽重解释 → 42.0 读成 4.631e18）。忠实重编码必须动 storage 层
    /// （热区 + 块 + WAL 一致性 + 崩溃安全 failpoint 验证），是 Plan60 §3-G02
    /// 的后续 storage 钩子工作项；即便 `USING` 已授权也不能绕过——授权解决的
    /// 是"语义上是否允许 cast"，重编码缺失时执行只会产生损坏数据。
    fn alter_change_column_type_impl(
        &self,
        table: String,
        column: String,
        field_type: FieldType,
        using_cast: bool,
    ) -> PksResult<()> {
        if !self.entity_graph.contains_key(&table) {
            return Err(PksError::TableNotFound(table.clone()));
        }
        if is_system_column(&column) {
            return Err(PksError::PermissionDenied(format!(
                "column '{column}' is a system column, ALTER TYPE forbidden"
            )));
        }
        let old_type = {
            let entity = self
                .entity_graph
                .get(&table)
                .ok_or_else(|| PksError::TableNotFound(table.clone()))?;
            let field = entity
                .fields
                .iter()
                .find(|f| f.name == column)
                .ok_or_else(|| PksError::FieldNotFound(column.clone()))?;
            field.field_type.clone()
        };
        if old_type == field_type {
            // 同型重述：no-op（合法且幂等，不触任何物理数据）
            self.finish_metadata_alter(&table, "alter_change_column_type", &column, None)?;
            return Ok(());
        }
        // plan60 G-02 storage 钩子（plan61 §六.2 落地，2026-10-08）：真实类型
        // 变更 = metadata 先行 + 物理重编码。顺序契约：**storage 钩子先跑**
        //——它按 PaxTable 当前 field_types 读旧列值；若 entity 先行改类型，
        // 而 PaxTable（entity_graph 注入的共享快照之外的另一份 field_types）
        // 仍是旧型时语义混乱，更糟的是中途失败会留下「engine 说新型/存储旧型」
        // 的撕裂态。storage 层兼容矩阵与 cast 失败会整体拒绝（零半程态，
        // 不改任何东西）；成功返回后才落 entity metadata。
        let storage = self.storage_handle().clone();
        let Some(pax) = storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        else {
            return Err(PksError::InvalidOperation(format!(
                "ALTER COLUMN {column} TYPE requires a PaxBackend storage (physical \
                 re-encoding not available on this backend)"
            )));
        };
        pax.alter_column_type__shell(&table, &column, &field_type, using_cast)?;

        // 物理重编码成功：落 entity metadata（FieldType 槽）+ 常规收尾。
        {
            let mut entity = self
                .entity_graph
                .get(&table)
                .ok_or_else(|| PksError::TableNotFound(table.clone()))?
                .clone();
            if let Some(field) = entity.fields.iter_mut().find(|f| f.name == column) {
                field.field_type = field_type.clone();
            }
            crate::entity::register_entity(&self.entity_graph, &self.relation_graph, entity);
        }
        self.finish_metadata_alter(&table, "alter_change_column_type", &column, None)?;
        Ok(())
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
        // 🔴 DDL 路径补 bump generation（plan53 §2.1 前置坑，2026-10-08 填坑）：
        // 此前 DDL 只清缓存不 bump `table_generations`（坑记录：plan51"失效
        // 机制"节）——乐观验证快照（plan53 §2.1）拿 generation 当冲突凭据，
        // DDL 改了表结构却不 bump = 进行中事务的快照凭据未失效，乐观验证
        // 漏检 DDL↔事务并发。本函数是全部 12 个 alter 变体的公共收尾，
        // 一处 bump 全覆盖。
        self.executor.bump_generation(table);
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
