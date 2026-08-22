//! `PksTableProvider` — 把 PKS 存储适配成 DataFusion 数据源。
//!
//! 实现 [`TableProvider`]，**读 + 写**消费 `StorageBackend`（通过 `PksDb::storage()` 访问器），
//! 不修改任何存储/执行核心。schema 取自 `EntityDef`；scan 全量行后交给 DataFusion 做投影/过滤/聚合。
//! `insert_into` / `update` / `delete_from` / `truncate` 把 DataFusion DML 落到 PKS 后端，
//! 让 `INSERT INTO t SELECT ...` 等"DSQP 转译不了的复杂写"也能工作（DataFusion 算 SELECT，
//! 本 provider 收 RecordBatch → 转 PKS 行 → storage.insert_many）。

use crate::datafusion::arrow_conv::{
    columnar_chunk_into_record_batch, entity_to_arrow_schema, fields_to_schema,
    record_batches_to_pk_rows, rows_to_record_batch,
};
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::StorageBackend;
use async_trait::async_trait;
use datafusion::arrow::array::UInt64Array;
use datafusion::arrow::datatypes::{Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::datasource::MemTable;
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::{Expr, Operator, TableProviderFilterPushDown, TableType};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

/// PKS 表的 DataFusion 数据源。
///
/// - `storage`：来自 `PksDb::storage()` 的只读后端引用。
/// - `table`：表名。
/// - `entity`：表结构定义（决定 Arrow schema）。
/// - `visible_fields`：`entity.fields` 剔除 hidden 列后的子集（见 new）。
pub struct PksTableProvider {
    storage: Arc<dyn StorageBackend>,
    table: String,
    entity: Arc<EntityDef>,
    /// hidden 列（`FieldDef.hidden`，含归属列 `_pks_owner`）对 DataFusion 不可见：
    /// schema/投影/`SELECT *` 全部基于此列表。**DataFusion 的 projection 索引
    /// 针对 schema()（即 visible_fields），不能直接映射回 entity.fields**
    /// （索引会错位）。owner 过滤在 scan 内部以存储层 filter 形式注入，
    /// 不经过 Arrow schema（无法用 Expr 表达不存在的列）。
    visible_fields: Vec<FieldDef>,
}

// StorageBackend 未要求 Debug，故不能 #[derive(Debug)]；TableProvider 需要 Debug，手写一个。
impl std::fmt::Debug for PksTableProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PksTableProvider")
            .field("table", &self.table)
            .field("entity", &self.entity.table_name)
            .finish()
    }
}

impl PksTableProvider {
    pub fn new(
        storage: Arc<dyn StorageBackend>,
        table: impl Into<String>,
        entity: Arc<EntityDef>,
    ) -> Self {
        Self {
            visible_fields: entity.fields.iter().filter(|f| !f.hidden).cloned().collect(),
            storage,
            table: table.into(),
            entity,
        }
    }
}

