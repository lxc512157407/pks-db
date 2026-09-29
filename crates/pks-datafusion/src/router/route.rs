//! route 主决策链（自 router.rs 1:1 下沉）：DSQP 转译尝试 → 成本感知分流 → DataFusion 执行。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
use thiserror::Error;
use super::super::router_utils::{
    InvalidationScope, collect_table, expr_has_function, expr_has_subquery,
    extract_pitr_version, extract_where_clause, is_complex_statement, leaf_name,
    statement_table_names, write_invalidation_for_stmt,
};
use super::mask_conn_str;
use super::{ForeignLocalizationInfo, PksSqlRouter, RouteResult, RouterError, ROW_THRESHOLD};

impl PksSqlRouter {

    /// P0-X2：CTAS 物化前需丢弃的【输出列】集合。
    ///
    /// 裁定链：逻辑计划投影抽取 `输出列 -> (源表, 源列)` → `role_allows` 按**源列**
    /// 判角色门 → 不可见者按**输出列**丢弃（`salary AS x` 按 "employees".salary 裁定、
    /// 按 "x" 丢弃——新表无自身策略，必须在写入前裁，查询期过滤救不了物化）。
    /// 限定符/投影不可解析（聚合、表达式列）时退化为按输出列名的保守判定
    /// （`role_allows_unqualified`）。
    ///
    /// 策略来源：Router 自身注入（`with_column_security`）优先，缺省回退进程级
    /// `global_column_security()`（executor 装配点写入）；皆缺省或策略为空 →
    /// 不裁剪（原行为）。主体取 task-local principal（MCP/DSQP 入口已 scope）；
    /// 无主体按空角色主体裁定（fail-closed：受限列一律丢弃）。
    fn ctas_columns_to_drop(
        &self,
        plan: &datafusion::logical_expr::LogicalPlan,
    ) -> std::collections::HashSet<String> {
        use crate::auth::column_security::{ColumnSecurity, global_column_security};
        use crate::auth::principal_context;

        let sec: &ColumnSecurity = match self.column_security.as_ref() {
            Some(sec) => sec,
            None => match global_column_security() {
                Some(g) => g,
                None => return std::collections::HashSet::new(),
            },
        };
        if sec.is_permissive() {
            return std::collections::HashSet::new();
        }
        let principal = principal_context::current().unwrap_or_else(|| {
            // 无主体上下文（内部直调）：按空角色主体 fail-closed。
            crate::auth::Principal {
                id: "anonymous".into(),
                kind: crate::auth::PrincipalKind::User,
                tenant_id: None,
                roles: Vec::new(),
                enabled: true,
            }
        });

        let out_to_src = ctas_projection_map(plan);
        let mut drop = std::collections::HashSet::new();
        if out_to_src.is_empty() {
            // 投影不可解析：对全部输出列做按列名的保守判定
            for f in plan.schema().fields() {
                if !sec.role_allows_unqualified(f.name(), &principal) {
                    drop.insert(f.name().clone());
                }
            }
            return drop;
        }
        for (out, (rel, src)) in out_to_src {
            let allowed = match rel {
                Some(t) => sec.role_allows(&t, &src, &principal),
                None => sec.role_allows_unqualified(&src, &principal),
            };
            if !allowed {
                drop.insert(out);
            }
        }
        drop
    }

