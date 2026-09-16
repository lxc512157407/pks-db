//! `PksTableProvider` — 把 PKS 存储适配成 DataFusion 数据源。
//!
//! 实现 [`TableProvider`]，**读 + 写**消费 `StorageBackend`（通过 `PksDb::storage()` 访问器），
//! 不修改任何存储/执行核心。schema 取自 `EntityDef`；scan 全量行后交给 DataFusion 做投影/过滤/聚合。
//! `insert_into` / `update` / `delete_from` / `truncate` 把 DataFusion DML 落到 PKS 后端，
//! 让 `INSERT INTO t SELECT ...` 等"DSQP 转译不了的复杂写"也能工作（DataFusion 算 SELECT，
//! 本 provider 收 RecordBatch → 转 PKS 行 → storage.insert_many）。

use crate::datafusion::arrow_conv::{
    fields_to_schema, record_batches_to_pk_rows, record_batches_to_pk_rows_nopk,
    rows_to_record_batch,
};
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::{NumericOrStr, RangeBound};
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
    /// 行身份列名（与 `pks_executor::uid::UID_FIELD` 同值；crate 间无依赖，
    /// 就地声明避免 datafusion→executor 循环依赖）。
    const UID_FIELD: &str = "_pks_uid";

    pub fn new(
        storage: Arc<dyn StorageBackend>,
        table: impl Into<String>,
        entity: Arc<EntityDef>,
    ) -> Self {
        Self {
            // hidden 列之外再剔除 _pks_uid：它注入时未标 hidden（engine lib.rs
            // 建表注入，V3 列序绑定不能回溯改 schema），但它是行身份实现细节
            // 不属于用户 schema——SQL 语义下 SELECT * 不应暴露（slt_good 多表
            // JOIN 实测 12 列 vs 期望 9 列，hash 值数不符 324 vs 243）。
            // GSI/后台回填走 storage 层不经此 provider，不受影响。
            visible_fields: entity
                .fields
                .iter()
                .filter(|f| !f.hidden && f.name != Self::UID_FIELD)
                .cloned()
                .collect(),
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
        // P3（RLS lazy 通道）：lazy 流式扫描的归属白名单（Inject 决策时填充，
        // 流式构造处经 PksScanExec::with_owner_allowed 接入 chunk 层裁剪）
        let mut lazy_owner_allowed: Option<Vec<String>> = None;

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
                // P2x→P3 演进（RLS lazy 通道）：P2x 期此处对 lazy 表 fail-closed
                // 拒绝（流式路径不消费 eq_filters，归属过滤被静默旁路）。P3 落地
                // chunk 层 owner 白名单裁剪（PksScanExec::with_owner_allowed，
                // owner 列是 hidden 列不在 Arrow schema——chunk 裁剪是唯一权威
                // 过滤点），lazy 表不再拒绝。白名单同时仍注入 eq_filters（eager
                // 点查路径与下方 scan_columns eager 兜底路径继续生效）。
                // 值形态是 {"$in": [...]} 对象而非纯等值字面量——不走
                // build_eq_filters 的值槽，直接组键值对（scan_filtered →
                // parse_filter 按对象操作符解析 $in）。
                lazy_owner_allowed = Some(group.clone());
                eq_filters.insert(
                    crate::auth::OWNER_FIELD.into(),
                    serde_json::json!({ "$in": group }),
                );
            }
            crate::auth::OwnerReadDecision::DenyAll => {
                return Err(DataFusionError::Execution(format!(
                    "table '{}': {}",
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
            // plan36 S2 守卫：lazy 表键索引在磁盘 idx 里，scan_filtered 点查路径
            // 只查内存表会静默漏数据——回退全表流式扫描 + FilterExec 兜底
            // （正确性优先；点查快路径等 idx 点查索引再接）。
            if !self.storage.has_lazy_scan(&self.table) {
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
        }

        // P0 列直出路径（无谓词下推的投影/全表扫描）：scan_columns 直接产出列块
        // （pax 列存零行组装），每 chunk 一个 RecordBatch 分区——大表不再单 batch
        // 全量物化（OOM 上限解除 + DataFusion 分区并行解锁）。
        // plan29：eager MemTable 包装替换为 PksScanExec 流式 plan——chunk→batch
        // 转换在流被 poll 时才做（惰性），消灭"全表 chunks + 全部 batches 双份驻留"。
        //
        // 空投影（count(*) 等无列聚合，优化器传 Some(&[])）：上方 projected 把它
        // 降级为全字段——旧路径靠 MemTable 应用空投影出 0 列 batch；PksScanExec
        // 无投影层可套，须显式走 0 列分支，否则物理 schema 列数与逻辑投影不符，
        // DataFusion 物理计划校验直接报错。行数由 chunk.keys 携带，列数据被
        // 0 列分支忽略。
        //
        // plan32 W2.5：空投影改走 scan_keys_pruned——列零接触（旧路径按 trait
        // 契约"空字段=全列"拉全列只为拿行数），且与 plan30 剪枝叠加时只数
        // 未剪块。DSQP count(*) 不走本链路（executor O(1) 快路径），不受影响。
        //
        // plan30：范围谓词提取为 RangeHint 传入——块级 zone map 与区间交空 →
        // 整块跳过。过滤权威仍在 FilterExec（范围算子声明 Inexact：谓词进 scan
        // 但 DF 保留过滤兜底），hints 纯减少数据搬运。
        let hints = build_range_hints(filters, &self.visible_fields);
        // plan36 S2：lazy 表走流式扫描——chunk 按需解压（iter），分区数 =
        // 块数（并行度上限）。eager 表维持 plan29 Vec 语义（行为零变化）。
        // plan37：无锁并行流（LazyChunkStream 直取，解码不串行化）。
        if self.storage.has_lazy_scan(&self.table) {
            let empty_proj = projection.is_some_and(|idx| idx.is_empty());
            let names: Vec<String> = if empty_proj {
                // 空投影（count(*) 等）：出 0 列 chunk 靠 keys 钉行数
                Vec::new()
            } else {
                target_fields.iter().map(|f| f.name.clone()).collect()
            };
            let out_fields = if empty_proj {
                Vec::new()
            } else {
                target_fields.to_vec()
            };
            let schema = fields_to_schema(&out_fields);
            let stream = self
                .storage
                .as_any()
                .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
                .map(|pax| {
                    // 空投影走 keys-only 流：全列跳帧不解压（COUNT(*) 只付
                    // 块头+keys 的钱，不再为拿行数解压整表）
                    let res = if empty_proj {
                        pax.lazy_chunk_stream_keys_only(&self.table, &hints)
                    } else {
                        pax.lazy_chunk_stream(&self.table, &names, &hints)
                    };
                    res.map_err(|e| {
                        DataFusionError::External(format!(
                            "PKS lazy_chunk_stream failed: {e}"
                        ).into())
                    })
                })
                .transpose()?
                .flatten();
            if let Some((stream, _)) = stream {
                // plan38 C 案（2026-08-29 实验后默认关闭）：谓词物化前裁剪在
                // TPC-H 实测负优化（1516 vs 1413ms，-7%）——TPC-H 谓词高命中
                // （Q1 l_shipdate<= 命中 98%），600 万次谓词求值成本 > 裁 2%
                // 行的物化节省；Q4/Q20 的 0 行来自 join 后过滤非 scan 谓词。
                // 谓词裁剪对低命中负载（点查类）才赚——PKS_PRED_PUSHDOWN=1
                // 显式开启（值级 diff 22✓ 语义已验证）。
                let predicates = if std::env::var("PKS_PRED_PUSHDOWN").ok().as_deref() == Some("1")
                {
                    build_scan_predicates(filters, &out_fields)
                } else {
                    Vec::new()
                };
                let mut plan = crate::datafusion::pks_scan_exec::PksScanExec::new_streaming(
                    stream, out_fields, schema, predicates,
                );
                // P3（RLS lazy 通道）：归属白名单接 chunk 层裁剪（权威过滤，
                // owner hidden 列不在 Arrow schema、FilterExec 兜不到）
                if let Some(allowed) = &lazy_owner_allowed {
                    plan = plan.with_owner_allowed(allowed.clone());
                }
                return Ok(Arc::new(plan));
            }
            // lazy 源竞态消失（表被并发重开等极端情况）→ 落 eager 路径兜底
        }
        let (chunks, out_fields, out_schema) =
            if projection.is_some_and(|idx| idx.is_empty()) {
                let chunks = self
                    .storage
                    .scan_keys_pruned(&self.table, &hints)
                    .map_err(|e| {
                        DataFusionError::External(format!("PKS scan_keys failed: {e}").into())
                    })?;
                (chunks, Vec::new(), fields_to_schema(&[]))
            } else {
                let names: Vec<String> = target_fields.iter().map(|f| f.name.clone()).collect();
                let chunks = self
                    .storage
                    .scan_columns_pruned(&self.table, &names, &hints)
                    .map_err(|e| {
                        DataFusionError::External(format!("PKS scan_columns failed: {e}").into())
                    })?;
                (chunks, target_fields.to_vec(), schema)
            };
        let _ = mem_projection; // 投影索引已由 projected/空投影分支消化，不再下传
        Ok(Arc::new(crate::datafusion::pks_scan_exec::PksScanExec::new(
            chunks,
            out_fields,
            out_schema,
        )))
    }

    /// 声明哪些 filter 可在 scan 期间由本 provider 应用。
    ///
    /// - `列 = 字面量` 且该列只出现一次 → **Exact**：DSQP 过滤格式 `{col: v}` 一列
    ///   一算子，同列多算子（BETWEEN 展开 / NOT IN 展开）合并会丢条件，故同列
    ///   多 op 的 $eq 不 Exact。
    /// - 其余可解析的 `列 op 字面量`（</<=/>/>=/!=、同列多 op）→ **Inexact**（plan30）：
    ///   谓词传入 scan() 供 build_range_hints 提取块级剪枝提示，FilterExec 保留
    ///   兜底（Inexact = "可能应用"，多扫不算错）。
    /// - 不可解析形式（字面量在左、列 op 列、函数、OR）→ Unsupported：optimizer
    ///   不传给 scan()（与 Inexact 的区别就是谓词进不进 TableScan.filters）。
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
        // $eq 声明 Exact 仅限 **eager** 表（scan_filtered 真正执行过滤）。
        // lazy 表的流式路径只消费 RangeHint、不应用 eq（2026-08-28 Q21@SF=300
        // 实证：nation `n_name='CANADA'` 声明 Exact 后 DF 删除 FilterExec 而
        // scan 未执行 → CANADA count=25（应 1）——静默错误结果，且 semi/anti
        // join build 侧 25x 膨胀击穿 Arrow i32 offset 域）。lazy 一律 Inexact：
        // DataFusion 保留 FilterExec 兜底，正确性回归；代价仅是 lazy eq 无下推
        // 收益（本就未曾有过）。
        let lazy = self.storage.has_lazy_scan(&self.table);
        Ok(parsed
            .iter()
            .map(|p| {
                let Some((col, op, _)) = p else {
                    return TableProviderFilterPushDown::Unsupported;
                };
                // 仅 $eq 点查声明 Exact——与 scan() 的 build_eq_filters 严格一致
                // （Exact = provider 保证过滤生效；两处集合不一致 = 丢过滤器）。
                // 同列多 op 的 $eq 同样不能 Exact（DSQP 一列一算子）。
                if !lazy && op == "$eq" && counts.get(col.as_str()) == Some(&1) {
                    return TableProviderFilterPushDown::Exact;
                }
                // plan30：其余可解析的 `列 op 字面量`（范围/$ne/同列多 op）声明
                // Inexact——谓词随 scan(filters) 传入供 build_range_hints 提取
                // RangeHint 做块级剪枝，DataFusion FilterExec 保留兜底（多扫不
                // 算错，漏扫才是错）。此前范围算子返回 Unsupported，optimizer
                // 直接把谓词挡在 TableScan.filters 之外（push_down_filter.rs
                // `res != &Unsupported` 过滤），剪枝从未拿到过谓词。
                TableProviderFilterPushDown::Inexact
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
    /// Overwrite 按"清空再插"语义实现（先 truncate_table——scan 全部主键逐行 delete，再 insert）。
    /// （注释撒谎清扫 2026-09-09：原注释引用的 `storage.delete_all` 不存在，实际是 truncate_table。）
    async fn insert_into(
        &self,
        state: &dyn Session,
        input: Arc<dyn ExecutionPlan>,
        insert_op: InsertOp,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // 1. 执行 input plan 收集 batch
        let batches = collect_batches(input, state).await?;

        // 2. 取主键字段名（PKS schema 决定，非来自 batch）。
        // 无 PK 表兜底（2026-09-13，topn 语料实锤）：DuckDB/SQLite 允许无主键表，
        // DSQP 单行路径对此有 auto_id 回退（insert.rs 的 next_auto_id），而本
        // DF 通道原实现直接拒绝——同库两写入通道语义不一致，且 INSERT INTO
        // ... SELECT 形态只能走本通道（语料 `INSERT INTO t SELECT ...` 建表
        // 成功后必 0 行）。兜底=行序生成递增 key（1..=n，与 auto_id 的
        // "分配即身份"同语义；表有既有数据时沿用 max(key)+i 起点防撞键）。
        let pk_name: Option<String> = self.entity.primary_key().map(|f| f.name.clone());

        // 3. batch → (i64 主键, HashMap 行)：有 PK 按 PK 列提取；无 PK 从
        //    storage 统一高水位批量取 key（next_nopk_keys：首次 scan 对齐、
        //    此后 O(1)——与 DSQP 单行通道共享水位，防两通道撞键静默覆盖，
        //    2026-09-16 in1.test t4n 实证修复；勿回退为裸 scan max 续号）。
        let mut rows = match &pk_name {
            Some(pk) => record_batches_to_pk_rows(&batches, pk)
                .map_err(|e| DataFusionError::External(e.into()))?,
            None => {
                let n: u64 = batches.iter().map(|b| b.num_rows() as u64).sum();
                let base = self
                    .storage
                    .next_nopk_keys(&self.table, n)
                    .map_err(|e| DataFusionError::Execution(format!("nopk key alloc: {e}")))?
                    .start as i64;
                record_batches_to_pk_rows_nopk(&batches)
                    .map_err(|e| DataFusionError::External(e.into()))?
                    .into_iter()
                    .enumerate()
                    .map(|(offset, (_ph, row))| (base + offset as i64, row))
                    .collect()
            }
        };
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
                        DataFusionError::External(format!("ownership stamping failed: {e}").into())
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
                DataFusionError::External(format!("PKS insert_many failed: {e}").into())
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
                format!("table '{}' is an immutable system table, DELETE is forbidden", self.table).into(),
            ));
        }
        // P2x→P3 演进（lazy DML）：P2x 期此处 fail-closed 拒绝（scan/do_scan 只见
        // delta 表 + bitcask，磁盘驻留行静默漏删）。P3 落地 PaxBackend::
        // lazy_scan_all_rows（磁盘 stable + delta 尾块 + bitcask 热区三源合并，
        // 与 lazy 读路径同语义），lazy 表不再拒绝——行集经它枚举后照常行级
        // 复核 + 逐键点删（delete_row 对 evicted 块 force 回提，磁盘行可达）。
        let lazy_rows: Option<Vec<crate::storage::pks_backend::Row>> =
            if self.storage.has_lazy_scan(&self.table) {
                match self
                    .storage
                    .as_any()
                    .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
                {
                    Some(pax) => pax.lazy_scan_all_rows(&self.table).map_err(|e| {
                        DataFusionError::External(
                            format!("PKS lazy_scan_all_rows failed: {e}").into(),
                        )
                    })?,
                    None => Some(
                        self.storage
                            .scan(&self.table)
                            .map_err(|e| DataFusionError::External(
                                format!("PKS scan failed: {e}").into(),
                            ))?,
                    ),
                }
            } else {
                None
            };
        let mut push_filters = build_push_filters(&filters, &self.entity.fields);
        // 🔴 SLT index/delete 实锤（2026-09-05）：filters **非空**但全部不可下推
        // （OR / NOT 复合谓词在 try_push_filter 返回 None 被跳过）时，push_filters
        // 为空——原实现把它当"无 WHERE"走 truncate **全删**（`DELETE WHERE OR复合`
        // 删光全表）。必须区分「调用方没给 filters」与「给了但全不可下推」：
        // 后者退回全表扫 + 逐行求值原始 filter 表达式（数据面安全第一）。
        let filters_unpushable = !filters.is_empty() && push_filters.is_empty();
        // 归属条件并入（含无 WHERE 场景：注入 owner 后 push_filters 非空，
        // 走 scan_filtered 而非 truncate 快捷路径——B1 修复核心）。
        if let Err(e) = crate::auth::apply_owner_read_filter(
            &mut push_filters,
            &self.table,
            crate::auth::has_owner_field(&self.entity.fields),
        ) {
            return Err(DataFusionError::Execution(format!("{e}")));
        }
        // P3（lazy DML）：lazy 表行集来自三源合并枚举（磁盘+delta+bitcask）；
        // eager 表走原 scan_filtered 路径。
        let is_lazy = lazy_rows.is_some();
        let rows = if let Some(lazy) = lazy_rows {
            lazy
        } else if !push_filters.is_empty() {
            self.storage
                .scan_filtered(&self.table, &push_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
                })?
        } else if filters_unpushable {
            // WHERE 有条件但一条都下推不了（OR/NOT 复合等）→ 全表扫，行级求值
            self.storage
                .scan_filtered(&self.table, &HashMap::new())
                .map_err(|e| {
                    DataFusionError::External(
                        format!("PKS scan_filtered(full-table) failed: {e}").into(),
                    )
                })?
        } else {
            // 无 filter 且无归属注入（off 档 / 超管 / 内部表）。
            // 🔴 SLT index/delete/1 实锤（2026-09-06 第三刀）：**不得 truncate**。
            // DF 契约"Empty filters deletes all rows"里的空集是 optimizer 视角
            // 的（计划里已看不见 Filter 层）——矛盾式 WHERE（如 col0=3 AND
            // col0=0）的两谓词被 push_down_filter 剥进 TableScan.filters 后，
            // delete_from 实收 filters=[]，truncate 会把本应 0 删的语句放大成
            // 全表清空（SLT 探针实证：DIAG filters=[] + 唯一行被删）。
            // 这里区分不了"真无 WHERE"与"WHERE 被剥走"，一律走全表扫逐行删：
            // 语义等价、无核弹分支；显式 TRUNCATE 由 truncate() 单独入口承担。
            self.storage
                .scan_filtered(&self.table, &HashMap::new())
                .map_err(|e| {
                    DataFusionError::External(
                        format!("PKS scan_filtered(full-table) failed: {e}").into(),
                    )
                })?
        };
        // 🔴 SLT index/delete/1 实锤（2026-09-06 第四刀）：filters=[] 时拒绝执行。
        // DF optimizer 在 DML DELETE 场景会吞 WHERE（矛盾式 col0=3 AND col0=0
        // 的两谓词被 push_down_filter 剥进 TableScan.filters，delete_from 实收
        // filters=[]），这与 DF 契约"Empty filters deletes all rows"冲突——
        // 我们无法区分"真无 WHERE"与"WHERE 被 optimizer 吞掉"。安全起见：
        // filters=[] → 视为"无法安全执行"，返回删 0 行（比误删数据好）。
        // 用户如需删全表请用 TRUNCATE TABLE（走专门的 truncate() 入口）。
        if filters.is_empty() {
            tracing::warn!(
                table = %self.table,
                "DELETE with empty filters rejected (possible optimizer filter stripping); use TRUNCATE TABLE to delete all rows"
            );
            return count_plan(state, 0).await;
        }
        // 🔴 SLT index/delete/slt_good_4 实锤（2026-09-05 第二刀）：**部分下推成功**
        // （如 AND 链里只有 `col3 >= 85` 可推）时，scan 产出的是已下推子集的超集——
        // 未下推的剩余条件（IS NULL / OR / 常量谓词）此前被静默忽略 → 删除范围
        // 超集（多删行）。只要调用方给了 filters，删除行集一律对**全部原始
        // filters** 行级复核（多 filter 间 AND）。
        // 注释撒谎清扫（2026-09-09）：下方 else 分支（filters 为空直接放行）为
        // **不可达死代码**——上方第四刀的 early return 已把空 filters 拦截；
        // 第三刀注释"一律走全表扫逐行删"描述的也正是已被第四刀覆盖的路径。
        // 不可求值形态 row_matches_expr 返回 false（宁不删不误删）。
        let rows: Vec<_> = if !filters.is_empty() {
            rows.into_iter()
                .filter(|row| filters.iter().all(|f| row_matches_expr(row, f)))
                .collect()
        } else {
            // 不可达：上方 filters.is_empty() 已 early return（第四刀）。
            rows
        };
        // P3（lazy DML）：lazy 行集未经 owner 过滤（eager 路径在 scan_filtered
        // 注入，lazy 路径 lazy_rows 是全量）——复核后对归属列再做白名单把关，
        // 与 eager 注入语义等价（B2：枚举性 WHERE 只能枚举到自己 scope 内的行）。
        let rows: Vec<_> = if is_lazy {
            let decision = crate::auth::owner_read_decision(
                &self.table,
                crate::auth::has_owner_field(&self.entity.fields),
                crate::auth::current_principal().as_ref(),
            );
            match decision {
                crate::auth::OwnerReadDecision::Inject(group) => {
                    let allowed: std::collections::HashSet<&str> =
                        group.iter().map(|s| s.as_str()).collect();
                    rows.into_iter()
                        .filter(|row| {
                            row.field_names
                                .iter()
                                .position(|f| f == crate::auth::OWNER_FIELD)
                                .and_then(|idx| row.values.get(idx))
                                .is_some_and(|cv| match cv {
                                    crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                                        allowed.contains(s.as_str())
                                    }
                                    crate::storage::pks_backend::CompactValue::String(s) => {
                                        allowed.contains(s.as_str())
                                    }
                                    _ => false, // owner NULL/缺失 = 无归属，拒绝（fail-closed）
                                })
                        })
                        .collect()
                }
                _ => rows,
            }
        } else {
            rows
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
                format!("table '{}' is an immutable system table, UPDATE is forbidden", self.table).into(),
            ));
        }
        // assignments 分两类：字面量（静态模板，一次转换）与非常量表达式
        // （P3 支持：逐行代入求值——`SET col = col + 1`/`SET a = b`/`SET x = 7*6`）
        let mut updates: HashMap<String, serde_json::Value> = HashMap::new();
        let mut row_exprs: Vec<(String, Expr)> = Vec::new();
        for (col, expr) in &assignments {
            if let Some(v) = expr_to_json_value(expr) {
                updates.insert(col.clone(), v);
            } else {
                // 非字面量：交逐行求值器（eval_expr_with_row 支持的算术/列引用
                // 形态）；完全不支持的形态求值时返回 None → 逐行报错
                row_exprs.push((col.clone(), expr.clone()));
            }
        }
        // 归属列不可 SET（B7）：UPDATE 永不改归属（整行重写以原行 owner 为准，
        // 下面"以 existing 为基础合并"天然保留原归属，此处剥离防显式 SET 走私）。
        crate::auth::strip_owner_from_update(&mut updates);

        // P2x→P3 演进（lazy DML）：P2x 期 fail-closed 拒绝（磁盘驻留行静默漏改）。
        // P3 落地 lazy_scan_all_rows 三源合并枚举（同 delete_from），照常行级
        // 复核 + owner 白名单把关 + 逐键点更（update_row force 回提磁盘行可达）。
        let lazy_rows: Option<Vec<crate::storage::pks_backend::Row>> =
            if self.storage.has_lazy_scan(&self.table) {
                match self
                    .storage
                    .as_any()
                    .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
                {
                    Some(pax) => pax.lazy_scan_all_rows(&self.table).map_err(|e| {
                        DataFusionError::External(
                            format!("PKS lazy_scan_all_rows failed: {e}").into(),
                        )
                    })?,
                    None => Some(
                        self.storage
                            .scan(&self.table)
                            .map_err(|e| DataFusionError::External(
                                format!("PKS scan failed: {e}").into(),
                            ))?,
                    ),
                }
            } else {
                None
            };
        // scan 匹配行 + 归属过滤（B2：枚举性 WHERE 只能枚举到自己 scope 内的行）
        let mut push_filters = build_push_filters(&filters, &self.entity.fields);
        if let Err(e) = crate::auth::apply_owner_read_filter(
            &mut push_filters,
            &self.table,
            crate::auth::has_owner_field(&self.entity.fields),
        ) {
            return Err(DataFusionError::Execution(format!("{e}")));
        }
        let is_lazy = lazy_rows.is_some();
        let rows = if let Some(lazy) = lazy_rows {
            lazy
        } else if !push_filters.is_empty() {
            self.storage
                .scan_filtered(&self.table, &push_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
                })?
        } else {
            self.storage
                .scan(&self.table)
                .map_err(|e| DataFusionError::External(format!("PKS scan failed: {e}").into()))?
        };
        // P2x 修复（WHERE 放大为全表更新）：部分下推（AND 链只有一腿可推）或
        // 完全不可下推（OR/NOT/函数）时，scan 产出的是 WHERE 结果的超集甚至全表
        // ——逐行对**原始 filters** 复核（多 filter 间 AND），不可求值形态
        // row_matches_expr 返回 false（宁不更新不误更新）。与 delete_from 的行级
        // 复核同款防御；filters 为空（无 WHERE）时 all() 恒真，语义不变。
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| filters.iter().all(|f| row_matches_expr(row, f)))
            .collect();
        // P3（lazy DML）：lazy 行集未经 owner 过滤——复核后白名单把关
        // （与 delete_from 同款；eager 路径在 scan_filtered 已注入，这里只对
        // lazy 分支补齐，语义与 B2 等价）。
        let rows: Vec<_> = if is_lazy {
            match crate::auth::owner_read_decision(
                &self.table,
                crate::auth::has_owner_field(&self.entity.fields),
                crate::auth::current_principal().as_ref(),
            ) {
                crate::auth::OwnerReadDecision::Inject(group) => {
                    let allowed: std::collections::HashSet<&str> =
                        group.iter().map(|s| s.as_str()).collect();
                    rows.into_iter()
                        .filter(|row| {
                            row.field_names
                                .iter()
                                .position(|f| f == crate::auth::OWNER_FIELD)
                                .and_then(|idx| row.values.get(idx))
                                .is_some_and(|cv| match cv {
                                    crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                                        allowed.contains(s.as_str())
                                    }
                                    crate::storage::pks_backend::CompactValue::String(s) => {
                                        allowed.contains(s.as_str())
                                    }
                                    _ => false,
                                })
                        })
                        .collect()
                }
                _ => rows,
            }
        } else {
            rows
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
                // 覆盖被 SET 的字段：字面量模板 + 表达式逐行求值（P3：SET col = col + 1
                // 等非常量赋值按本行现值代入求值；求值失败报错而非静默跳过）
                for (k, v) in &updates {
                    new_values.insert(k.clone(), v.clone());
                }
                for (col, expr) in &row_exprs {
                    match eval_expr_with_row(expr, &existing) {
                        Some(v) => {
                            new_values.insert(col.clone(), v);
                        }
                        None => {
                            return Err(DataFusionError::NotImplemented(format!(
                                "UPDATE SET {col} = {expr:?}：表达式无法对行 key={} 求值（支持列引用/字面量/算术/比较；子查询等不支持）",
                                row.key
                            )));
                        }
                    }
                }
                self.storage
                    .update(&self.table, row.key, new_values)
                    .map_err(|e| {
                        DataFusionError::External(format!("PKS update failed: {e}").into())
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
                format!("table '{}' is an immutable system table, TRUNCATE is forbidden", self.table).into(),
            ));
        }
        if crate::auth::rls_mode() != crate::auth::RlsMode::Off
            && crate::auth::has_owner_field(&self.entity.fields)
            && !crate::auth::current_principal().is_some_and(|p| p.is_super_admin())
        {
            return Err(DataFusionError::Execution(format!(
                "table '{}': {}（TRUNCATE 需要管理员）",
                self.table,
                crate::auth::DENY_OR_MISSING
            )));
        }
        let count = self.storage.count(&self.table).unwrap_or(0);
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
                "table '{}': {}（全表清空需要管理员）",
                self.table,
                crate::auth::DENY_OR_MISSING
            )));
        }
        let rows = self
            .storage
            .scan(&self.table)
            .map_err(|e| DataFusionError::External(format!("PKS scan failed: {e}").into()))?;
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
        .map_err(|e| DataFusionError::External(format!("count batch construction failed: {e}").into()))?;
    let mem_table = MemTable::try_new(schema, vec![vec![batch]])
        .map_err(|e| DataFusionError::External(format!("MemTable construction failed: {e}").into()))?;
    // 复用 scan 的调用模式（与 pks_provider.rs:124 一致）：scan(state, projection, &[], limit)
    mem_table.scan(state, None, &[], None).await
}