#[async_trait]
impl TableProvider for PksTableProvider {
    fn schema(&self) -> SchemaRef {
        fields_to_schema(&self.visible_fields)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    async fn scan(
        &self,
        state: &dyn Session,
        projection: Option<&Vec<usize>>,
        filters: &[Expr],
        limit: Option<usize>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // 投影子集（仅 Some 非空才下推；None/Some([]) 交 MemTable）。
        // 索引针对 schema()（= visible_fields），映射必须用 visible_fields。
        let projected: Option<Vec<FieldDef>> = projection.and_then(|idx| {
            if idx.is_empty() {
                return None;
            }
            let f: Vec<FieldDef> = idx
                .iter()
                .filter_map(|&i| self.visible_fields.get(i).cloned())
                .collect();
            // 所有索引必须命中，否则放弃下推、回退保安全
            if f.len() == idx.len() { Some(f) } else { None }
        });

        // filter 下推（#1）：仅 $eq 点查下推存储层（命中行少，行路径开销小）。
        // 范围谓词不再下推：低选择性范围（如 l_quantity < 24 命中 90%+）会把
        // 全表行化后再转 Arrow——改为列直出 + DataFusion FilterExec 向量化过滤。
        let mut eq_filters = build_eq_filters(filters);

        // 行级归属过滤（读侧自动注入）：在存储层 filter 里追加
        // `_pks_owner ∈ 当前身份组`（$in 形态，parse_filter 消费；单元素组 =
        // 等值语义。hidden 列不在 Arrow schema，用户无法用 Expr 表达——内部
        // 注入是唯一通道，也是安全通道）。strict 档无归属列表 / 受保护表无
        // principal → fail-closed 拒绝。超管/内部表/off 档跳过。
        match crate::auth::owner_read_decision(
            &self.table,
            crate::auth::has_owner_field(&self.entity.fields),
            crate::auth::current_principal().as_ref(),
        ) {
            crate::auth::OwnerReadDecision::Inject(group) => {
                // 值形态是 {"$in": [...]} 对象而非纯等值字面量——不走
                // build_eq_filters 的值槽，直接组键值对（scan_filtered →
                // parse_filter 按对象操作符解析 $in）。
                eq_filters.insert(
                    crate::auth::OWNER_FIELD.into(),
                    serde_json::json!({ "$in": group }),
                );
            }
            crate::auth::OwnerReadDecision::DenyAll => {
                return Err(DataFusionError::Execution(format!(
                    "表 '{}'：{}",
                    self.table,
                    crate::auth::DENY_OR_MISSING
                )));
            }
            crate::auth::OwnerReadDecision::Skip => {}
        }

        // 目标列 FieldDef：投影子集或全字段（决定输出 schema 与列直出的投影）。
        let (target_fields, schema, mem_projection): (
            &[FieldDef],
            SchemaRef,
            Option<&Vec<usize>>,
        ) = match &projected {
            Some(fields) => (fields.as_slice(), fields_to_schema(fields), None),
            None => (self.visible_fields.as_slice(), self.schema(), projection),
        };

        if !eq_filters.is_empty() {
            // 等值点查路径：行语义接口（scan_filtered），Aeris+SIMD 剪枝、命中行少。
            // 下推的谓词已声明 Exact，DataFusion 不再重复过滤 → MemTable 不传 filter。
            let rows = self
                .storage
                .scan_filtered(&self.table, &eq_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
                })?;
            let batch = rows_to_record_batch(&rows, target_fields).map_err(|e| {
                DataFusionError::External(format!("Arrow conversion failed: {e}").into())
            })?;
            let mem_table = MemTable::try_new(schema, vec![vec![batch]])?;
            return mem_table.scan(state, mem_projection, &[], limit).await;
        }

        // P0 列直出路径（无谓词下推的投影/全表扫描）：scan_columns 直接产出列块
        // （pax 列存零行组装），每 chunk 一个 RecordBatch 分区——大表不再单 batch
        // 全量物化（OOM 上限解除 + DataFusion 分区并行解锁）。
        let field_names: Vec<String> = target_fields.iter().map(|f| f.name.clone()).collect();
        let chunks = self
            .storage
            .scan_columns(&self.table, &field_names)
            .map_err(|e| {
                DataFusionError::External(format!("PKS scan_columns failed: {e}").into())
            })?;
        let mut batches = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            if chunk.num_rows() == 0 {
                continue;
            }
            // plan27：消费型零拷贝转换（Buffer::from_vec 移交，chunk 转换后即弃）
            let batch = columnar_chunk_into_record_batch(chunk, target_fields).map_err(|e| {
                DataFusionError::External(format!("Arrow conversion failed: {e}").into())
            })?;
            batches.push(batch);
        }
        if batches.is_empty() {
            // 空表：0 行 batch 维持 schema（DataFusion 空分区语义）
            batches.push(RecordBatch::new_empty(Arc::clone(&schema)));
        }
        // MemTable 每 partition 一个 batch 向 → 分区级并行
        let mem_table = MemTable::try_new(schema, vec![batches])?;
        mem_table.scan(state, mem_projection, &[], limit).await
    }

    /// 声明哪些 filter 可在 scan 期间由本 provider 应用。
    ///
    /// `列 op 字面量`（=,!=,<,<=,>,>=）返回 Exact —— 但**仅当该列在所有可下推 filter 中只出现一次**。
    /// 因为 DSQP 过滤格式 `{col: {"$op": v}}` 一列只能表达一个算子；同列多算子（如 BETWEEN 展开成
    /// `age>=26 AND age<=35`、或 NOT IN 展开成多个 `<>`）合并后存储层只读首个算子 → 丢条件 → 错误。
    /// 故同列多 filter 一律 Unsupported，交 DataFusion 兜底（正确）。其它形式（字面量在左、列 op 列、函数）同样 Unsupported。
    fn supports_filters_pushdown(
        &self,
        filters: &[&Expr],
    ) -> Result<Vec<TableProviderFilterPushDown>> {
        let parsed: Vec<Option<(String, String, serde_json::Value)>> =
            filters.iter().map(|f| try_push_filter(f)).collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (c, _, _) in parsed.iter().flatten() {
            *counts.entry(c.as_str()).or_default() += 1;
        }
        Ok(parsed
            .iter()
            .map(|p| {
                let Some((col, op, _)) = p else {
                    return TableProviderFilterPushDown::Unsupported;
                };
                // 同列多 op → Unsupported（DSQP 格式一列只能一个算子）。
                if counts.get(col.as_str()) != Some(&1) {
                    return TableProviderFilterPushDown::Unsupported;
                }
                // 仅 $eq 点查声明 Exact——与 scan() 的 build_eq_filters 严格一致
                // （Exact = provider 保证过滤生效；两处集合不一致 = 丢过滤器）。
                // 范围算子一律 Unsupported：交 DataFusion FilterExec 向量化过滤，
                // 配合列直出路径；也避免字符串范围在存储层降级 Eq(Null) → 0 行。
                if op == "$eq" {
                    TableProviderFilterPushDown::Exact
                } else {
                    TableProviderFilterPushDown::Unsupported
                }
            })
            .collect())
    }

    /// Phase 4：向 DataFusion 提供精确行数（`storage.count`），让 CBO 优化器选择更好的计划
    /// （如 broadcast vs hash join）。列级统计留空（Absent）。
    ///
    /// **归属遮蔽（B6）**：受归属过滤约束的表（决策 ≠ Skip）不返回全表行数——
    /// 否则跨 owner 的行数变化经 EXPLAIN/计划形态间接外泄（计数侧信道）。
    fn statistics(&self) -> Option<Statistics> {
        use datafusion::common::stats::Precision;
        let constrained = crate::auth::owner_read_decision(
            &self.table,
            crate::auth::has_owner_field(&self.entity.fields),
            crate::auth::current_principal().as_ref(),
        ) != crate::auth::OwnerReadDecision::Skip;
        let num_rows = if constrained {
            Precision::Absent
        } else {
            self.storage
                .count(&self.table)
                .map(|n| Precision::Exact(n as usize))
                .unwrap_or(Precision::Absent)
        };
        let mut stats = Statistics::new_unknown(self.schema().as_ref());
        stats.num_rows = num_rows;
        Some(stats)
    }

    /// DML 写入：把 DataFusion 算好的 RecordBatch 落到 PKS 后端。
    ///
    /// DataFusion 已把复杂 SQL（`INSERT INTO t SELECT ... FROM JOIN`）的 SELECT 部分算完，
    /// 传进来的 `input` plan 执行后产出"要插入的行"。本方法：
    /// 1. 执行 input plan 收集 RecordBatch（复杂度在此消化，不再有 SQL 层逻辑）
    /// 2. 按 `entity.primary_key()` 把 batch 转成 `(i64 主键, HashMap 行)`
    /// 3. 调 `storage.insert_many`（PKS 现有写路径，与 DSQP/CopyEngine 同一条）
    /// 4. 返回单行 UInt64 "count" plan（DataFusion 契约要求）
    ///
    /// **InsertOp 处理**：Append/Replace 都走 insert_many（PKS upsert 语义天然覆盖 Replace）；
    /// Overwrite 当前按"清空再插"语义实现（先 storage.delete_all 再 insert）。
    async fn insert_into(
        &self,
        state: &dyn Session,
        input: Arc<dyn ExecutionPlan>,
        insert_op: InsertOp,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // 1. 执行 input plan 收集 batch
        let batches = collect_batches(input, state).await?;

        // 2. 取主键字段名（PKS schema 决定，非来自 batch）
        let pk_name = self
            .entity
            .primary_key()
            .map(|f| f.name.clone())
            .ok_or_else(|| {
                DataFusionError::Execution(format!(
                    "表 {} 无主键字段定义，无法执行 INSERT（PKS 要求 i64 主键）",
                    self.table
                ))
            })?;

        // 3. batch → (i64 主键, HashMap 行)
        let mut rows = record_batches_to_pk_rows(&batches, &pk_name)
            .map_err(|e| DataFusionError::External(e.into()))?;
        let count = rows.len() as u64;

        // 4. Overwrite 语义：先清空（PKS 无 truncate-by-key，用 scan+delete 兜底）
        // 不可变表保护（第二层防御）：__audit_log 等表禁止 Overwrite（会先 truncate）。
        if matches!(insert_op, InsertOp::Overwrite) {
            if crate::protocol::system_tables::is_immutable_table(&self.table) {
                return Err(DataFusionError::External(
                    format!(
                        "表 '{}' 为不可变系统表，禁止 INSERT OVERWRITE（会触发清空）",
                        self.table
                    )
                    .into(),
                ));
            }
            self.truncate_table()?;
        }

        // 5. 归属盖章（B3）：DataFusion DML 通道不经过 executor 盖章层，此处是
        // INSERT INTO ... SELECT 产出行的唯一盖章点。剥离客户端（SELECT 列表里
        // 带出他人归属列）的值后盖当前主体章；超管显式值 = 代写保留。
        // 无归属列 / 内部表 → 跳过（与 DSQP 路径同语义）。
        if crate::auth::has_owner_field(&self.entity.fields)
            && !crate::auth::is_internal_table(&self.table)
        {
            let principal = crate::auth::current_principal();
            match &principal {
                Some(p) => {
                    crate::auth::stamp_insert_rows(&mut rows, p).map_err(|e| {
                        DataFusionError::External(format!("归属盖章失败: {e}").into())
                    })?;
                }
                None => {
                    // 过滤模式下的受保护表无 principal = fail-closed（无章行在
                    // owner/strict 档连写入者自己都不可见，静默落库 = 自我 DoS）。
                    if crate::auth::rls_mode() != crate::auth::RlsMode::Off {
                        return Err(DataFusionError::Execution(format!(
                            "表 '{}'：写入需要已认证主体（{}）",
                            self.table,
                            crate::auth::DENY_OR_MISSING
                        )));
                    }
                }
            }
        }

        // 5. 写入（复用 CopyEngine 同款 storage.insert_many 路径）
        if !rows.is_empty() {
            self.storage.insert_many(&self.table, &rows).map_err(|e| {
                DataFusionError::External(format!("PKS insert_many 失败: {e}").into())
            })?;
        }

        // 6. 返回单行 count plan
        Ok(count_plan(state, count).await?)
    }

    /// DML 删除：filters 是 DataFusion 解析的 WHERE 条件。
    ///
    /// 当前简化实现：把 filters 下推成 DSQP 过滤格式，扫描匹配行，逐行 delete。
    /// （PKS storage 的 delete 接收主键，不接收条件，故需先 scan 取主键。）
    ///
    /// **归属过滤（B1/B2）**：scan 前把 `_pks_owner = 当前主体` 并入 push_filters
    /// ——普通用户的 `DELETE FROM t`（无 WHERE）只删自己的行，绝不升级为 truncate；
    /// 带枚举性 WHERE（如 `WHERE 1=1`）也只能枚举到自己 scope 内的行。
    async fn delete_from(
        &self,
        state: &dyn Session,
        filters: Vec<Expr>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // 不可变表保护（第二层防御）
        if crate::protocol::system_tables::is_immutable_table(&self.table) {
            return Err(DataFusionError::External(
                format!("表 '{}' 为不可变系统表，禁止 DELETE", self.table).into(),
            ));
        }
        let mut push_filters = build_push_filters(&filters, &self.entity.fields);
        // 归属条件并入（含无 WHERE 场景：注入 owner 后 push_filters 非空，
        // 走 scan_filtered 而非 truncate 快捷路径——B1 修复核心）。
        if let Err(e) = crate::auth::apply_owner_read_filter(
            &mut push_filters,
            &self.table,
            crate::auth::has_owner_field(&self.entity.fields),
        ) {
            return Err(DataFusionError::Execution(format!("{e}")));
        }
        let rows = if !push_filters.is_empty() {
            self.storage
                .scan_filtered(&self.table, &push_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered 失败: {e}").into())
                })?
        } else {
            // 无 filter 且无归属注入（off 档 / 超管 / 内部表）= DELETE FROM t（全删）
            self.truncate_table()?;
            return Ok(count_plan(state, 0).await?); // 行数未知，返回 0（语义上 truncate 不计行数）
        };

        // 🟡-17c.2 修复：原先失败行用 `is_ok()` 静默跳过，返回 deleted 低于实际，
        // 调用方无感知。现累计失败数并 warn，让操作者能发现部分删除失败。
        let mut deleted: u64 = 0;
        let mut failed: u64 = 0;
        for row in &rows {
            // Row 结构自带 key: i64（主键），无需从 values 提取
            match self.storage.delete(&self.table, row.key) {
                Ok(()) => deleted += 1,
                Err(e) => {
                    failed += 1;
                    tracing::warn!(
                        table = %self.table,
                        key = row.key,
                        error = %e,
                        "delete_from: 单行删除失败（已跳过，继续处理剩余行）"
                    );
                }
            }
        }
        if failed > 0 {
            tracing::error!(
                table = %self.table,
                deleted,
                failed,
                "delete_from: {} 行删除失败（部分成功）",
                failed
            );
        }
        Ok(count_plan(state, deleted).await?)
    }

    /// DML 更新：DataFusion 已把 SET + WHERE 解析成 (列, 新值表达式) + filters。
    ///
    /// 当前简化实现：scan 匹配行 → 按 assignments 改值 → 用 storage.update 重写。
    /// assignments 的 Expr 求值复杂（可能含子查询），首版仅支持字面量赋值（`SET col = 123`）。
    async fn update(
        &self,
        state: &dyn Session,
        assignments: Vec<(String, Expr)>,
        filters: Vec<Expr>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // 不可变表保护（第二层防御）
        if crate::protocol::system_tables::is_immutable_table(&self.table) {
            return Err(DataFusionError::External(
                format!("表 '{}' 为不可变系统表，禁止 UPDATE", self.table).into(),
            ));
        }
        // assignments → HashMap<列, 新值>（仅字面量）
        let mut updates: HashMap<String, serde_json::Value> = HashMap::new();
        for (col, expr) in &assignments {
            if let Some(v) = expr_to_json_value(expr) {
                updates.insert(col.clone(), v);
            } else {
                return Err(DataFusionError::NotImplemented(format!(
                    "UPDATE SET {col} = {expr:?}：仅支持字面量赋值（数字/字符串/布尔/NULL）"
                )));
            }
        }
        // 归属列不可 SET（B7）：UPDATE 永不改归属（整行重写以原行 owner 为准，
        // 下面"以 existing 为基础合并"天然保留原归属，此处剥离防显式 SET 走私）。
        crate::auth::strip_owner_from_update(&mut updates);

        // scan 匹配行 + 归属过滤（B2：枚举性 WHERE 只能枚举到自己 scope 内的行）
        let mut push_filters = build_push_filters(&filters, &self.entity.fields);
        if let Err(e) = crate::auth::apply_owner_read_filter(
            &mut push_filters,
            &self.table,
            crate::auth::has_owner_field(&self.entity.fields),
        ) {
            return Err(DataFusionError::Execution(format!("{e}")));
        }
        let rows = if !push_filters.is_empty() {
            self.storage
                .scan_filtered(&self.table, &push_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered 失败: {e}").into())
                })?
        } else {
            self.storage
                .scan(&self.table)
                .map_err(|e| DataFusionError::External(format!("PKS scan 失败: {e}").into()))?
        };

        let mut updated: u64 = 0;
        for row in &rows {
            // Row.key 是 i64 主键；storage.update 签名是 (table, key, HashMap<字段,Value>)
            // 先取原行 → 合并 updates → 整行重写
            if let Ok(Some(existing)) = self.storage.get(&self.table, row.key) {
                // existing 是 Arc<Row>，以原行为基础应用 updates 覆盖
                let mut new_values: HashMap<String, serde_json::Value> = HashMap::new();
                for (i, fname) in existing.field_names.iter().enumerate() {
                    if let Some(cv) = existing.values.get(i) {
                        new_values.insert(
                            fname.clone(),
                            compact_value_to_json(cv).unwrap_or(serde_json::Value::Null),
                        );
                    }
                }
                // 覆盖被 SET 的字段
                for (k, v) in &updates {
                    new_values.insert(k.clone(), v.clone());
                }
                self.storage
                    .update(&self.table, row.key, new_values)
                    .map_err(|e| {
                        DataFusionError::External(format!("PKS update 失败: {e}").into())
                    })?;
                updated += 1;
            }
        }
        Ok(count_plan(state, updated).await?)
    }

    /// TRUNCATE：清空全表。
    ///
    /// **B1 第二道防线**：受归属保护的表（有归属列且非 off 档）TRUNCATE 仅超管
    /// 可执行——truncate 是表级 bulk 语义，逐行闸门结构上无法表达，必须在入口拦。
    async fn truncate(&self, state: &dyn Session) -> Result<Arc<dyn ExecutionPlan>> {
        // 不可变表保护（第二层防御）
        if crate::protocol::system_tables::is_immutable_table(&self.table) {
            return Err(DataFusionError::External(
                format!("表 '{}' 为不可变系统表，禁止 TRUNCATE", self.table).into(),
            ));
        }
        if crate::auth::rls_mode() != crate::auth::RlsMode::Off
            && crate::auth::has_owner_field(&self.entity.fields)
            && !crate::auth::current_principal().is_some_and(|p| p.is_super_admin())
        {
            return Err(DataFusionError::Execution(format!(
                "表 '{}'：{}（TRUNCATE 需要管理员）",
                self.table,
                crate::auth::DENY_OR_MISSING
            )));
        }
        let count = self.storage.count(&self.table).unwrap_or(0) as u64;
        self.truncate_table()?;
        Ok(count_plan(state, count).await?)
    }
}