    /// 路由内核：简单查询（含 UPDATE 等可转译写）→ DSQP 转译执行；否则 DataFusion 兜底 + 写缓存。
    ///
    /// **外部表路由**（plans/2.dashboard数据导入导出.md Phase 1-3）：
    /// - 查询涉及**未本地化**外部表 → 走 DataFusion 联邦查询路径（委托外部 provider）；
    ///   后续异步触发 CopyEngine 按需复制命中的数据（路径B）。
    /// - 查询涉及**已本地化**外部表 或 纯本地表 → 尝试 DSQP 转译；失败则 DataFusion。
    pub(crate) async fn route(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::Statement;

        // 🎯 DDL 语句处理
        if let Some(stmt) = stmt {
            // DROP TABLE → 接通内核 PksDb::drop_table（#16 修复）。内核 drop_table 完整实现：
            // schema_lock + 不可变表保护 + 存储删除 + entity/relation 清理 + 缓存失效 + 持久化。
            // 不走 DataFusion：PksTableProvider 无 drop 钩子，且 register_all 每次从
            // entity_graph 重注册，DataFusion DROP 连会话内"消失"都维持不住，更不删存储数据。
            if let Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Table,
                names,
                if_exists,
                ..
            } = stmt
            {
                for name in names {
                    let table = leaf_name(&name);
                    match self.db.drop_table(&table) {
                        Ok(()) => {
                            // 摘除 DF catalog 的 stale 注册：PksTableProvider 持有建注册时的
                            // schema 快照，内核 drop 不碰 DF catalog；不摘的话同名 CREATE 后
                            // register_all 的 table_exist 幂等守卫会跳过重注册，SELECT * 打到
                            // 旧 provider → 旧列集（DuckDB SLT eq_ineq_join 8 条 mismatch 实锤）。
                            // 仅当前会话 ctx；跨会话（TxnSessionRegistry）的 stale 注册由各会话
                            // register_all 时 table_exist 同样遮蔽——多会话 DDL 传播是已知边界。
                            if let Err(e) =
                                self.ctx.session_context().deregister_table(table.clone())
                            {
                                tracing::warn!(
                                    table = %table,
                                    error = %e,
                                    "drop_table 后摘除 DataFusion catalog 注册失败"
                                );
                            }
                        }
                        // IF EXISTS：表不存在时静默跳过（SQL 语义）
                        Err(crate::error::PksError::TableNotFound(_)) if *if_exists => {}
                        Err(e) => return Err(RouterError::Dsqp(e)),
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // SET 会话变量 no-op 拦截（2026-09-26，MTR 语料三分法挂账收编：
            // v14+tidb 两台账 30 处）。此前 SET 直落 DataFusion，其 SET 只认
            // 自家 `datafusion.execution.*` 命名空间——MySQL 系语句一律报错：
            // `SET [SESSION] TRANSACTION ISOLATION LEVEL X` → "SetTransaction
            // not implemented"；`SET transaction_read_only=0` → "could not
            // find config namespace"。收编语义：隔离级别/只读等事务修饰按
            // no-op 接受（引擎事务模型不受这些提示影响，与 DuckDB 对未知
            // session 变量的宽松面一致），白名单会话变量静默接受。
            if let Statement::Set(set) = stmt {
                use sqlparser::ast::Set;
                let accepted = match set {
                    // SET [SESSION|LOCAL] TRANSACTION ISOLATION LEVEL ... / READ ONLY
                    Set::SetTransaction { .. } => true,
                    // SET var = value：变量名（去 @@/点路径首段）在白名单
                    Set::SingleAssignment { variable, .. } => {
                        let name = variable
                            .0
                            .last()
                            .and_then(|p| p.as_ident())
                            .map(|i| i.value.to_ascii_lowercase())
                            .unwrap_or_default();
                        matches!(
                            name.as_str(),
                            "transaction_read_only"
                                | "tx_read_only"
                                | "transaction_isolation"
                                | "tx_isolation"
                                | "autocommit"
                                | "sql_mode"
                                | "sql_safe_updates"
                                | "sql_select_limit"
                                | "sql_notes"
                                | "sql_warnings"
                                | "foreign_key_checks"
                                | "unique_checks"
                                | "character_set_client"
                                | "character_set_results"
                                | "character_set_connection"
                                | "collation_connection"
                                | "time_zone"
                                | "wait_timeout"
                                | "interactive_timeout"
                                | "net_read_timeout"
                                | "net_write_timeout"
                                | "max_execution_time"
                                | "group_concat_max_len"
                                | "innodb_lock_wait_timeout"
                        )
                    }
                    _ => false,
                };
                if accepted {
                    tracing::debug!(sql, "SET 会话变量 no-op 接受");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // 不在收编面 → 原路径落 DataFusion（保持既有报错行为，不吞未知面）
            }

            // ALTER TABLE → Plan52 实现（RENAME TABLE / RENAME COLUMN / ADD COLUMN）
            if let Statement::AlterTable(alter) = stmt {
                use sqlparser::ast::AlterTableOperation::*;
                let table = leaf_name(&alter.name);
                
                for op in &alter.operations {
                    match op {
                        // 标准语法：ALTER TABLE t RENAME TO t2
                        RenameTable { table_name } => {
                            let new_name = match table_name {
                                sqlparser::ast::RenameTableNameKind::To(new)
                                | sqlparser::ast::RenameTableNameKind::As(new) => leaf_name(new),
                            };
                            tracing::info!(from = %table, to = %new_name, "ALTER TABLE RENAME TO");
                            self.db.alter_table(pks_engine::alter::AlterOp::RenameTable {
                                old: table.clone(),
                                new: new_name.clone(),
                            })?;
                            // DF catalog 同步：摘除旧 provider（stale schema 快照），
                            // 注册新 provider——与 DropTable 分支同款模式（router Drop
                            // 后同名 CREATE 曾因 stale 注册打到旧 provider）。
                            if let Err(e) =
                                self.ctx.session_context().deregister_table(table.clone())
                            {
                                tracing::warn!(error = %e, "alter rename: deregister old table failed");
                            }
                            if let Some(entity) = self.db.entity_graph.get(&new_name) {
                                let entity = std::sync::Arc::new(entity.value().clone());
                                if let Err(e) = self.ctx.register_table(&new_name, entity) {
                                    tracing::warn!(error = %e, "alter rename: register new table failed");
                                }
                            }
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 标准语法：ALTER TABLE t RENAME COLUMN a TO b
                        RenameColumn { old_column_name, new_column_name } => {
                            let old = super::super::router_utils::normalize_ident(old_column_name);
                            let new = super::super::router_utils::normalize_ident(new_column_name);
                            tracing::info!(table = %table, from = %old, to = %new, "ALTER TABLE RENAME COLUMN");
                            self.db.alter_table(pks_engine::alter::AlterOp::RenameColumn {
                                table: table.clone(),
                                old,
                                new,
                            })?;
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 标准语法：ALTER TABLE t ADD COLUMN c INT
                        AddColumn { column_def, if_not_exists: _, .. } => {
                            // 列解析（复用 CreateTable 的类型转换）
                            use crate::sql_compat::translator::sql_data_type_to_field_type;
                            let col_name = super::super::router_utils::normalize_ident(&column_def.name);
                            let field_type = match sql_data_type_to_field_type(&column_def.data_type) {
                                Ok(ft) => ft,
                                Err(e) => {
                                    return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                        format!("ADD COLUMN: failed to parse type of column '{}': {}", col_name, e),
                                    )));
                                }
                            };
                            // 解析列选项（NOT NULL / DEFAULT 等）
                            let mut nullable = true;
                            let mut default_value: Option<serde_json::Value> = None;
                            // BATCH-31：ALTER ADD COLUMN 的自增标记（MySQL 侧
                            // 加自增列的语料形态，保持与 CREATE 循环同口径）
                            let mut auto_increment = false;
                            for opt in &column_def.options {
                                use sqlparser::ast::ColumnOption::*;
                                match &opt.option {
                                    NotNull => nullable = false,
                                    Null => nullable = true,
                                    Default(expr) => {
                                        default_value = crate::sql_compat::translator_filters::extract_expr_value(expr)
                                            .ok()
                                            .flatten();
                                    }
                                    DialectSpecific(tokens) => {
                                        if tokens.iter().any(|t| {
                                            t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                        }) {
                                            auto_increment = true;
                                            nullable = false;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let field = crate::entity::FieldDef {
                                name: col_name.clone(),
                                field_type,
                                nullable,
                                default: default_value,
                                auto_increment,
                                ..Default::default()
                            };
                            tracing::info!(table = %table, column = %col_name, "ALTER TABLE ADD COLUMN");
                            self.db.alter_table(pks_engine::alter::AlterOp::AddColumn {
                                table: table.clone(),
                                field,
                            })?;
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // DROP COLUMN / CHANGE COLUMN：诚实化报错
                        DropColumn { .. } => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    "ALTER TABLE DROP COLUMN not supported yet (Plan53)".into(),
                                ),
                            ));
                        }
                        ChangeColumn { .. } | ModifyColumn { .. } => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    "ALTER TABLE CHANGE/MODIFY COLUMN not supported yet (Plan53)".into(),
                                ),
                            ));
                        }
                        // 其余 ALTER 操作暂不支持
                        _ => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    format!("ALTER TABLE {:?} not supported yet", op).into(),
                                ),
                            ));
                        }
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // MySQL 语法：RENAME TABLE a TO b, c TO d → 循环调用 RenameTable
            if let Statement::RenameTable(renames) = stmt {
                for r in renames {
                    let old = leaf_name(&r.old_name);
                    let new = leaf_name(&r.new_name);
                    tracing::info!(from = %old, to = %new, "RENAME TABLE");
                    self.db.alter_table(pks_engine::alter::AlterOp::RenameTable {
                        old: old.clone(),
                        new: new.clone(),
                    })?;
                    // DF catalog 同步（与 ALTER RENAME TO 同款：摘旧 + 注册新）
                    if let Err(e) = self.ctx.session_context().deregister_table(old.clone()) {
                        tracing::warn!(error = %e, "rename table: deregister failed");
                    }
                    if let Some(entity) = self.db.entity_graph.get(&new) {
                        let entity = std::sync::Arc::new(entity.value().clone());
                        if let Err(e) = self.ctx.register_table(&new, entity) {
                            tracing::warn!(error = %e, "rename table: register new failed");
                        }
                    }
                }
                // 全量缓存失效（RENAME 跨表）
                self.apply_invalidation(Some(InvalidationScope::All));
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // CREATE TABLE → 接通内核 PksDb::create_table（#16 类型 DDL）。
            // 解析列定义 → 构造 EntityDef → create_table。复用 translator 的类型转译。
            if let Statement::CreateTable(ct) = stmt {
                use crate::entity::{EntityDef, FieldDef};
                use crate::sql_compat::translator::sql_data_type_to_field_type;

                // MySQL 分区 DDL 语义校验（BATCH-20）：语料 pinned 的禁型/重复键/
                // MAXVALUE 非末位三类违规必须在**建表前**拒绝——分区子句在
                // parse_sql 层已被剥掉（AST 无分区信息），只有原始 SQL 文本能校验。
                // 放在 parse_sql 层无效：解析失败会落 DF 兜底、DF 方言同样接受
                // 分区语法照样建表（首轮实证 ok -7 假阴性）。
                if let Some(reason) =
                    crate::sql_compat::parser::mysql_partition_violation(sql)
                {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("MySQL partition rule violation: {reason}"),
                    )));
                }

                /// DEFAULT 表达式 → JSON 字面量（字面量/负数/布尔；函数调用等
                /// 非字面量默认值不支持，返回 None 由 INSERT 缺列按普通缺列处理）
                fn default_expr_to_json(expr: &sqlparser::ast::Expr) -> Option<serde_json::Value> {
                    crate::sql_compat::translator_filters::extract_expr_value(expr)
                        .ok()
                        .flatten()
                }

                let table_name = leaf_name(&ct.name);

                // CREATE TABLE ... LIKE 源表（BATCH-22）：克隆源表 schema 建新表
                // （MySQL/Snowflake/Redshift 标准语义）。此前 runner 把
                // `create table like` 当 admin cmd 跳过 → 目标表永不存在 →
                // partition_datatype.slt t2 全部 34 条查询 `No field named`
                // 级联（该文件最大错误簇）。语义：列定义/DEFAULT/NULL/PK 全克隆，
                // 数据不克隆（LIKE 只复结构）。
                if let Some(like_kind) = &ct.like {
                    use sqlparser::ast::CreateTableLikeKind;
                    let like = match like_kind {
                        CreateTableLikeKind::Plain(l) | CreateTableLikeKind::Parenthesized(l) => l,
                    };
                    let src_table = leaf_name(&like.name);
                    let src_entity = self.db.entity_graph.get(&src_table).ok_or_else(|| {
                        RouterError::Dsqp(crate::error::PksError::TableNotFound(format!(
                            "CREATE TABLE {} LIKE: source table '{src_table}' not found",
                            table_name
                        )))
                    })?;
                    // IF NOT EXISTS + 已存在 → 幂等跳过（与普通 CREATE 同口径）
                    if ct.if_not_exists && self.db.table_exists(&table_name) {
                        tracing::debug!(table = %table_name, "CREATE TABLE LIKE IF NOT EXISTS: exists, skipping");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    if self.db.table_exists(&table_name) {
                        return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                            format!(
                                "Catalog Error: Table with name {} already exists!",
                                table_name
                            ),
                        )));
                    }
                    let mut entity = src_entity.value().clone();
                    entity.table_name = table_name.clone();
                    self.db.create_table(entity)?;
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                // 🔴 CTAS 短路守卫（bug #6 修复 + DoS 防护）：
                // 1. IF NOT EXISTS 前置短路：表已存在时不执行 SELECT，直接返回
                // 2. 物化行数上限：range()/generate_series() 等表函数可能生成海量数据，
                //    用 execute_stream 流式计数，超 100 万行直接中止（防内存炸弹）
                //    ——100 万行对应 ~8MB（int64），在安全和攻击之间取得平衡
                if let Some(query) = &ct.query {
                    let query_sql = query.to_string();

                    // 【前置短路】IF NOT EXISTS + 表已存在 → 直接 return，不执行 SELECT
                    if ct.if_not_exists {
                        if self.db.table_exists(&table_name) {
                            tracing::debug!(table = %table_name, "CTAS IF NOT EXISTS: table already exists, skipping");
                            return Ok(RouteResult::DataFusion(vec![]));
                        }
                    }

                    // 【已存在报错】无 IF NOT EXISTS 且表已存在 → Catalog Error
                    // （错误消息对齐 DuckDB SLT 正则：`.*Catalog Error.*already exists.*`）
                    if self.db.table_exists(&table_name) {
                        return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                            format!(
                                "Catalog Error: Table with name {} already exists!",
                                table_name
                            ),
                        )));
                    }

                    // 改用 sql_dataframe + execute_stream 流式计数，防 range() 炸弹
                    const MAX_MATERIALIZE_ROWS: usize = 1_000_000;
                    let df = self.ctx.sql_dataframe(&query_sql).await?;
                    // 逻辑计划 schema 仅作空结果回退（clone 出 DFSchema 副本，
                    // df 本体随后 move 进 execute_stream）
                    let logical_schema = df.schema().clone();
                    // P0-X2：物化前裁定需丢弃的输出列（必须在 df move 进
                    // execute_stream 之前取逻辑计划）。
                    let ctas_drop = self.ctas_columns_to_drop(df.logical_plan());
                    let stream = df.execute_stream().await?;
                    use futures::stream::StreamExt;

                    let mut batches = Vec::new();
                    let mut row_count = 0usize;
                    let mut stream = stream;
                    while let Some(batch_result) = stream.next().await {
                        let batch = batch_result?;
                        // P0-X2：受保护列在进入内存/落表前即裁掉（流内逐批投影）
                        let batch = project_out_columns(batch, &ctas_drop)?;
                        let batch_rows = batch.num_rows();
                        row_count += batch_rows;
                        if row_count > MAX_MATERIALIZE_ROWS {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!(
                                    "CTAS materialization aborted: row count {} exceeds limit {}",
                                    row_count, MAX_MATERIALIZE_ROWS
                                ),
                            )));
                        }
                        batches.push(batch);
                    }

                    // Schema 取自物理 batches 而非 DataFrame 逻辑计划（2026-09-13，
                    // topn nulls_small loop2 字典序根因）：DF 55 的 UNION 类型统一
                    // 在物理执行层完成——`df.schema()`（逻辑计划）对 `NULL ∪ Int64`
                    // 仍报 Null 类型（探针实证 PROBE-DF-LOGICAL i=Null），落到
                    // arrow_type_to_field_type 的 `_ => String` 兜底把 i 列字符串化
                    // → 排序字典序（0|1|10|11|12）。物理 batch 的 schema 是类型
                    // 统一后的（collect 实证 Int64）。空 batches 时回退逻辑 schema。
                    let schema = batches
                        .first()
                        .map(|b| b.schema())
                        .unwrap_or_else(|| logical_schema.clone().into());
                    fn arrow_type_to_field_type(dt: &datafusion::arrow::datatypes::DataType) -> Result<crate::entity::field::FieldType, RouterError> {
                        use crate::entity::field::FieldType;
                        use datafusion::arrow::datatypes::DataType as Adt;
                        Ok(match dt {
                            Adt::Int8 | Adt::Int16 | Adt::Int32 | Adt::Int64
                            | Adt::UInt8 | Adt::UInt16 | Adt::UInt32 | Adt::UInt64 => FieldType::I64,
                            Adt::Float32 | Adt::Float64 | Adt::Float16 => FieldType::F64,
                            Adt::Boolean => FieldType::Bool,
                            Adt::Utf8 | Adt::LargeUtf8 | Adt::Utf8View => FieldType::String,
                            // BATCH-49R：Binary 族 → Bytes（原落 String 兜底——
                            // CTAS 复制 BIT/VARBINARY 表时列型丢失，后续
                            // a+0 探针变 Utf8+Int64 错，type_bit 259/268/340
                            // 实锤；与 arrow_conv/schema.rs:115 的映射对齐）
                            Adt::Binary | Adt::LargeBinary | Adt::BinaryView
                            | Adt::FixedSizeBinary(_) => FieldType::Bytes,
                            Adt::Date32 => FieldType::Date,
                            Adt::Timestamp(_, _) => FieldType::Timestamp,
                            Adt::Decimal128(_, _) | Adt::Decimal256(_, _) => FieldType::Decimal { precision: 38, scale: 9 },
                            // Null 类型（SELECT NULL）与其他未识别类型兜底字符串
                            _ => FieldType::String,
                        })
                    }

                    let mut fields = Vec::new();
                    for f in schema.fields() {
                        if ctas_drop.contains(f.name()) {
                            // P0-X2：空 batches 回退路径的 schema 兜底——物理批已在
                            // 流循环裁过，这里挡住逻辑 schema 残留的受保护列。
                            continue;
                        }
                        let field_type = arrow_type_to_field_type(f.data_type())?;
                        fields.push(FieldDef {
                            name: f.name().clone(),
                            field_type,
                            nullable: f.is_nullable(),
                            ..Default::default()
                        });
                    }
                    let mut entity = EntityDef::default();
                    entity.table_name = table_name.clone();
                    entity.fields = fields;
                    self.db.create_table(entity)?;

                    // 数据灌入：请求侧 Arrow 载荷直灌（2026-09-15 协议二进制化，
                    // 替代 arrow-json NDJSON 中转）——RecordBatch 直接编 Arrow IPC
                    // → base64 填 `data_arrow`，BulkInsert 消费端解码。三重收益：
                    // ①跳过 JSON 对象树（NDJSON 序列化+parse 四层往返全删）；
                    // ②宽表不再触发 100k 节点门（base64 = 1 节点），原"按节点
                    // 预算切批"（90_000/n 行）退化为纯行数批；③类型经 Arrow schema
                    // 直达（Time/Decimal 保真，不丢 JSON 类型）。
                    // 分批仍按 10_000 行上限切（dispatch 侧行门不动），单批 Arrow
                    // IPC 编码体积由列数据密度决定（≈ JSON 的 1/3~1/10）。
                    if !batches.is_empty() {
                        use base64::Engine as _;
                        use datafusion::arrow::ipc::writer::StreamWriter;
                        const MAX_ROWS_PER_ARROW_BATCH: usize = 10_000;
                        // 预切：单个超过 10k 行的物理 batch 用 slice 零拷贝切开
                        //（read_parquet 等大源单 batch 可达数十万行，整批直发
                        // 会撞 dispatch 侧 10k 行门）。slice 只建 ArrayData 视图，
                        // 不复制列缓冲。
                        let mut sliced: Vec<datafusion::arrow::record_batch::RecordBatch> =
                            Vec::new();
                        for b in &batches {
                            let mut off = 0usize;
                            while off < b.num_rows() {
                                let take =
                                    (b.num_rows() - off).min(MAX_ROWS_PER_ARROW_BATCH);
                                sliced.push(b.slice(off, take));
                                off += take;
                            }
                        }
                        // slice::Iter 无 peek——需 Peekable 包装（分组循环依赖前瞻）
                        let mut batch_iter = sliced.iter().peekable();
                        while batch_iter.peek().is_some() {
                            // 收集至多 10k 行的连续 batch 组，整组一次 IPC 编码
                            let mut group: Vec<
                                &datafusion::arrow::record_batch::RecordBatch,
                            > = Vec::new();
                            let mut group_rows = 0usize;
                            while let Some(b) = batch_iter.peek() {
                                if group_rows + b.num_rows() <= MAX_ROWS_PER_ARROW_BATCH {
                                    group_rows += b.num_rows();
                                    group.push(*b);
                                    batch_iter.next();
                                } else {
                                    break;
                                }
                            }
                            let mut buf = Vec::new();
                            let first = group
                                .first()
                                .ok_or_else(|| {
                                    RouterError::Dsqp(crate::error::PksError::Internal(
                                        "CTAS arrow batch group is empty".into(),
                                    ))
                                })?
                                .schema();
                            let mut writer =
                                StreamWriter::try_new(&mut buf, first.as_ref()).map_err(
                                    |e| {
                                        RouterError::Dsqp(crate::error::PksError::Internal(
                                            format!("CTAS arrow stream init failed: {e}"),
                                        ))
                                    },
                                )?;
                            for b in &group {
                                writer.write(b).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::Internal(
                                        format!("CTAS arrow write failed: {e}"),
                                    ))
                                })?;
                            }
                            writer.finish().map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::Internal(
                                    format!("CTAS arrow finish failed: {e}"),
                                ))
                            })?;
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
                            let req = crate::protocol::DsqpRequest {
                                operation: crate::protocol::DsqpOperation::BulkInsert,
                                table: table_name.clone(),
                                data_arrow: Some(b64),
                                ..Default::default()
                            };
                            self.db.execute_async(req).await?;
                        }
                    }
                    // 写后失效 CTAS 目标表缓存（与列定义式建表口径一致）
                    self.apply_invalidation(Some(InvalidationScope::Tables(vec![table_name])));
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                let mut fields = Vec::new();
                // BATCH-31 双根因补丁（探针 diag_auto_increment SCHEMA 直查实锤）：
                // ①表级 `PRIMARY KEY (a)` 约束从未回填列位（router 不读
                //   ct.constraints）——t5 实测 a(pk=false)。预扫描表级约束，
                //   命中列置 primary_key+not null。
                // ②PksDialect（PG 系）把列级 AUTO_INCREMENT 当普通标识符**静默
                  // 吞掉**（大写标准形态 t7 实测 options 空）——AST 不可信时用
                //   原始 SQL 文本回查该列名后是否随 AUTO_INCREMENT 词。
                use std::collections::HashSet as B31Set;
                let mut table_pk_cols: B31Set<String> = B31Set::new();
                for constraint in &ct.constraints {
                    if let sqlparser::ast::TableConstraint::PrimaryKey(pk) = constraint {
                        for c in &pk.columns {
                            // IndexColumn.column: OrderByExpr——裸列形态取其 expr 文本
                            // （PK 列清单几乎全是裸 Ident；表达式列不做引号区分）
                            let raw = c.column.expr.to_string();
                            let norm = raw.trim_matches(|ch| ch == '`' || ch == '"');
                            if raw.starts_with('`') || raw.starts_with('"') {
                                table_pk_cols.insert(norm.to_string());
                            } else {
                                table_pk_cols.insert(norm.to_ascii_lowercase());
                            }
                        }
                    }
                }
                let sql_upper = sql.to_ascii_uppercase();
                for col in &ct.columns {
                    let field_type = match sql_data_type_to_field_type(&col.data_type) {
                        Ok(ft) => ft,
                        Err(e) => {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!("failed to parse type of column '{}': {e}", col.name),
                            )));
                        }
                    };
                    // 裸标识符折叠小写（对齐 DF enable_ident_normalization），
                    // 带引号保留原样——见 router_utils::normalize_ident 注释
                    let col_name = super::super::router_utils::normalize_ident(&col.name);
                    let mut nullable = true;
                    let mut primary_key = false;
                    // 表级 PRIMARY KEY (col) 回填（BATCH-31 根因①）
                    if table_pk_cols.contains(&col_name) {
                        primary_key = true;
                        nullable = false;
                    }
                    // DEFAULT 列默认值（2026-09-08 实锤修复：此前 ColumnOption::Default
                    // 被丢弃 → FieldDef.default 恒 None → INSERT 缺列时 DSQP 路径
                    // 插 Null（应填默认值）。test_default_not_null 语料 v=NULL/42 差异）
                    let mut default_value: Option<serde_json::Value> = None;
                    // BATCH-31：MySQL AUTO_INCREMENT 落 DialectSpecific(Vec<Token>)
                    let mut auto_increment = false;
                    for opt_def in &col.options {
                        use sqlparser::ast::ColumnOption;
                        match &opt_def.option {
                            ColumnOption::NotNull => nullable = false,
                            ColumnOption::Null => nullable = true,
                            ColumnOption::PrimaryKey(_) => {
                                primary_key = true;
                                nullable = false;
                            }
                            ColumnOption::Default(expr) => {
                                default_value = default_expr_to_json(expr);
                            }
                            ColumnOption::DialectSpecific(tokens) => {
                                if tokens.iter().any(|t| {
                                    t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                }) {
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                            _ => {}
                        }
                    }
                    // BATCH-31 根因②：PksDialect 吞掉列级 AUTO_INCREMENT 时
                    // （options 无 DialectSpecific 标记），文本回查兜底——
                    // `colname <type> ... AUTO_INCREMENT` 形态（词边界）。
                    if !auto_increment
                        && sql_upper.contains("AUTO_INCREMENT")
                    {
                        let col_up = col_name.to_ascii_uppercase();
                        if let Some(pos) = sql_upper.find(&col_up) {
                            let after = &sql_upper[pos + col_up.len()..];
                            if let Some(sep) = after.find("AUTO_INCREMENT") {
                                // 中间只允许类型/约束 token（无逗号/闭括号跨越）
                                let between = &after[..sep];
                                if !between.contains(',') && !between.contains(')') {
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                        }
                    }
                    fields.push(FieldDef {
                        name: col_name,
                        field_type,
                        primary_key,
                        nullable,
                        default: default_value,
                        auto_increment,
                        ..Default::default()
                    });
                }
                let mut entity = EntityDef::default();
                entity.table_name = table_name.clone();
                entity.fields = fields;
                // IF NOT EXISTS 短路：表已存在时不执行 CREATE，直接返回（BATCH-13 第七批）
                if ct.if_not_exists && self.db.table_exists(&entity.table_name) {
                    tracing::debug!(table = %entity.table_name, "CREATE TABLE IF NOT EXISTS: table already exists, skipping");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // create_table 会校验表名、注入 _pks_uid、持久化
                self.db.create_table(entity)?;
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // 其余 DDL（CREATE INDEX / DROP 非表对象 / TRUNCATE）→ DataFusion 处理
            match stmt {
                Statement::CreateIndex { .. }
                | Statement::Drop { .. }
                | Statement::Truncate { .. } => {
                    // 注释撒谎清扫（2026-09-09）：DDL 是写语句，不得入执行缓存——
                    // 原实现无条件 put_execution，TTL 内第二次同文 CREATE INDEX
                    // 直接缓存命中跳过执行（索引实际未创建）；且 write_invalidation
                    // 不覆盖 CreateIndex，条目永不失效。DROP/TRUNCATE 此前靠
                    // invalidate_all 侥幸缓解，现统一不缓存（DDL 重放结果无意义）。
                    return self
                        .ctx
                        .sql(sql)
                        .await
                        .map(RouteResult::DataFusion)
                        .map_err(RouterError::DataFusion);
                }
                _ => {}
            }
        }

        // 🎯 外部表路由决策（双路径数据接入核心）——详见 route_foreign_federated
        if let Some(r) = self.route_foreign_federated(sql, stmt).await? {
            return Ok(r);
        }

        // PITR 时间旅行拦截——详见 route_pitr
        if let Some(r) = self.route_pitr(stmt).await? {
            return Ok(r);
        }

        // 简单查询 → 尝试 DSQP 转译
        if let Some(stmt) = stmt {
            if !is_complex_statement(stmt) {
                // 无列清单 INSERT 需要 schema 列序对位 VALUES（🔴 静默丢数据修复）。
                let schema_lookup = |table: &str| -> Option<Vec<String>> {
                    self.db
                        .entity_graph_handle()
                        .get(table)
                        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                };
                if let Ok(req) = crate::sql_compat::translator::translate_statement_to_dsqp_with_schema(
                    stmt.clone(),
                    &schema_lookup,
                ) {
                    // 工作项1：成本感知仲裁。命中 PK/indexed 等值或小表 → DSQP 直译；
                    // 大表无索引全扫 → 不走 DSQP，落到下方 DataFusion（避免潜在负优化）。
                    if self.should_route_to_dsqp(&req) {
                        let resp = self.db.execute_async(req).await?;
                        return Ok(RouteResult::Dsqp(resp));
                    }
                }
            }
        }
        // 复杂查询 / 转译失败 / 解析失败 → DataFusion
        let tables = stmt.map(statement_table_names).unwrap_or_default();
        let batches = self.ctx.sql(sql).await?;
        // P2x 修复（写结果被缓存 → 同文写静默 no-op）：兜底执行不区分读写——
        // 转译失败的 INSERT/UPDATE/DELETE（如 INSERT ... SELECT）真执行后其结果
        // 也被 put_execution，且 statement_table_names 对写语句返回空 Vec（条目
        // 无表键）→ 写失效摸不到它，TTL 内重复执行同文写语句缓存命中直接返回
        // 旧 rows_affected——第二次写根本没发生。只缓存查询，写语句不入执行缓存。
        let is_query = stmt.is_some_and(|s| matches!(s, sqlparser::ast::Statement::Query(_)));
        if is_query {
            self.cache
                .put_execution(sql, Arc::new(batches.clone()), &tables);
        } else {
            // Phase 3c ②（plan55）：DF 通道 DML（provider 直写 storage）不经
            // DSQP dispatch 的写后失效——executor 侧 cache_manager/generation
            // 不感知 → 写前预热的同文 SELECT 命中陈旧缓存回放旧值（storage 已
            // 新、DSQP 读旧的双源不一致）。表名取 write_invalidation_for_stmt
            // 口径（statement_table_names 对写语句恒空）。
            if let Some(super::super::router_utils::InvalidationScope::Tables(ts)) =
                stmt.and_then(write_invalidation_for_stmt)
            {
                for t in &ts {
                    self.db.executor.invalidate_table_external(t);
                }
            }
        }
        Ok(RouteResult::DataFusion(batches))
    }

    /// 外部表路由决策（双路径数据接入核心）。
    ///
    /// 未本地化外部表 → DataFusion 联邦查询路径；已本地化或纯本地表 → 返回 None 继续 DSQP 转译。
    async fn route_foreign_federated(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<Option<RouteResult>, RouterError> {
        // 🎯 外部表路由决策（双路径数据接入核心，plans/2.dashboard数据导入导出.md Phase 1-3）
        // - 未本地化外部表 → DataFusion 联邦查询路径（委托外部 provider 查询）
        // - 已本地化外部表 / 纯本地表 → 继续尝试 DSQP 转译（已本地化外部表的
        //   ForeignTableProvider.swap_to_local() 已把内部 provider 切换为 PksTableProvider）
        if let Some(stmt) = stmt {
            let tables = statement_table_names(stmt);
            let has_unlocalized_external = tables.iter().any(|t| {
                self.ctx
                    .get_foreign_table_meta(t)
                    .map(|meta_handle| {
                        let localized = meta_handle.read().map(|m| m.localized).unwrap_or(false);
                        !localized
                    })
                    .unwrap_or(false)
            });
        
            if has_unlocalized_external {
                tracing::info!(
                    tables = ?tables,
                    "查询涉及未本地化的外部表，走 DataFusion 联邦查询路径"
                );
                let batches = self.ctx.sql(sql).await?;
                self.cache
                    .put_execution(sql, Arc::new(batches.clone()), &tables);
        
                // 路径B：透明查询外部表（DataFusion 联邦查询），
                // 并记录 last_query_at；前端可通过 /api/foreign/localize 手动触发全量本地化。
                if let Some(first) = tables.first() {
                    if let Some(meta_handle) = self.ctx.get_foreign_table_meta(first) {
                        // 先在内存更新 last_query_at，再克隆出 meta 落盘
                        // （落盘到 __foreign_tables，避免重启丢失）
                        let to_persist: Option<ForeignTableMeta> = {
                            if let Ok(mut meta) = meta_handle.write() {
                                meta.last_query_at = Some(chrono::Utc::now().to_rfc3339());
                                Some(meta.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(meta) = to_persist {
                            if let Err(e) =
                                crate::datafusion::persist_foreign_table_meta(&self.db, &meta)
                            {
                                tracing::warn!(
                                    table = %first,
                                    error = %e,
                                    "落盘 last_query_at 失败（内存已更新，重启会丢失）"
                                );
                            }
                        }
                    }
                }
        
                // 🎯 P2：联邦查询自动按需本地化
                //
                // 查询未本地化外部表后，在后台异步触发 CopyEngine 按查询条件
                // 复制命中数据到 PKS。不阻塞当前查询响应。
                //
                // 设计要点：
                // - 仅对单表 SELECT 的 WHERE 条件触发（多表 JOIN 条件无法映射）
                // - 使用 tokio::spawn detach 到后台，不 await
                // - CopyEngine 内部幂等：已复制的行不会重复（Upsert 模式）
                self.spawn_background_localization(&tables, sql);
        
                return Ok(Some(RouteResult::DataFusion(batches)));
            }
        }

        Ok(None)
    }

    /// PITR 时间旅行拦截（FOR SYSTEM_TIME AS OF）。
    async fn route_pitr(
        &self,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<Option<RouteResult>, RouterError> {
        // PITR 时间旅行（FOR SYSTEM_TIME AS OF）：sqlparser（PksDialect）把该子句解析进
        // `TableFactor::Table.version`。DataFusion 54 的 TableProvider 不消费 version 字段，
        // 所以在进入 DataFusion 之前拦截：从 AST 提取 version → 注入 DsqpRequest.as_of
        // → executor 检测 as_of 走 pitr_scan_as_of 回放分支。
        if let Some(stmt) = stmt {
            if let Some((table, lsn)) = extract_pitr_version(stmt) {
                // 复用 translator 转译 WHERE 等其余部分，再覆盖 table + as_of
                // P2x 修复（吞错回退全表扫描）：原实现转译失败（JOIN/表达式
                // ORDER BY 等必 Err）时 unwrap_or_else 回退成**无 fields 无 filters
                // 的裸 Select**——COUNT(*) FOR SYSTEM_TIME 等复杂查询静默返回该
                // LSN 整表所有行。改为显式报错拒绝。
                let mut req =
                    crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                        .map_err(|e| {
                            datafusion::error::DataFusionError::Execution(format!(
                                "PITR (FOR SYSTEM_TIME AS OF) statement could not be translated; refusing to fall back to a full-table scan: {e}"
                            ))
                        })?;
                req.table = table;
                req.as_of = Some(lsn);
                let resp = self.db.execute_async(req).await?;
                return Ok(Some(RouteResult::Dsqp(resp)));
            }
        }

        Ok(None)
    }
}

/// P0-X2：从逻辑计划顶层（或其单输入链上的首个）Projection 抽取
/// `输出列 -> (源表限定符, 源列)`。
///
/// - `Expr::Column` / `Expr::Alias(Column)` → 取列自身的 relation/name；
/// - 表达式列（函数、算术等）→ 源列回退为输出列名（按名保守判定）；
/// - 顶层非投影 → 沿**单输入**链向下探（LIMIT/SubqueryAlias/Sort 包装），最多 4 层，
///   仍无则返回空映射（调用方对全部输出列走按列名保守判定）。
fn ctas_projection_map(
    plan: &datafusion::logical_expr::LogicalPlan,
) -> std::collections::HashMap<String, (Option<String>, String)> {
    use datafusion::logical_expr::{Expr, LogicalPlan};
    let mut cur = plan;
    for _ in 0..4 {
        if let LogicalPlan::Projection(p) = cur {
            let mut map = std::collections::HashMap::new();
            for (i, expr) in p.expr.iter().enumerate() {
                let Some(out_field) = p.schema.fields().get(i) else {
                    break;
                };
                let out = out_field.name().clone();
                let (rel, src_col) = match expr {
                    Expr::Column(c) => (
                        c.relation.as_ref().map(|r| r.table().to_string()),
                        Some(c.name.clone()),
                    ),
                    Expr::Alias(a) => match a.expr.as_ref() {
                        Expr::Column(c) => (
                            c.relation.as_ref().map(|r| r.table().to_string()),
                            Some(c.name.clone()),
                        ),
                        _ => (None, None),
                    },
                    _ => (None, None),
                };
                let src = src_col.unwrap_or_else(|| out.clone());
                map.insert(out, (rel, src));
            }
            return map;
        }
        if cur.inputs().len() != 1 {
            break;
        }
        cur = cur.inputs()[0];
    }
    std::collections::HashMap::new()
}

/// P0-X2：从 RecordBatch 移除需丢弃的输出列（保序投影）。无命中原样返回。
///
/// 投影失败必须报错（fail-closed）：静默回退为保留原 batch 会把受保护列
/// 泄漏进新表——宁可 CTAS 失败，不可越权物化。
fn project_out_columns(
    batch: RecordBatch,
    drop: &std::collections::HashSet<String>,
) -> Result<RecordBatch, RouterError> {
    if drop.is_empty() {
        return Ok(batch);
    }
    let schema = batch.schema();
    let keep: Vec<usize> = schema
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, f)| !drop.contains(f.name()))
        .map(|(i, _)| i)
        .collect();
    if keep.len() == schema.fields().len() {
        return Ok(batch);
    }
    batch.project(&keep).map_err(|e| {
        RouterError::Dsqp(crate::error::PksError::Internal(format!(
            "CTAS column-security projection failed: {e}"
        )))
    })
}