/// 行级求值 DataFusion 下推 filter（OR/NOT 复合等不可下推形态）。
///
/// 🔴 SLT index/delete 实锤（2026-09-05）：`DELETE WHERE OR复合` 的 filters
/// 在 build_push_filters 全部被跳过 → push_filters 空 → 原实现走 truncate
/// 全删。此函数把原始 Expr 在行上精确求值，删除范围与 WHERE 语义一致。
/// 仅支持删扫所需的最小表达式集（列-字面量比较 + And/Or/Not 组合）；
/// 复杂形态（子查询/函数）求值失败时保守**放行该行**交由上层语义
/// （宁少删不误删——删错行不可逆）。
fn row_matches_expr(row: &crate::storage::pks_backend::Row, expr: &Expr) -> bool {
    use datafusion::logical_expr::{BinaryExpr, Expr};
    match expr {
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
            // 列-字面量比较（含字面量在左的镜像）
            if let Some((col, lit)) = col_lit_pair(left, right) {
                let Some(v) = row_value_f64(row, col) else {
                    // 列找不到/非数值：该行的此比较不可求值 → 不匹配（不删）
                    return false;
                };
                return match op {
                    Operator::Eq => v == lit,
                    Operator::NotEq => v != lit,
                    Operator::Lt => v < lit,
                    Operator::LtEq => v <= lit,
                    Operator::Gt => v > lit,
                    Operator::GtEq => v >= lit,
                    _ => false, // 其他算子不可求值 → 不匹配
                };
            }
            match op {
                Operator::And => row_matches_expr(row, left) && row_matches_expr(row, right),
                Operator::Or => row_matches_expr(row, left) || row_matches_expr(row, right),
                _ => false, // 未知结构不可求值 → 不匹配
            }
        }
        Expr::Not(e) => !row_matches_expr(row, e),
        Expr::IsNull(inner) => {
            // IS NULL：列值为 NULL 才匹配
            if let Expr::Column(c) = inner.as_ref() {
                return row_value_is_null(row, &c.name);
            }
            false
        }
        Expr::IsNotNull(inner) => {
            if let Expr::Column(c) = inner.as_ref() {
                return !row_value_is_null(row, &c.name);
            }
            false
        }
        // InList（`col IN (v1, v2, …)`）：DELETE WHERE IN 实锤漏删根因——
        // 此前落入 `_ => false`（宁不删）导致 IN 谓词的 DELETE 全部空删
        // （SLT index/delete 家族 255 条 mismatch：`col3 IN (22,39,48,29)`
        // 一行都没删，后续 label-empty 查询全部残留）。
        // 语义：值命中任一元素 = 匹配；NOT IN 由外层 Expr::Not 翻转。
        // 元素经 col_lit 同源的字面量路径取数值比较（与 col_lit_pair 口径一致，
        // NULL 语义简化为不匹配——IN 列表含 NULL 时 SQL 三值逻辑下
        // 非命中行应为 NULL 而非 false，此处保守按不删处理）。
        Expr::InList(in_list) => {
            let hit = if let Expr::Column(col) = in_list.expr.as_ref() {
                let Some(v) = row_value_f64(row, &col.name) else {
                    return false;
                };
                in_list.list.iter().any(|e| match e {
                    Expr::Literal(s, _) => {
                        scalar_f64(s).is_some_and(|lit| v == lit)
                    }
                    _ => false,
                })
            } else {
                false
            };
            if in_list.negated { !hit } else { hit }
        }
        _ => false, // 未知形态不可求值 → 不匹配（宁不删，不误删——删错行不可逆）
    }
}