impl PksTableProvider {
    /// 清空整表（scan 全部主键 → 逐行 delete）。
    /// PKS storage 无原子 truncate，用此兜底（小表可接受；大表建议用 DROP+CREATE）。
    ///
    /// **B1 防线收敛点**：所有"全表清空"语义（TRUNCATE / 无 WHERE DELETE /
    /// INSERT OVERWRITE）都汇聚到此。受归属保护的表非超管调用 = 拒绝
    /// （正常路径已在各入口被 owner 过滤转为 scope 内删除，这里兜住漏网调用）。
    fn truncate_table(&self) -> Result<()> {
        if crate::auth::rls_mode() != crate::auth::RlsMode::Off
            && crate::auth::has_owner_field(&self.entity.fields)
            && !crate::auth::current_principal().is_some_and(|p| p.is_super_admin())
        {
            return Err(DataFusionError::Execution(format!(
                "表 '{}'：{}（全表清空需要管理员）",
                self.table,
                crate::auth::DENY_OR_MISSING
            )));
        }
        let rows = self
            .storage
            .scan(&self.table)
            .map_err(|e| DataFusionError::External(format!("PKS scan 失败: {e}").into()))?;
        // 🟠-17c.1 修复：原先 `let _ = delete(...)` 静默忽略每行失败——truncate 不完整
        // 但返回 Ok(())。现累计失败数并 error log，让操作者发现部分删除失败。
        let mut failed: u64 = 0;
        for row in &rows {
            // Row.key 自带 i64 主键
            match self.storage.delete(&self.table, row.key) {
                Ok(()) => {}
                Err(e) => {
                    failed += 1;
                    tracing::warn!(
                        table = %self.table,
                        key = row.key,
                        error = %e,
                        "truncate_table: 单行删除失败（已跳过，继续处理剩余行）"
                    );
                }
            }
        }
        if failed > 0 {
            tracing::error!(
                table = %self.table,
                total = rows.len(),
                failed,
                "truncate_table: {} 行删除失败（truncate 不完整）",
                failed
            );
        }
        Ok(())
    }
}

// ===== DML 辅助函数（模块私有）=====

/// 执行一个 ExecutionPlan，收集所有 RecordBatch。
async fn collect_batches(
    plan: Arc<dyn ExecutionPlan>,
    state: &dyn Session,
) -> Result<Vec<RecordBatch>> {
    // DataFusion 54: collect(plan: Arc<dyn ExecutionPlan>, context: Arc<TaskContext>) -> Vec<RecordBatch>
    datafusion::physical_plan::collect(plan, state.task_ctx()).await
}

/// 构造一个返回单行 UInt64 "count" 的 ExecutionPlan（DML 返回契约）。
///
/// 用 MemTable 包装一个只含 count 单行的 batch，取它的 scan plan 作为返回值。
/// async 因为 MemTable::scan 是 async。
async fn count_plan(state: &dyn Session, count: u64) -> Result<Arc<dyn ExecutionPlan>> {
    use datafusion::arrow::datatypes::DataType;
    let schema = Arc::new(Schema::new(vec![Field::new(
        "count",
        DataType::UInt64,
        false,
    )]));
    let array = Arc::new(UInt64Array::from(vec![count]));
    let batch = RecordBatch::try_new(schema.clone(), vec![array])
        .map_err(|e| DataFusionError::External(format!("count batch 构造失败: {e}").into()))?;
    let mem_table = MemTable::try_new(schema, vec![vec![batch]])
        .map_err(|e| DataFusionError::External(format!("MemTable 构造失败: {e}").into()))?;
    // 复用 scan 的调用模式（与 pks_provider.rs:124 一致）：scan(state, projection, &[], limit)
    mem_table.scan(state, None, &[], None).await
}