/// 行取列值是否为 NULL。
fn row_value_is_null(row: &crate::storage::pks_backend::Row, col: &str) -> bool {
    let Some(idx) = row.field_names.iter().position(|f| f == col) else {
        return false; // 列不存在视为非 NULL（谓词不匹配）
    };
    matches!(
        row.values.get(idx),
        Some(crate::storage::pks_backend::CompactValue::Null)
    )
}

/// (列名, 字面量 f64) 提取；左右镜像归一。非列-字面量形态返回 None
/// （算子由调用方从 BinaryExpr.op 取）。
fn col_lit_pair<'a>(left: &'a Expr, right: &'a Expr) -> Option<(&'a str, f64)> {
    use datafusion::logical_expr::Expr;
    match (left, right) {
        (Expr::Column(c), Expr::Literal(s, _)) => Some((c.name.as_str(), scalar_f64(s)?)),
        (Expr::Literal(s, _), Expr::Column(c)) => Some((c.name.as_str(), scalar_f64(s)?)),
        _ => None,
    }
}

/// UPDATE SET 表达式的逐行求值（P3：非常量赋值支持）。
///
/// 以本行现值为环境求值：列引用取行值（数值优先 f64，字符串原样）、字面量
/// 取标量、算术（+ - * /）与比较（= <> < <= > >=）递归求值。数值与字符串
/// 双轨：两侧都是字符串时走字符串拼接/比较，否则走 f64 算术。返回 None =
/// 形态不支持或对当前行不可求值（调用方报错——半更新比报错更危险）。
fn eval_expr_with_row(
    expr: &Expr,
    row: &crate::storage::pks_backend::Row,
) -> Option<serde_json::Value> {
    use datafusion::logical_expr::{BinaryExpr, Expr};
    match expr {
        Expr::Literal(s, _) => Some(scalar_value_to_json(s)),
        Expr::Column(c) => {
            let idx = row.field_names.iter().position(|f| *f == c.name)?;
            let cv = row.values.get(idx)?;
            compact_value_to_json(cv)
        }
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
            let l = eval_expr_with_row(left, row)?;
            let r = eval_expr_with_row(right, row)?;
            use datafusion::logical_expr::Operator;
            // 数值轨（任一侧是 JSON 数字即按数值，PG 隐式转换语义近似）
            let ln = l.as_f64();
            let rn = r.as_f64();
            if let (Some(a), Some(b)) = (ln, rn) {
                let v = match op {
                    Operator::Plus => a + b,
                    Operator::Minus => a - b,
                    Operator::Multiply => a * b,
                    Operator::Divide => {
                        if b == 0.0 {
                            return Some(serde_json::Value::Null); // 除零 = NULL（SQL 语义）
                        }
                        a / b
                    }
                    Operator::Eq => return Some(serde_json::json!(a == b)),
                    Operator::NotEq => return Some(serde_json::json!(a != b)),
                    Operator::Lt => return Some(serde_json::json!(a < b)),
                    Operator::LtEq => return Some(serde_json::json!(a <= b)),
                    Operator::Gt => return Some(serde_json::json!(a > b)),
                    Operator::GtEq => return Some(serde_json::json!(a >= b)),
                    _ => return None,
                };
                // 整数结果保持整数（col0 = col0 + 1 不产生 71.0）
                return Some(if v.fract() == 0.0 && v.is_finite() {
                    serde_json::json!(v as i64)
                } else {
                    serde_json::json!(v)
                });
            }
            // 字符串轨：拼接与比较
            let (ls, rs) = (l.as_str()?, r.as_str()?);
            match op {
                Operator::Plus => Some(serde_json::json!(format!("{ls}{rs}"))),
                Operator::Eq => Some(serde_json::json!(ls == rs)),
                Operator::NotEq => Some(serde_json::json!(ls != rs)),
                Operator::Lt => Some(serde_json::json!(ls < rs)),
                Operator::LtEq => Some(serde_json::json!(ls <= rs)),
                Operator::Gt => Some(serde_json::json!(ls > rs)),
                Operator::GtEq => Some(serde_json::json!(ls >= rs)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// ScalarValue → f64（数值列谓词求值用）。
fn scalar_f64(s: &datafusion::common::ScalarValue) -> Option<f64> {
    use datafusion::common::ScalarValue;
    match s {
        ScalarValue::Int64(Some(v)) => Some(*v as f64),
        ScalarValue::Int32(Some(v)) => Some(*v as f64),
        ScalarValue::UInt64(Some(v)) => Some(*v as f64),
        ScalarValue::Float64(Some(v)) => Some(*v),
        ScalarValue::Float32(Some(v)) => Some(*v as f64),
        ScalarValue::Utf8(Some(v)) => v.parse::<f64>().ok(),
        _ => None,
    }
}

/// 行取列值 → f64（谓词求值用）。找不到列/非数值返回 None。
fn row_value_f64(row: &crate::storage::pks_backend::Row, col: &str) -> Option<f64> {
    let idx = row.field_names.iter().position(|f| f == col)?;
    let cv = row.values.get(idx)?;
    match cv {
        crate::storage::pks_backend::CompactValue::I64(v) => Some(*v as f64),
        crate::storage::pks_backend::CompactValue::U64(v) => Some(*v as f64),
        crate::storage::pks_backend::CompactValue::F64(v) => Some(*v),
        crate::storage::pks_backend::CompactValue::SmallStr(s) => s.as_str().parse().ok(),
        crate::storage::pks_backend::CompactValue::String(s) => s.parse().ok(),
        _ => None,
    }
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
#[allow(dead_code)] // 预留主键提取助手（写路径接线中）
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
        ScalarValue::Float64(Some(n)) => {
            // ±inf/NaN 无法经 serde_json Number 中转（折叠成 null）——落 canonical
            // 字符串（"inf"/"-inf"/"NaN"），eq_json 的 F64×String 分支按数值解析
            // （2026-09-13 infinity_test 'inf'::FLOAT 下推实锤）。
            if n.is_finite() {
                serde_json::json!(n)
            } else {
                serde_json::json!(format!("{n}"))
            }
        }
        ScalarValue::Float32(Some(n)) => {
            if n.is_finite() {
                serde_json::json!(n)
            } else {
                serde_json::json!(format!("{n}"))
            }
        }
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

/// plan30：从 DataFusion 茓词提取块剪枝 RangeHint。
///
/// 与 eq 点查路径互斥（eq_filters 非空时列直出不执行）——本函数只服务列直出
/// 分支的 `scan_columns_pruned`。规则（plan30 §4 W3 修订版）：
/// - **同列多算子合并取交集**（`>= a AND <= b` = BETWEEN 展开 → low=a + high=b；
///   同侧多界取更紧者）。"同列单算子"是 eq 下推的 DSQP 格式约束，RangeHint
///   自带 low/high 双槽不受此限。
/// - **数值列与字符串列都参与**：字符串走 UTF-8 字典序（`YYYY-MM-DD` 定长格式
///   字典序 = 时间序；Arrow Utf8 比较同为字节序，正确性无条件成立）。
/// - `$eq` 供双侧 Inclusive 点区间；`$ne` 不产界；`$in`/函数/字面量在左等
///   不产 hint（保守多扫不算错）。
/// - Decimal 字面量：ScalarValue::Decimal128 带 scale → NumericOrStr::Decimal128
///   （i128 精确比）；字符串列的 Decimal 字面量走 Str 分支（字典序）。
///
/// hints 是剪枝提示不是过滤承诺：过滤权威在 DataFusion FilterExec。
fn build_range_hints(
    filters: &[Expr],
    fields: &[FieldDef],
) -> HashMap<String, crate::storage::pks_backend::RangeHint> {
    use crate::storage::pks_backend::{NumericOrStr, RangeHint};

    // 字面量 → 界值（按列 FieldType 定形态；类型不认得 = 该谓词不产界）
    fn bound_value(
        val: &serde_json::Value,
        ft: &FieldType,
        literal: &ScalarValue,
    ) -> Option<NumericOrStr> {
        match ft {
            FieldType::I64 => val.as_i64().map(NumericOrStr::I64),
            FieldType::F64 => val.as_f64().map(NumericOrStr::F64),
            FieldType::String => val.as_str().map(|s| NumericOrStr::Str(s.to_string())),
            FieldType::Decimal { .. } => match literal {
                // DF54 Decimal128(Option<i128>, precision, scale)——字段序是
                // 值/精度/标度（第 2 字段是 precision！曾误当 scale 用，Q6 的
                // 24.00 变 2400e-15 剪光全表）。scale 为 i8 可负，负值无定点
                // 语义 → 不产界
                ScalarValue::Decimal128(Some(v), _, scale) if *scale >= 0 => {
                    Some(NumericOrStr::Decimal128(*v, *scale as u8))
                }
                // 非原生 Decimal 字面量（如字符串形态）不产界——跨形态比较需
                // parse 归一，留待实测有信号再加
                _ => None,
            },
            // Bool/Json/Bytes/时间列等：不走列直出剪枝（时间列在建表侧多为
            // String，走上面的 Str 分支）
            _ => None,
        }
    }

    let field_types: HashMap<&str, &FieldType> = fields
        .iter()
        .map(|f| (f.name.as_str(), &f.field_type))
        .collect();
    // 字面量随谓词保留（Decimal128 不在 JSON 里，须从 ScalarValue 取）
    let parsed: Vec<(String, String, serde_json::Value, &ScalarValue)> = filters
        .iter()
        .filter_map(|e| try_push_filter_with_scalar(e))
        .collect();

    let mut hints: HashMap<String, RangeHint> = HashMap::new();
    for (col, op, val, lit) in parsed {
        let Some(ft) = field_types.get(col.as_str()) else {
            continue; // 列不在本表 schema（隐藏列/别名）——不产界
        };
        let Some(v) = bound_value(&val, ft, lit) else {
            continue;
        };
        let entry = hints.entry(col).or_default();
        match op.as_str() {
            "$gte" => tighten_low(&mut entry.low, RangeBound::Inclusive(v)),
            "$gt" => tighten_low(&mut entry.low, RangeBound::Exclusive(v)),
            "$lte" => tighten_high(&mut entry.high, RangeBound::Inclusive(v)),
            "$lt" => tighten_high(&mut entry.high, RangeBound::Exclusive(v)),
            "$eq" => {
                tighten_low(&mut entry.low, RangeBound::Inclusive(v.clone()));
                tighten_high(&mut entry.high, RangeBound::Inclusive(v));
            }
            _ => {}
        }
    }
    hints
}

/// 同侧下界收紧：留更紧（更大）的界。不同闭开性比较：同值时 Inclusive 更紧
/// （区间更小）——`c > 5 AND c >= 5` 的交集是 `(5, ∞)`，故 Exclusive 优先保留。
fn tighten_low(slot: &mut Option<RangeBound>, cand: RangeBound) {
    match slot.take() {
        None => *slot = Some(cand),
        Some(old) => *slot = Some(match (old, cand) {
            (a, b) if bound_key(&a) > bound_key(&b) => a,
            (a, b) if bound_key(&a) < bound_key(&b) => b,
            // 界值相等：Exclusive 更紧
            (a, b) => {
                if matches!(a, RangeBound::Exclusive(_)) {
                    a
                } else {
                    b
                }
            }
        }),
    }
}

/// 同侧上界收紧：留更紧（更小）的界；界值相等时 Exclusive 更紧。
fn tighten_high(slot: &mut Option<RangeBound>, cand: RangeBound) {
    match slot.take() {
        None => *slot = Some(cand),
        Some(old) => *slot = Some(match (old, cand) {
            (a, b) if bound_key(&a) < bound_key(&b) => a,
            (a, b) if bound_key(&a) > bound_key(&b) => b,
            (a, b) => {
                if matches!(a, RangeBound::Exclusive(_)) {
                    a
                } else {
                    b
                }
            }
        }),
    }
}

/// 界值的可比键（f64 折算仅用于同侧排序——i64/u64 安全，Decimal i128 在
/// 2^53 外失真但仅影响"两个 hint 谁更紧"的取舍，剪枝正确性不依赖于此：
/// 取错更松的界 = 多扫，不漏扫）。
fn bound_key(b: &RangeBound) -> f64 {
    match b {
        RangeBound::Inclusive(v) | RangeBound::Exclusive(v) => match v {
            NumericOrStr::I64(x) => *x as f64,
            NumericOrStr::U64(x) => *x as f64,
            NumericOrStr::F64(x) => *x,
            NumericOrStr::Decimal128(raw, scale) => {
                *raw as f64 / 10f64.powi(*scale as i32)
            }
            // Str 无数值键——同列 Str 多界（罕见）靠相等判断退化为后到优先
            NumericOrStr::Str(s) => s.parse::<f64>().unwrap_or(f64::NAN),
        },
    }
}

/// 尝试把单个 DataFusion `Expr` 比较谓词翻成 `(列名, "$op", 值)`。
/// 支持 `列 op 字面量`（=,!=,<,<=,>,>=）；字面量在左 / 列 op 列 / 其它返回 None（DataFusion 兜底）。
/// plan38 C 案：`列 op 标量` 谓词 → ScanPredicate（PksScanExec 物化前裁剪）。
/// 复用 try_push_filter_with_scalar 的解析（列在左、六算子）；按 FieldType
/// 预筛可比性（I64/F64/Date 数值域；String 仅 Eq/NotEq）。解析不出的谓词
/// 静默跳过（FilterExec 兜底）。Date 字面量（Utf8 'YYYY-MM-DD'）由 scan 侧
/// build_range_hints 同款 Date32 语义处理——此处仅数值/字符串直比，Date 列
/// 经 FieldType::Date 走 i64 域（字面量 ISO 串转日序数，转换失败跳过该谓词）。
fn build_scan_predicates(
    filters: &[Expr],
    out_fields: &[crate::entity::FieldDef],
) -> Vec<crate::datafusion::arrow_conv::ScanPredicate> {
    use crate::datafusion::arrow_conv::{PredValue, PredicateOp, ScanPredicate};
    let mut out = Vec::new();
    for f in filters {
        let Some((col, op, _json, scalar)) = try_push_filter_with_scalar(f) else {
            continue;
        };
        // 谓词列必须在输出列集（DataFusion 语义：FilterExec 引用投影列；
        // hidden 列 / 被裁列不参与）
        let Some(fd) = out_fields.iter().find(|fd| fd.name == col) else {
            continue;
        };
        let op = match op.as_str() {
            "$eq" => PredicateOp::Eq,
            "$ne" => PredicateOp::NotEq,
            "$lt" => PredicateOp::Lt,
            "$lte" => PredicateOp::LtEq,
            "$gt" => PredicateOp::Gt,
            "$gte" => PredicateOp::GtEq,
            _ => continue,
        };
        let value = match (&fd.field_type, scalar) {
            // 数值域列：Int/Float 字面量皆入 f64 域比较
            (
                crate::entity::FieldType::I64
                | crate::entity::FieldType::Serial
                | crate::entity::FieldType::F64,
                datafusion::scalar::ScalarValue::Int64(Some(v)),
            ) => PredValue::F64(*v as f64),
            (
                crate::entity::FieldType::I64
                | crate::entity::FieldType::Serial
                | crate::entity::FieldType::F64,
                datafusion::scalar::ScalarValue::Float64(Some(v)),
            ) => PredValue::F64(*v),
            // Date 列（Date32 日序数）：ISO 串字面量 → days 转换（与
            // build_range_hints 同源语义；转换失败不下推该谓词）
            (
                crate::entity::FieldType::Date,
                datafusion::scalar::ScalarValue::Utf8(Some(s)),
            ) => match crate::datafusion::arrow_conv::iso_to_days(s) {
                Some(d) => PredValue::F64(d as f64),
                None => continue,
            },
            // 字符串列：仅等值/不等
            (
                crate::entity::FieldType::String | crate::entity::FieldType::Enum { .. },
                datafusion::scalar::ScalarValue::Utf8(Some(s)),
            ) if matches!(op, PredicateOp::Eq | PredicateOp::NotEq) => {
                PredValue::Str(s.clone())
            }
            _ => continue, // 类型不匹配：不下推（FilterExec 兜底）
        };
        out.push(ScanPredicate {
            column: col,
            op,
            value,
        });
    }
    out
}

fn try_push_filter(expr: &Expr) -> Option<(String, String, serde_json::Value)> {
    let (col, op, value, _lit) = try_push_filter_with_scalar(expr)?;
    Some((col, op, value))
}

/// [try_push_filter] 的完整版：额外携带 `ScalarValue`（Decimal128 等 JSON 表达
/// 不了的类型从这里取——plan30 RangeHint 的 Decimal 精确界依赖它）。
fn try_push_filter_with_scalar(
    expr: &Expr,
) -> Option<(String, String, serde_json::Value, &ScalarValue)> {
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
    // Decimal128：JSON 无 i128——值槽放字符串占位（build_push_filters 的 DSQP
    // 侧不会收到它：Decimal 列范围下推在 is_numeric_field+parse_numeric_op
    // 已另有处理；此处仅为让 hint 提取拿到 ScalarValue）
    let value = match scalar {
        ScalarValue::Decimal128(Some(_), _, _) => {
            scalar_to_json(scalar).unwrap_or(serde_json::json!(""))
        }
        _ => scalar_to_json(scalar)?,
    };
    Some((col, op_str.to_string(), value, scalar))
}

/// `ScalarValue` → JSON（仅常见标量类型且非 NULL；NULL/其它 → None 不下推）。
fn scalar_to_json(sv: &ScalarValue) -> Option<serde_json::Value> {
    match sv {
        ScalarValue::Int64(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Int32(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Float64(Some(v)) => {
            // ±inf/NaN 经 json! 折叠成 null——落 canonical 字符串
            // （"inf"/"-inf"/"NaN"），eq_json 的 F64×String 分支按数值解析
            // （2026-09-13 infinity_test 'inf'::FLOAT 下推实锤）。
            if v.is_finite() {
                Some(serde_json::json!(v))
            } else {
                Some(serde_json::json!(format!("{v}")))
            }
        }
        ScalarValue::Float32(Some(v)) => {
            if v.is_finite() {
                Some(serde_json::json!(v))
            } else {
                Some(serde_json::json!(format!("{v}")))
            }
        }
        ScalarValue::Utf8(Some(v)) | ScalarValue::LargeUtf8(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Boolean(Some(v)) => Some(serde_json::json!(v)),
        _ => None,
    }
}

#[cfg(test)]
mod inlist_regress_tests {
    use super::*;
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::expr::InList;
    use pks_common::value::Row;
    use smallvec::smallvec;

    fn row_with_col3(key: i64, col3: i64) -> Row {
        let field_names: std::sync::Arc<Vec<String>> =
            std::sync::Arc::new(vec!["pk".into(), "col3".into()]);
        Row {
            key,
            values: smallvec![
                pks_common::value::CompactValue::I64(key),
                pks_common::value::CompactValue::I64(col3)
            ],
            field_names,
        }
    }

    fn in_list_expr(col: &str, vals: &[i64], negated: bool) -> Expr {
        Expr::InList(InList {
            expr: Box::new(Expr::Column(datafusion::common::Column::from_name(col))),
            list: vals
                .iter()
                .map(|v| Expr::Literal(ScalarValue::Int64(Some(*v)), None))
                .collect(),
            negated,
        })
    }

    /// SLT index/delete 漏删回归：`col3 IN (22,39,48,29)` 必须命中 col3=48
    /// （此前缺 InList 分支落入 `_ => false`，DELETE IN 全部空删）。
    #[test]
    fn inlist_matches_member_row() {
        let row = row_with_col3(6, 48);
        assert!(row_matches_expr(&row, &in_list_expr("col3", &[22, 39, 48, 29], false)));
    }

    #[test]
    fn inlist_rejects_non_member_row() {
        let row = row_with_col3(7, 44);
        assert!(!row_matches_expr(&row, &in_list_expr("col3", &[22, 39, 48, 29], false)));
    }

    #[test]
    fn inlist_negated_flips() {
        let row = row_with_col3(7, 44);
        assert!(row_matches_expr(&row, &in_list_expr("col3", &[22, 39, 48, 29], true)));
    }
}

#[cfg(test)]
mod provider_schema_tests {
    use super::*;
    use datafusion::arrow::datatypes::DataType;
    use pks_storage::pax_backend::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;

    fn setup() -> PksTableProvider {
        let storage = std::sync::Arc::new(PaxBackend::new());
        let entity = Arc::new(EntityDef {
            table_name: "p1".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "secret".into(), field_type: FieldType::String, hidden: true, ..Default::default() },
                FieldDef { name: "_pks_uid".into(), field_type: FieldType::String, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::F64, ..Default::default() },
            ],
            ..Default::default()
        });
        storage.create_table(&entity).unwrap();
        PksTableProvider::new(storage, "p1", entity)
    }

    #[test]
    fn hidden_and_uid_excluded_from_schema() {
        let p = setup();
        let schema = p.schema();
        let names: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
        assert_eq!(names, vec!["id", "v"], "hidden 与 _pks_uid 均不可见");
    }

    #[test]
    fn schema_type_mapping() {
        let p = setup();
        let schema = p.schema();
        assert_eq!(schema.field_with_name("id").unwrap().data_type(), &DataType::Int64);
        assert_eq!(schema.field_with_name("v").unwrap().data_type(), &DataType::Float64);
    }

    #[test]
    fn debug_shape_mentions_table() {
        let p = setup();
        let d = format!("{p:?}");
        assert!(d.contains("p1"), "{d}");
    }
}