/// `CompactValue` → `serde_json::Value`（UPDATE 合并原行时用）。
fn compact_value_to_json(
    v: &crate::storage::pks_backend::CompactValue,
) -> Option<serde_json::Value> {
    use crate::storage::pks_backend::CompactValue;
    match v {
        CompactValue::Null => Some(serde_json::Value::Null),
        CompactValue::Bool(b) => Some(serde_json::json!(b)),
        CompactValue::I64(n) => Some(serde_json::json!(n)),
        CompactValue::U64(n) => Some(serde_json::json!(n)),
        CompactValue::F64(n) => Some(serde_json::json!(n)),
        CompactValue::SmallStr(s) => Some(serde_json::json!(s.as_str())),
        CompactValue::String(s) => Some(serde_json::json!(s)),
        // plan28：canonical 字符串（Display 语义），unscaled 裸值会错 10^scale 倍
        CompactValue::Decimal128(v, scale) => Some(serde_json::json!(
            crate::storage::pks_backend::decimal::format_decimal_i128(*v, *scale)
        )),
        _ => None,
    }
}

/// `CompactValue` → `i64`（主键提取用）。仅整数类型；其它返回 None。
fn compact_value_to_i64(v: &crate::storage::pks_backend::CompactValue) -> Option<i64> {
    use crate::storage::pks_backend::CompactValue;
    match v {
        CompactValue::I64(n) => Some(*n),
        CompactValue::SmallStr(s) => s.as_str().parse::<i64>().ok(),
        _ => None,
    }
}

/// `Expr` → JSON 值（仅字面量，UPDATE SET col = <字面量> 用）。
fn expr_to_json_value(expr: &datafusion::logical_expr::Expr) -> Option<serde_json::Value> {
    use datafusion::logical_expr::Expr;
    use datafusion::scalar::ScalarValue;
    match expr {
        Expr::Literal(scalar, _) => Some(scalar_value_to_json(scalar)),
        _ => None,
    }
}

/// `ScalarValue` → JSON 值。
fn scalar_value_to_json(s: &ScalarValue) -> serde_json::Value {
    match s {
        ScalarValue::Int64(Some(n)) => serde_json::json!(n),
        ScalarValue::Int32(Some(n)) => serde_json::json!(n),
        ScalarValue::Float64(Some(n)) => serde_json::json!(n),
        ScalarValue::Float32(Some(n)) => serde_json::json!(n),
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => {
            serde_json::json!(s)
        }
        ScalarValue::Boolean(Some(b)) => serde_json::json!(b),
        ScalarValue::Null => serde_json::Value::Null,
        _ => serde_json::json!(format!("{s}")),
    }
}

/// 范围算子判断（$lt/$lte/$gt/$gte）。
/// 这些算子在存储层走 `parse_numeric_op`，仅对数值列有效；
/// 非数值列的字面量（如日期字符串 "1998-09-02"）无法解析为 f64 → 降级 Eq(Null) → 0 行。
fn is_range_op(op: &str) -> bool {
    matches!(op, "$lt" | "$lte" | "$gt" | "$gte")
}

/// 数值列判断——范围算子仅对这些 FieldType 安全下推。
fn is_numeric_field(ft: &FieldType) -> bool {
    matches!(ft, FieldType::I64 | FieldType::F64 | FieldType::Decimal { .. })
}

/// 把可下推的 filter（等值 + 范围）收集为 DSQP 过滤格式。
///
/// - 等值用**裸值** `{col: val}`（两后端都接受裸值等值；PaxBackend 不识别 `{$eq}`）。
/// - 范围用对象形式 `{col: {"$gte": n}}`（两后端经 `protocol::parse_filter` 都识别 $gt/$gte/$lt/$lte/$ne）。
///   PaxBackend 范围逐行过滤已修复（此前整块返回），故范围下推现可安全启用。
///
/// **同列多 filter 一律跳过**（与 `supports_filters_pushdown` 一致）：DSQP 格式一列只能一个算子，
/// 合并会丢条件（BETWEEN→`$gte`+`$lte`、NOT IN→多个 `$ne`）。同列多 filter 交 DataFusion 兜底。
///
/// **范围算子仅限数值列**（与 `supports_filters_pushdown` 一致）：非数值列（String/Date/…）的范围
/// 谓词在存储层 `parse_numeric_op` 无法解析字符串字面量 → 降级 Eq(Null) → 0 行。跳过后交 DataFusion 兜底。
fn build_push_filters(
    filters: &[Expr],
    fields: &[FieldDef],
) -> HashMap<String, serde_json::Value> {
    let parsed: Vec<Option<(String, String, serde_json::Value)>> =
        filters.iter().map(try_push_filter).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (c, _, _) in parsed.iter().flatten() {
        *counts.entry(c.clone()).or_default() += 1;
    }
    let field_types: HashMap<&str, &FieldType> = fields
        .iter()
        .map(|f| (f.name.as_str(), &f.field_type))
        .collect();
    let mut map = HashMap::new();
    for (col, op, val) in parsed.into_iter().flatten() {
        if counts.get(&col) != Some(&1) {
            continue; // 同列多 op：存储无法表达，跳过（DataFusion 兜底）
        }
        if is_range_op(&op)
            && !field_types
                .get(col.as_str())
                .is_some_and(|ft| is_numeric_field(ft))
        {
            continue; // 非数值列范围算子：存储层会降级为 Eq(Null)，跳过交 DataFusion 兜底
        }
        if op == "$eq" {
            map.insert(col, val); // 裸值等值
        } else {
            map.insert(col, serde_json::json!({ op: val }));
        }
    }
    map
}

/// scan() 查询路径的等值下推集合：只保留可安全下推的 `$eq` 点查。
///
/// 与 [build_push_filters] 共用排除规则（同列多 op 跳过），但只放行 $eq——
/// 范围谓词低选择性时全表行化代价高，改走列直出 + DataFusion FilterExec。
/// $eq 也可能被同列多 op 排除（如 `c = 5 AND c > 3`），此时同样跳过。
fn build_eq_filters(filters: &[Expr]) -> HashMap<String, serde_json::Value> {
    let parsed: Vec<Option<(String, String, serde_json::Value)>> =
        filters.iter().map(try_push_filter).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (c, _, _) in parsed.iter().flatten() {
        *counts.entry(c.clone()).or_default() += 1;
    }
    let mut map = HashMap::new();
    for (col, op, val) in parsed.into_iter().flatten() {
        if op == "$eq" && counts.get(&col) == Some(&1) {
            map.insert(col, val);
        }
    }
    map
}

/// 尝试把单个 DataFusion `Expr` 比较谓词翻成 `(列名, "$op", 值)`。
/// 支持 `列 op 字面量`（=,!=,<,<=,>,>=）；字面量在左 / 列 op 列 / 其它返回 None（DataFusion 兜底）。
fn try_push_filter(expr: &Expr) -> Option<(String, String, serde_json::Value)> {
    let Expr::BinaryExpr(be) = expr else {
        return None;
    };
    let op_str = match be.op {
        Operator::Eq => "$eq",
        Operator::NotEq => "$ne",
        Operator::Lt => "$lt",
        Operator::LtEq => "$lte",
        Operator::Gt => "$gt",
        Operator::GtEq => "$gte",
        _ => return None,
    };
    let (col, scalar) = match (be.left.as_ref(), be.right.as_ref()) {
        (Expr::Column(c), Expr::Literal(s, _)) => (c.name.clone(), s),
        _ => return None, // 字面量在左 / 非列-字面量 → 不下推
    };
    let value = scalar_to_json(scalar)?;
    Some((col, op_str.to_string(), value))
}

/// `ScalarValue` → JSON（仅常见标量类型且非 NULL；NULL/其它 → None 不下推）。
fn scalar_to_json(sv: &ScalarValue) -> Option<serde_json::Value> {
    match sv {
        ScalarValue::Int64(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Int32(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Float64(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Utf8(Some(v)) | ScalarValue::LargeUtf8(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Boolean(Some(v)) => Some(serde_json::json!(v)),
        _ => None,
    }
}
