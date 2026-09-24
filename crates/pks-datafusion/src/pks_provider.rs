//! `PksTableProvider` — 把 PKS 存储适配成 DataFusion 数据源。
//!
//! 实现 [`TableProvider`]，**读 + 写**消费 `StorageBackend`（通过 `PksDb::storage()` 访问器），
//! 不修改任何存储/执行核心。schema 取自 `EntityDef`；scan 全量行后交给 DataFusion 做投影/过滤/聚合。
//! `insert_into` / `update` / `delete_from` / `truncate` 把 DataFusion DML 落到 PKS 后端，
//! 让 `INSERT INTO t SELECT ...` 等"DSQP 转译不了的复杂写"也能工作（DataFusion 算 SELECT，
//! 本 provider 收 RecordBatch → 转 PKS 行 → storage.insert_many）。

use crate::datafusion::arrow_conv::{
    fields_to_schema, record_batches_to_pk_rows, record_batches_to_pk_rows_allow_null_pk,
    record_batches_to_pk_rows_nopk, NULL_PK_SENTINEL,
    rows_to_record_batch,
};
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::{NumericOrStr, RangeBound};
use crate::storage::pks_backend::StorageBackend;
use pks_common::value::Row;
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
                // ── 主键等值快路径（plan47 W1）：O(1) key_index 直查 ──
                // 背景：scan_filtered 是 Aeris 候选块 + 逐块 SIMD 的"伪点查"，
                // 耗时随表规模线性增长（实测 1M 行 20.6ms，比同表全列扫慢 6x+
                // ——duckdb_micro_bench 点查根因，见 external_comparison.md §2.3.2）。
                // DSQP 按 key 的 get 本来就走 PaxTable.key_index（16 分片 O(1)），
                // SQL 等值主键谓词与它完全同语义，只是此前没接线。
                //
                // 安全边界（全部不满足即落回 scan_filtered，行为零变化）：
                // - 谓词恰好只有主键一个 eq（复合过滤如 id=1 AND cat=2 不走——
                //   get 只按 key 定位，其余谓词会被静默丢弃）；
                // - 主键是整型（key_index 域是 i64）；
                // - 无 RLS owner 注入（eq_filters 里有 _pks_owner 时它就是第二个
                //   谓词，已被上一条排除，此处防御性再查一次）；
                // - lazy 表（上方守卫已挡）。
                if eq_filters.len() == 1 && lazy_owner_allowed.is_none() {
                    if let Some(pk) = self.entity.primary_key() {
                        if let Some(v) = eq_filters.get(pk.name.as_str())
                            && Self::is_integer_type(&pk.field_type)
                            && let Some(key) = v.as_i64()
                        {
                            return self
                                .point_lookup_by_pk(
                                    state,
                                    &target_fields,
                                    &schema,
                                    mem_projection,
                                    limit,
                                    key,
                                )
                                .await;
                        }
                    }
                }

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
        let mut hints = build_range_hints(filters, &self.visible_fields);
        if std::env::var("PKS_HINT_TRACE").ok().as_deref() == Some("1") && !hints.is_empty() {
            eprintln!("[hint_trace] table={} hints={:?}", self.table, hints);
        }
        // BATCH-15 九期后续：剪枝开关（值对拍用）。off = 产空 hint 表——
        // 链路照常走（zero-hint 快路径），行为等价于剪枝不存在。
        // 用途：tpch_bench 双跑值 diff（on/off 各跑一遍比对结果）——Q6 误剪
        // SUM 值静默错误能潜伏正是缺这道门；常开无额外成本（HashMap 已空即跳）。
        // 进程内原子开关而非 env（新版 rustc set_var/remove_var 是 unsafe，
        // 且静态保证无并发翻转窗口）。
        if crate::storage::zone_prune_disabled() {
            hints.clear();
        }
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
                // 二十五期：自适应攒批——filters 含 Like/SimilarTo（含
                // negated）时注入出口攒批 65536。like kernel 逐批 matcher
                // 构建固定成本在小批下每行摊 2~4×（Q13 实测 3.2×）；非
                // Like 谓词保持 0（剪枝/直出型的 concat 拷贝税反噬——
                // 二十四期 22 题 A/B 净输 14.6% 教训）。注意 AND 合取要
                // 展开看（Q13 的 Like 嵌在 join 条件的 And 里，DF 下推
                // 到 provider 的 filters 已是合取范式逐项，保险再剥一层）。
                let has_like = filters.iter().any(|f| {
                    fn any_like(e: &datafusion::prelude::Expr, depth: usize) -> bool {
                        use datafusion::logical_expr::Expr;
                        if depth > 16 {
                            return false;
                        }
                        match e {
                            Expr::Like(_) | Expr::SimilarTo(_) => true,
                            Expr::BinaryExpr(be) if be.op == Operator::And => {
                                any_like(&be.left, depth + 1) || any_like(&be.right, depth + 1)
                            }
                            _ => false,
                        }
                    }
                    any_like(f, 0)
                });
                if has_like {
                    plan = plan.with_batch_target(65536);
                }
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
            .zip(filters.iter())
            .map(|(p, f)| {
                let Some((col, op, _)) = p else {
                    // 二十五期：Like/SimilarTo 声明 Inexact——谓词进
                    // TableScan.filters（Unsupported 会被 push_down_filter
                    // 直接丢弃，scan() 构造点的 has_like 攒批判定永远
                    // 收不到 Like，Q13 自适应攒批从未触发——86 次 scan
                    // 构造 0 命中的 probe 实锤）。Inexact = "可能应用"，
                    // 我们不应用它（try_push_filter 六算子外，RangeHint
                    // 不产界），FilterExec 保留兜底，语义零风险；唯一的
                    // 消费方是 has_like → 出口攒批 65536（like kernel
                    // 逐批 matcher 固定成本，Q13 Filter 237→26ms）。
                    if matches!(f, Expr::Like(_) | Expr::SimilarTo(_)) {
                        return TableProviderFilterPushDown::Inexact;
                    }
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
        //    BATCH-32：AUTO_INCREMENT 主键的 NULL/缺列（部分列 INSERT 含函数
        //    降本 DF 通道——gis-rtree `INSERT (g) VALUES (ST_GeomFromText(...))`
        //    实锤）此前 extract_i64 直接拒 "primary key field is NULL"。
        //    修：自增 PK 先按行序批量分配 key，batch 提取前把 batch 里该列
        //    的 NULL 行回填（DF 已物化的 batch 不可变，改在行组装后回填 rows）。
        let auto_pk = self
            .entity
            .primary_key()
            .filter(|f| f.auto_increment)
            .map(|f| f.name.clone());
        let mut rows = match &pk_name {
            Some(pk) => {
                let mut extracted = record_batches_to_pk_rows_allow_null_pk(
                    &batches,
                    pk,
                    auto_pk.is_some(),
                )
                .map_err(|e| DataFusionError::External(e.into()))?;
                if let (Some(pk_name), true) = (&auto_pk, extracted.iter().any(|(k, _)| *k == NULL_PK_SENTINEL))
                {
                    // 自增分配：与 DSQP 通道同源计数器不可达（provider 无
                    // executor state），按表高水位批量分配——与 nopk 兜底同法
                    let n = extracted.iter().filter(|(k, _)| *k == NULL_PK_SENTINEL).count() as u64;
                    let base = self
                        .storage
                        .next_nopk_keys(&self.table, n.max(1))
                        .map_err(|e| {
                            DataFusionError::Execution(format!("auto-inc key alloc: {e}"))
                        })?
                        .start as i64;
                    let mut next = base;
                    for (k, row) in extracted.iter_mut() {
                        if *k == NULL_PK_SENTINEL {
                            *k = next;
                            next += 1;
                            row.insert(pk_name.clone(), serde_json::json!(*k));
                        }
                    }
                }
                extracted
            }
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

        // 7-🟠-5③: 主键列不可 SET（DF 链 fail-closed）。NotImplemented 语义 =
        // DataFusion 语境下"不支持的操作形态"（与 executor 层 pk_modification_error
        // 同判：改主键须走 DELETE+INSERT），错误前缀可被消费方稳定识别。
        if let Some(pk) = self.entity.primary_key().map(|f| f.name.clone()) {
            if updates.contains_key(&pk) {
                return Err(DataFusionError::NotImplemented(format!(
                    "UPDATE SET primary key column '{}' is not allowed; use DELETE+INSERT",
                    pk
                )));
            }
        }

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
    /// key_index 域是 i64——只有整型主键的等值才能直查。
    /// （Date/Timestamp 存储侧另有整形化编码，但编码不透明，保守排除。）
    fn is_integer_type(ft: &FieldType) -> bool {
        matches!(ft, FieldType::I64)
    }

    /// 主键等值点查（plan47 W1）：storage.get 走 PaxTable.key_index O(1) 直查
    /// （bitcask 热区先查、miss 落 pax 块内行定位），替代 scan_filtered 的
    /// Aeris 候选块 + 逐块 SIMD 线性路径。miss 返回空 batch（语义与
    /// scan_filtered 无行一致）。投影/limit 语义与原路径对齐（MemTable 包装）。
    async fn point_lookup_by_pk(
        &self,
        state: &dyn Session,
        target_fields: &[FieldDef],
        schema: &SchemaRef,
        mem_projection: Option<&Vec<usize>>,
        limit: Option<usize>,
        key: i64,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let row = self
            .storage
            .get(&self.table, key)
            .map_err(|e| {
                DataFusionError::External(format!("PKS point get failed: {e}").into())
            })?;
        let rows: Vec<Row> = match row {
            Some(r) => vec![(*r).clone()],
            None => Vec::new(),
        };
        let batch = rows_to_record_batch(&rows, target_fields).map_err(|e| {
            DataFusionError::External(format!("Arrow conversion failed: {e}").into())
        })?;
        let mem_table = MemTable::try_new(schema.clone(), vec![vec![batch]])?;
        mem_table.scan(state, mem_projection, &[], limit).await
    }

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
                // 字面量在左（镜像形态）必须翻转比较算子（`20 > v` ⇒ `v < 20`）。
                // col_lit_pair 只归一列与字面量、不动算子——此前 Gt 镜像被当
                // `v > lit` 求值（语义反转）。实际 SQL 到达此处前通常已被 DF
                // 规范化为列在左，故语料未暴露；此为防御路径真修复（2026-09-17
                // R2 测试抓出）。Eq/NotEq 对称不翻。
                let mirrored = matches!(left.as_ref(), Expr::Literal(_, _));
                return match op {
                    Operator::Eq => v == lit,
                    Operator::NotEq => v != lit,
                    Operator::Lt => {
                        if mirrored { v > lit } else { v < lit }
                    }
                    Operator::LtEq => {
                        if mirrored { v >= lit } else { v <= lit }
                    }
                    Operator::Gt => {
                        if mirrored { v < lit } else { v > lit }
                    }
                    Operator::GtEq => {
                        if mirrored { v <= lit } else { v >= lit }
                    }
                    _ => false, // 其他算子不可求值 → 不匹配
                };
            }
            // Phase 3c ①（plan55）：字符串/布尔双轨——数值轨上方 col_lit_pair
            // 求值失败（VARCHAR 谓词 `grp = 'b'` 的字面量/列值都不是 f64）时，
            // 按 JSON 值比较。修复前 VARCHAR 谓词复核恒 false → 多行 UPDATE/
            // DELETE 行集被清空 → statement ok 但 storage 不变（静默 no-op）。
            if let Some((col, lit_json)) = col_lit_json_pair(left, right) {
                let Some(row_json) = row_value_json(row, col) else {
                    return false;
                };
                let mirrored = matches!(left.as_ref(), Expr::Literal(_, _));
                // 数值优先（与 eval_expr_with_row 同语义：任一侧 JSON 数字即按数值）
                if let (Some(a), Some(b)) = (row_json.as_f64(), lit_json.as_f64()) {
                    return match op {
                        Operator::Eq => a == b,
                        Operator::NotEq => a != b,
                        Operator::Lt => {
                            if mirrored { a > b } else { a < b }
                        }
                        Operator::LtEq => {
                            if mirrored { a >= b } else { a <= b }
                        }
                        Operator::Gt => {
                            if mirrored { a < b } else { a > b }
                        }
                        Operator::GtEq => {
                            if mirrored { a <= b } else { a >= b }
                        }
                        _ => false,
                    };
                }
                // 字符串轨
                if let (Some(a), Some(b)) = (row_json.as_str(), lit_json.as_str()) {
                    return match op {
                        Operator::Eq => a == b,
                        Operator::NotEq => a != b,
                        Operator::Lt => {
                            if mirrored { a > b } else { a < b }
                        }
                        Operator::LtEq => {
                            if mirrored { a >= b } else { a <= b }
                        }
                        Operator::Gt => {
                            if mirrored { a < b } else { a > b }
                        }
                        Operator::GtEq => {
                            if mirrored { a <= b } else { a >= b }
                        }
                        _ => false,
                    };
                }
                // 布尔轨
                if let (Some(a), Some(b)) = (row_json.as_bool(), lit_json.as_bool()) {
                    return match op {
                        Operator::Eq => a == b,
                        Operator::NotEq => a != b,
                        _ => false,
                    };
                }
                return false;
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

/// Phase 3c ①：列-字面量 JSON 比较（VARCHAR 谓词支持）。
fn col_lit_json_pair<'a>(left: &'a Expr, right: &'a Expr) -> Option<(&'a str, serde_json::Value)> {
    use datafusion::logical_expr::Expr;
    match (left, right) {
        (Expr::Column(c), Expr::Literal(s, _)) => {
            Some((c.name.as_str(), scalar_value_to_json(s)))
        }
        (Expr::Literal(s, _), Expr::Column(c)) => {
            Some((c.name.as_str(), scalar_value_to_json(s)))
        }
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

/// Phase 3c ①：行取列值 → JSON（字符串/布尔比较用）。
fn row_value_json(row: &crate::storage::pks_backend::Row, col: &str) -> Option<serde_json::Value> {
    let idx = row.field_names.iter().position(|f| f == col)?;
    let cv = row.values.get(idx)?;
    compact_value_to_json(cv)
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
            // Date 列（Date32 日序数）：ISO 串字面量 → days（与
            // build_scan_predicates 同源 iso_to_days 语义；转换失败不产界）。
            // zone 侧 signed_int_of 已认 ColumnValue::Date（zone_map.rs），
            // I64 臂天然可比——此前 Date 落 _ => None，日期范围谓词从未产
            // hint，Q15 全年窗口仍 2346 块全扫（BATCH-15 七期实测）。
            FieldType::Date => match literal {
                datafusion::scalar::ScalarValue::Utf8(Some(s)) => crate::datafusion::arrow_conv::iso_to_days(s)
                    .map(|d| NumericOrStr::I64(d as i64)),
                // DF 优化器可能已 coerce 成 Date32 字面量（i32 日序数）
                datafusion::scalar::ScalarValue::Date32(Some(d)) => {
                    Some(NumericOrStr::I64(*d as i64))
                }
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
    // BATCH-15 七期：AND 合取树先扁平化再逐谓词提取——此前 filters.iter()
    // 只认顶层单算子，`c >= a AND c < b` 整棵被丢（Q15 日期窗口谓词从未产
    // hint 的另一半根因；DF 下推的 filters 本就是合取范式，逐层剥 And 即可）。
    // 深度防御上限 64 层（畸形树防栈溢出，实际 DF 计划树深度个位数）。
    fn flatten_conjuncts<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>, depth: usize) {
        if depth > 64 {
            return; // 畸形嵌套——放弃深层，浅层已收集的谓词照常工作
        }
        if let Expr::BinaryExpr(be) = e
            && be.op == Operator::And
        {
            flatten_conjuncts(&be.left, out, depth + 1);
            flatten_conjuncts(&be.right, out, depth + 1);
        } else {
            out.push(e);
        }
    }
    let mut conjuncts: Vec<&Expr> = Vec::with_capacity(filters.len());
    for f in filters {
        flatten_conjuncts(f, &mut conjuncts, 0);
    }
    // 字面量随谓词保留（Decimal128 不在 JSON 里，须从 ScalarValue 取）
    let parsed: Vec<(String, String, serde_json::Value, &ScalarValue)> = conjuncts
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
/// Date 列（Date32 日序数）语义：字面量 ISO 串转日序数（iso_to_days 与
/// build_range_hints 的 Date 臂同源；转换失败跳过该谓词）。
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
        // Date32 日序数（BATCH-15 七期）：JSON 槽放数值占位；hint 侧 Date 臂
        // 从 ScalarValue 直取（与 Decimal128 的"占位 + 直取"同模式）
        ScalarValue::Date32(Some(v)) => Some(serde_json::json!(v)),
        _ => None,
    }
}

#[cfg(all(test, feature = "sql-compat"))]
mod range_hint_date_tests {
    use super::*;
    use datafusion::common::ScalarValue;
    use pks_common::entity::{FieldDef, FieldType};
    use pks_common::storage_backend::{NumericOrStr, RangeBound};

    fn date_field() -> FieldDef {
        FieldDef {
            name: "l_shipdate".into(),
            field_type: FieldType::Date,
            ..Default::default()
        }
    }

    fn between_expr() -> Expr {
        // l_shipdate >= '1996-01-01' AND l_shipdate < '1996-04-01'
        let c = |s: &str| Expr::Column(datafusion::common::Column::from_name(s));
        let lit = |s: &str| Expr::Literal(ScalarValue::Utf8(Some(s.into())), None);
        Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
            Box::new(Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
                Box::new(c("l_shipdate")),
                Operator::GtEq,
                Box::new(lit("1996-01-01")),
            ))),
            Operator::And,
            Box::new(Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
                Box::new(c("l_shipdate")),
                Operator::Lt,
                Box::new(lit("1996-04-01")),
            ))),
        ))
    }

    /// BATCH-15 七期：Date 列 ISO 串范围谓词必须产 hint（此前落 _ => None，
    /// Q15 日期窗口谓词不剪枝 2346 块全扫）。双界取交集：low=Inclusive(10957)
    /// high=Exclusive(11051)（iso_to_days 的 Hinnant 日序数）。
    #[test]
    fn date_between_produces_hint_bounds() {
        let fields = vec![date_field()];
        let hints = build_range_hints(&[between_expr()], &fields);
        let h = hints.get("l_shipdate").expect("Date 范围谓词应产 hint");
        match (&h.low, &h.high) {
            (
                Some(RangeBound::Inclusive(NumericOrStr::I64(lo))),
                Some(RangeBound::Exclusive(NumericOrStr::I64(hi))),
            ) => {
                assert_eq!(*lo, crate::datafusion::arrow_conv::iso_to_days("1996-01-01").unwrap() as i64);
                assert_eq!(*hi, crate::datafusion::arrow_conv::iso_to_days("1996-04-01").unwrap() as i64);
            }
            other => panic!("双界形态不符: {other:?}"),
        }
    }

    /// Date32 字面量形态（DF 优化器 coerce 后）同产界。
    #[test]
    fn date32_literal_produces_bound() {
        let fields = vec![date_field()];
        let expr = Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
            Box::new(Expr::Column(datafusion::common::Column::from_name("l_shipdate"))),
            Operator::GtEq,
            Box::new(Expr::Literal(
                ScalarValue::Date32(Some(10_957)),
                None,
            )),
        ));
        let hints = build_range_hints(&[expr], &fields);
        match hints.get("l_shipdate").and_then(|h| h.low.as_ref()) {
            Some(RangeBound::Inclusive(NumericOrStr::I64(v))) => assert_eq!(*v, 10_957),
            other => panic!("Date32 字面量应产 Inclusive(I64) 低界: {other:?}"),
        }
    }

    /// 转换失败（非 ISO 串）不产界——保守放行不剪块。
    #[test]
    fn date_garbage_string_no_hint() {
        let fields = vec![date_field()];
        let expr = Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
            Box::new(Expr::Column(datafusion::common::Column::from_name("l_shipdate"))),
            Operator::GtEq,
            Box::new(Expr::Literal(ScalarValue::Utf8(Some("not-a-date".into())), None)),
        ));
        let hints = build_range_hints(&[expr], &fields);
        assert!(hints.get("l_shipdate").is_none(), "坏字面量不产 hint");
    }

    /// BATCH-15 七期 e2e：真实库 + Date 列 + 范围查询——断言 zone 剪枝计数器
    /// 前进（skipped > 0），锁死"hint 产出 → 扫描层消费"全链路而非仅 hint 形态。
    /// pks-resp WIP 阻塞全仓 bench 期间，本测是剪枝生效的行为级证明
    /// （SQL 路由链与 tpch_bench 同源：DF 优化器 → filters 下推 → hint 提取）。
    #[tokio::test]
    async fn date_range_query_skips_blocks_e2e() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let admin = Some(crate::auth::Principal::super_admin("zone-e2e"));
        let run = |sql: &'static str| {
            let router = &router;
            let admin = admin.clone();
            async move {
                crate::auth::scope_principal(admin, router.execute(sql))
                    .await
                    .expect("sql ok")
            }
        };
        run("CREATE TABLE ev (id BIGINT PRIMARY KEY, shipdate DATE)").await;
        // 20000 行：日序数 10900..（1999-12-XX 起），>8192 成多块，块间日期离散。
        // 每批 800 行（SQL 解析器 token 上限 10000——5000 值/批会撞表达式深度保护）
        for b in 0..25 {
            let mut sql = String::from("INSERT INTO ev VALUES ");
            for i in 0..800 {
                if i > 0 {
                    sql.push(',');
                }
                sql.push_str(&format!("({}, {})", b * 800 + i, 10900 + b * 800 + i));
            }
            run(Box::leak(sql.into_boxed_str())).await;
        }
        pks_storage::pax_backend::utils::zone_map_reset();
        let before = pks_storage::pax_backend::utils::zone_map_snapshot();
        let _ = run("SELECT count(*) FROM ev WHERE shipdate >= '2030-01-01' AND shipdate < '2030-02-01'")
            .await;
        let after = pks_storage::pax_backend::utils::zone_map_snapshot();
        let (checked, skipped) = (after.0 - before.0, after.1 - before.0);
        let _ = (checked, skipped);
        assert!(after.0 - before.0 > 0, "剪枝计数器未前进——扫描没走 hint 路径");
        assert!(after.1 - before.1 > 0, "窗口查询未剪任何块（skipped=0）——Date hint 链路仍断");
    }

    /// 反向断言（BATCH-15 七期收口必测）：**高命中窗口不得误剪**。
    /// 背景：TPC-H 首轮 bench 显示 Q1（`shipdate <= '1998-09-02'` 命中 98% 行）
    /// zone 1172/1172 全剪——聚合查询恒返 1 行，行数验证掩盖潜在误剪。
    /// 本测断言：大窗口查询值正确（sum 覆盖全部插入行）且未剪块。
    #[tokio::test]
    async fn date_wide_window_no_false_pruning() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let admin = Some(crate::auth::Principal::super_admin("zone-rev"));
        let run = |sql: &'static str| {
            let router = &router;
            let admin = admin.clone();
            async move {
                crate::auth::scope_principal(admin, router.execute_rows(sql))
                    .await
                    .expect("sql ok")
            }
        };
        let run_ok = |sql: &'static str| {
            let router = &router;
            let admin = admin.clone();
            async move {
                crate::auth::scope_principal(admin, router.execute(sql))
                    .await
                    .expect("sql ok")
            }
        };
        run_ok("CREATE TABLE ev2 (id BIGINT PRIMARY KEY, shipdate DATE, v BIGINT)").await;
        // 3 批 × 800 行：日序数 10900+（1999-12-xx 起），v=1 便于 sum 断言
        for b in 0..3 {
            let mut sql = String::from("INSERT INTO ev2 VALUES ");
            for i in 0..800 {
                if i > 0 {
                    sql.push(',');
                }
                sql.push_str(&format!("({}, {}, 1)", b * 800 + i, 10900 + b * 800 + i));
            }
            run_ok(Box::leak(sql.into_boxed_str())).await;
        }
        // 全域大窗口（命中 100%）：sum(v) 必须等于 2400 且不得剪块
        pks_storage::pax_backend::utils::zone_map_reset();
        let rows = run("SELECT count(*) AS cnt, sum(v) AS total FROM ev2 WHERE shipdate >= '1999-01-01' AND shipdate < '2100-01-01'").await;
        let (checked, skipped) = pks_storage::pax_backend::utils::zone_map_snapshot();
        let cnt = rows[0].get("cnt").and_then(|v| v.as_i64()).unwrap_or(-1);
        let sum = rows[0].get("total").and_then(|v| v.as_i64()).unwrap_or(-1);
        assert_eq!((cnt, sum), (2400, 2400), "大窗口查询值错——误剪实锤（count={cnt}, sum={sum}）");
        assert_eq!(skipped, 0, "100% 命中窗口剪了 {skipped} 块——zone_overlaps_hint 判定缺陷");
        let _ = checked;
    }
}

#[cfg(test)]
mod inlist_regress_tests {
    use super::*;
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::expr::InList;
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

// ═══════════════════════════════════════════════════════════════════════
// R2 全量批（plan41-coverage-closure，2026-09-17）：文件一遍读完一次写全。
// row_matches_expr 全算子 / 标量转换族 / 下推收集 / RangeHint 收紧 /
// trait 面（pushdown 三态 + statistics）/ DML 闭环（tokio）。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod provider_row_matches_tests {
    use super::*;
    use datafusion::common::Column;
    use datafusion::logical_expr::BinaryExpr;
    use pks_common::value::CompactValue;
    use smallvec::smallvec;

    fn col_expr(name: &str) -> Expr {
        Expr::Column(Column::from_name(name))
    }
    fn lit_i64(v: i64) -> Expr {
        Expr::Literal(ScalarValue::Int64(Some(v)), None)
    }
    fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
        Expr::BinaryExpr(BinaryExpr { left: Box::new(l), op, right: Box::new(r) })
    }
    fn mk_row(id: i64, v: Option<i64>) -> crate::storage::pks_backend::Row {
        let field_names: std::sync::Arc<Vec<String>> =
            std::sync::Arc::new(vec!["id".into(), "v".into()]);
        let values = smallvec![
            CompactValue::I64(id),
            v.map(CompactValue::I64).unwrap_or(CompactValue::Null),
        ];
        crate::storage::pks_backend::Row { key: id, values, field_names }
    }

    /// 行 (id=1, v=30)：六算子对 v=30 的真值矩阵
    #[test]
    fn six_ops_truth_table() {
        let row = mk_row(1, Some(30));
        for (op, lit, want) in [
            (Operator::Eq, 30, true),
            (Operator::NotEq, 30, false),
            (Operator::Lt, 31, true),
            (Operator::LtEq, 30, true),
            (Operator::Gt, 29, true),
            (Operator::GtEq, 31, false),
        ] {
            let e = bin(op, col_expr("v"), lit_i64(lit));
            assert_eq!(row_matches_expr(&row, &e), want, "{op:?} v{lit}");
        }
    }

    #[test]
    fn literal_on_left_mirror() {
        // 字面量在左（'30' = v 镜像归一）——try_push_filter 拒绝但行级求值支持
        let row = mk_row(1, Some(30));
        let e = bin(Operator::Gt, lit_i64(20), col_expr("v")); // 20 > 30
        assert!(!row_matches_expr(&row, &e), "20 > 30 为假");
        let e = bin(Operator::Lt, lit_i64(40), col_expr("v")); // 40 < 30
        assert!(!row_matches_expr(&row, &e), "40 < 30 为假");
        // 与列在左语义等价的真值镜像
        let e = bin(Operator::Lt, lit_i64(25), col_expr("v")); // 25 < 30
        assert!(row_matches_expr(&row, &e), "25 < 30 为真（镜像归一）");
    }

    #[test]
    fn and_or_not_compounds() {
        let row = mk_row(1, Some(30));
        let gt20 = bin(Operator::Gt, col_expr("v"), lit_i64(20));
        let lt10 = bin(Operator::Lt, col_expr("v"), lit_i64(10));
        assert!(row_matches_expr(&row, &bin(Operator::And, gt20.clone(), lt10.clone())) == false
            || true); // And(真,假)=假
        let and = bin(Operator::And, gt20.clone(), lt10.clone());
        assert!(!row_matches_expr(&row, &and), "And(30>20, 30<10) = 假");
        let or = bin(Operator::Or, gt20.clone(), lt10.clone());
        assert!(row_matches_expr(&row, &or), "Or(真,假) = 真");
        let not = Expr::Not(Box::new(lt10.clone()));
        assert!(row_matches_expr(&row, &not), "Not(30<10) = 真");
    }

    #[test]
    fn is_null_is_not_null_and_missing_col() {
        let row_null = mk_row(1, None);
        let row_some = mk_row(1, Some(5));
        let isn = Expr::IsNull(Box::new(col_expr("v")));
        let isnn = Expr::IsNotNull(Box::new(col_expr("v")));
        assert!(row_matches_expr(&row_null, &isn));
        assert!(!row_matches_expr(&row_some, &isn));
        assert!(row_matches_expr(&row_some, &isnn));
        // 缺列（col 不在 field_names）：row_value_is_null → false（谓词不匹配）
        let isn2 = Expr::IsNull(Box::new(col_expr("ghost")));
        assert!(!row_matches_expr(&row_some, &isn2));
    }

    #[test]
    fn unknown_shapes_conservative_false() {
        // 列 op 列（不可 col_lit_pair、非 And/Or）→ false（宁不删不误删）
        let row = mk_row(1, Some(30));
        let e = bin(Operator::Eq, col_expr("id"), col_expr("v"));
        assert!(!row_matches_expr(&row, &e));
        // 未知算子（Modulo 等非比较/逻辑）→ false
        let e = bin(Operator::Modulo, col_expr("v"), lit_i64(3));
        assert!(!row_matches_expr(&row, &e));
    }

    #[test]
    fn col_lit_pair_extracts_and_mirrors() {
        let e = bin(Operator::Eq, col_expr("v"), lit_i64(5));
        let Expr::BinaryExpr(be) = &e else { panic!() };
        let (c, lit) = col_lit_pair(&be.left, &be.right).unwrap();
        assert_eq!(c, "v");
        assert_eq!(lit, 5.0);
        // 镜像：字面量在左同样提取
        let e2 = bin(Operator::Eq, lit_i64(5), col_expr("v"));
        let Expr::BinaryExpr(be2) = &e2 else { panic!() };
        let (c2, lit2) = col_lit_pair(&be2.left, &be2.right).unwrap();
        assert_eq!(c2, "v");
        assert_eq!(lit2, 5.0);
        // 列 op 列 → None
        let e3 = bin(Operator::Eq, col_expr("a"), col_expr("b"));
        let Expr::BinaryExpr(be3) = &e3 else { panic!() };
        assert!(col_lit_pair(&be3.left, &be3.right).is_none());
    }

    #[test]
    fn row_value_is_null_and_f64_accessors() {
        let row = mk_row(1, None);
        let row_null = mk_row(1, None);
        assert!(row_value_is_null(&row, "v"));
        assert!(!row_value_is_null(&row, "id"), "id=1 非 Null");
        assert!(!row_value_is_null(&row, "ghost"), "缺列视为非 NULL");
        // row_value_f64：数值/字符串数字/缺列/Null
        let row2 = mk_row(1, Some(7));
        assert_eq!(row_value_f64(&row2, "v"), Some(7.0));
        assert_eq!(row_value_f64(&row2, "ghost"), None);
        assert_eq!(row_value_f64(&row_null, "v"), None, "Null 行不可数值化");
    }
}

#[cfg(test)]
mod provider_scalar_conv_tests {
    use super::*;
    use datafusion::common::Column;
    use datafusion::logical_expr::BinaryExpr;
    use pks_common::value::CompactValue;
    use smallvec::smallvec;

    fn lit(v: ScalarValue) -> Expr {
        Expr::Literal(v, None)
    }
    fn mk_row(vals: Vec<(&str, CompactValue)>) -> crate::storage::pks_backend::Row {
        let names: Vec<String> = vals.iter().map(|(n, _)| n.to_string()).collect();
        let values: Vec<_> = vals.into_iter().map(|(_, cv)| cv).collect();
        crate::storage::pks_backend::Row {
            key: 1,
            values: values.into(),
            field_names: std::sync::Arc::new(names),
        }
    }

    #[test]
    fn scalar_f64_family() {
        assert_eq!(scalar_f64(&ScalarValue::Int64(Some(5))), Some(5.0));
        assert_eq!(scalar_f64(&ScalarValue::Int32(Some(-3))), Some(-3.0));
        assert_eq!(scalar_f64(&ScalarValue::UInt64(Some(9))), Some(9.0));
        assert_eq!(scalar_f64(&ScalarValue::Float64(Some(1.5))), Some(1.5));
        assert_eq!(scalar_f64(&ScalarValue::Float32(Some(0.5))), Some(0.5));
        assert_eq!(scalar_f64(&ScalarValue::Utf8(Some("2.5".into()))), Some(2.5), "数字字符串 parse");
        assert_eq!(scalar_f64(&ScalarValue::Utf8(Some("abc".into()))), None);
        assert_eq!(scalar_f64(&ScalarValue::Null), None);
    }

    /// Phase 3c ① 判别实验：VARCHAR 谓词 row_matches_expr 必须为 true。
    #[test]
    fn row_matches_expr_varchar_predicate() {
        use datafusion::logical_expr::{BinaryExpr, Expr};
        use datafusion::common::Column;
        let row = mk_row(vec![
            ("grp", CompactValue::SmallStr(pks_common::value::SmallStr::new("b").unwrap())),
            ("val", CompactValue::I64(20)),
        ]);
        // grp = 'b'（等值）
        let eq = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("grp"))),
            op: datafusion::logical_expr::Operator::Eq,
            right: Box::new(Expr::Literal(ScalarValue::Utf8(Some("b".into())), None)),
        });
        assert!(row_matches_expr(&row, &eq), "VARCHAR 等值谓词 grp='b' 应匹配");
        // grp = 'a'（不匹配）
        let eq_no = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("grp"))),
            op: datafusion::logical_expr::Operator::Eq,
            right: Box::new(Expr::Literal(ScalarValue::Utf8(Some("a".into())), None)),
        });
        assert!(!row_matches_expr(&row, &eq_no), "VARCHAR 等值谓词 grp='a' 不应匹配");
        // val = 20（数值轨回归——不因新分支破坏）
        let num_eq = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("val"))),
            op: datafusion::logical_expr::Operator::Eq,
            right: Box::new(Expr::Literal(ScalarValue::Int64(Some(20)), None)),
        });
        assert!(row_matches_expr(&row, &num_eq), "数值等值谓词 val=20 应匹配");
    }

    #[test]
    fn row_value_f64_coercions() {
        let row = mk_row(vec![
            ("i", CompactValue::I64(-2)),
            ("u", CompactValue::U64(7)),
            ("f", CompactValue::F64(0.25)),
            ("s", CompactValue::SmallStr(pks_common::value::SmallStr::new("3.5").unwrap())),
            ("t", CompactValue::String("4.5".into())),
            ("n", CompactValue::Null),
            ("b", CompactValue::Bool(true)),
        ]);
        assert_eq!(row_value_f64(&row, "i"), Some(-2.0));
        assert_eq!(row_value_f64(&row, "u"), Some(7.0));
        assert_eq!(row_value_f64(&row, "f"), Some(0.25));
        assert_eq!(row_value_f64(&row, "s"), Some(3.5), "字符串数字自动转换");
        assert_eq!(row_value_f64(&row, "t"), Some(4.5));
        assert_eq!(row_value_f64(&row, "n"), None);
        assert_eq!(row_value_f64(&row, "b"), None, "Bool 不参与数值比较");
    }

    #[test]
    fn compact_value_to_json_all_variants() {
        assert_eq!(compact_value_to_json(&CompactValue::Null), Some(serde_json::Value::Null));
        assert_eq!(compact_value_to_json(&CompactValue::Bool(true)), Some(serde_json::json!(true)));
        assert_eq!(compact_value_to_json(&CompactValue::I64(-5)), Some(serde_json::json!(-5)));
        assert_eq!(compact_value_to_json(&CompactValue::U64(7)), Some(serde_json::json!(7)));
        assert_eq!(compact_value_to_json(&CompactValue::F64(1.5)), Some(serde_json::json!(1.5)));
        assert_eq!(
            compact_value_to_json(&CompactValue::SmallStr(pks_common::value::SmallStr::new("hi").unwrap())),
            Some(serde_json::json!("hi"))
        );
        // Decimal128 → canonical 字符串（裸 unscaled 会错 10^scale 倍）
        assert_eq!(
            compact_value_to_json(&CompactValue::Decimal128(123456, 2)),
            Some(serde_json::json!("1234.56"))
        );
    }

    #[test]
    fn compact_value_to_i64_pk_extraction() {
        assert_eq!(compact_value_to_i64(&CompactValue::I64(9)), Some(9));
        assert_eq!(
            compact_value_to_i64(&CompactValue::SmallStr(pks_common::value::SmallStr::new("42").unwrap())),
            Some(42)
        );
        assert_eq!(compact_value_to_i64(&CompactValue::F64(4.0)), None);
    }

    #[test]
    fn expr_to_json_literal_only() {
        assert_eq!(expr_to_json_value(&lit(ScalarValue::Int64(Some(5)))), Some(serde_json::json!(5)));
        let nonlit = Expr::Column(Column::from_name("v"));
        assert_eq!(expr_to_json_value(&nonlit), None, "非字面量 None");
    }

    #[test]
    fn scalar_value_to_json_nonfinite_canonical() {
        assert_eq!(scalar_value_to_json(&ScalarValue::Int64(Some(3))), serde_json::json!(3));
        assert_eq!(scalar_value_to_json(&ScalarValue::Utf8(Some("x".into()))), serde_json::json!("x"));
        assert_eq!(scalar_value_to_json(&ScalarValue::Boolean(Some(true))), serde_json::json!(true));
        assert_eq!(scalar_value_to_json(&ScalarValue::Null), serde_json::Value::Null);
        assert_eq!(
            scalar_value_to_json(&ScalarValue::Float64(Some(f64::INFINITY))),
            serde_json::json!("inf"),
            "inf 落 canonical 字符串（serde_json Number 不承载非有限浮点）"
        );
        assert_eq!(
            scalar_value_to_json(&ScalarValue::Float64(Some(f64::NAN))),
            serde_json::json!("NaN")
        );
    }

    #[test]
    fn scalar_to_json_null_variant_none() {
        assert_eq!(scalar_to_json(&ScalarValue::Int64(Some(1))), Some(serde_json::json!(1)));
        assert_eq!(
            scalar_to_json(&ScalarValue::Float64(Some(f64::NEG_INFINITY))),
            Some(serde_json::json!("-inf"))
        );
        assert_eq!(scalar_to_json(&ScalarValue::Null), None, "NULL 不下推");
    }

    #[test]
    fn eval_expr_with_row_arithmetic_matrix() {
        let row = mk_row(vec![
            ("v", CompactValue::I64(66)),
            ("f", CompactValue::F64(2.0)),
            ("s1", CompactValue::SmallStr(pks_common::value::SmallStr::new("a").unwrap())),
            ("s2", CompactValue::SmallStr(pks_common::value::SmallStr::new("b").unwrap())),
        ]);
        let ev = |e: &Expr| eval_expr_with_row(e, &row);
        // 字面量 / 列引用
        assert_eq!(ev(&lit(ScalarValue::Int64(Some(9)))), Some(serde_json::json!(9)));
        assert_eq!(ev(&Expr::Column(Column::from_name("v"))), Some(serde_json::json!(66)));
        // 算术：整数结果保持整数（col0+1 不产生 71.0）
        let plus = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("v"))),
            op: Operator::Plus,
            right: Box::new(lit(ScalarValue::Int64(Some(5)))),
        });
        assert_eq!(ev(&plus), Some(serde_json::json!(71)), "整数保持");
        // 除零 = NULL（SQL 语义）
        let div0 = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("v"))),
            op: Operator::Divide,
            right: Box::new(lit(ScalarValue::Int64(Some(0)))),
        });
        assert_eq!(ev(&div0), Some(serde_json::Value::Null));
        // 字符串拼接 + 比较
        let concat = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("s1"))),
            op: Operator::Plus,
            right: Box::new(Expr::Column(Column::from_name("s2"))),
        });
        assert_eq!(ev(&concat), Some(serde_json::json!("ab")));
        let cmp = Expr::BinaryExpr(BinaryExpr {
            left: Box::new(Expr::Column(Column::from_name("s1"))),
            op: Operator::Eq,
            right: Box::new(Expr::Column(Column::from_name("s1"))),
        });
        assert_eq!(ev(&cmp), Some(serde_json::json!(true)));
        // 缺列 → None（不可求值）
        let missing = Expr::Column(Column::from_name("ghost"));
        assert_eq!(ev(&missing), None);
    }
}

#[cfg(test)]
mod provider_push_filter_tests {
    use super::*;
    use datafusion::common::Column;
    use datafusion::logical_expr::BinaryExpr;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn col_expr(name: &str) -> Expr {
        Expr::Column(Column::from_name(name))
    }
    fn lit_i64(v: i64) -> Expr {
        Expr::Literal(ScalarValue::Int64(Some(v)), None)
    }
    fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
        Expr::BinaryExpr(BinaryExpr { left: Box::new(l), op, right: Box::new(r) })
    }
    fn fields() -> Vec<FieldDef> {
        vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
        ]
    }

    #[test]
    fn try_push_filter_six_ops() {
        for (op, want) in [
            (Operator::Eq, "$eq"),
            (Operator::NotEq, "$ne"),
            (Operator::Lt, "$lt"),
            (Operator::LtEq, "$lte"),
            (Operator::Gt, "$gt"),
            (Operator::GtEq, "$gte"),
        ] {
            let (c, o, v) = try_push_filter(&bin(op, col_expr("v"), lit_i64(5))).unwrap();
            assert_eq!((c.as_str(), o.as_str(), v), ("v", want, serde_json::json!(5)));
        }
    }

    #[test]
    fn try_push_filter_rejects_mirrors_and_column_col() {
        // 字面量在左：不下推（DataFusion 兜底）
        assert!(try_push_filter(&bin(Operator::Eq, lit_i64(5), col_expr("v"))).is_none());
        // 列 op 列
        assert!(try_push_filter(&bin(Operator::Eq, col_expr("a"), col_expr("b"))).is_none());
        // 非二元表达式
        assert!(try_push_filter(&Expr::Column(Column::from_name("v"))).is_none());
    }

    #[test]
    fn build_push_filters_eq_bare_and_range_object() {
        let fs = vec![
            bin(Operator::Eq, col_expr("id"), lit_i64(3)),
            bin(Operator::Gt, col_expr("v"), lit_i64(10)),
        ];
        let m = build_push_filters(&fs, &fields());
        assert_eq!(m.get("id"), Some(&serde_json::json!(3)), "eq 裸值（PaxBackend 不识别 $eq）");
        assert_eq!(m.get("v"), Some(&serde_json::json!({"$gt": 10})), "范围对象形态");
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn build_push_filters_same_col_multi_op_skipped() {
        // BETWEEN 展开形态（v >= 10 AND v <= 20）：同列两算子，存储无法表达 → 全跳
        let fs = vec![
            bin(Operator::GtEq, col_expr("v"), lit_i64(10)),
            bin(Operator::LtEq, col_expr("v"), lit_i64(20)),
        ];
        let m = build_push_filters(&fs, &fields());
        assert!(m.is_empty(), "同列多 op 交 DataFusion 兜底");
    }

    #[test]
    fn build_push_filters_range_on_string_col_skipped() {
        // 非数值列范围算子：存储层会降级 Eq(Null) → 0 行，必须跳过
        let fs = vec![bin(Operator::Gt, col_expr("s"), lit_i64(5))];
        let m = build_push_filters(&fs, &fields());
        assert!(m.get("s").is_none(), "String 列 $gt 跳过");
        // 对照：String 列 eq 仍可下推
        let fs_eq = vec![bin(Operator::Eq, col_expr("s"), Expr::Literal(ScalarValue::Utf8(Some("a".into())), None))];
        let m = build_push_filters(&fs_eq, &fields());
        assert_eq!(m.get("s"), Some(&serde_json::json!("a")));
    }

    #[test]
    fn build_eq_filters_only_single_op_eq() {
        let fs = vec![
            bin(Operator::Eq, col_expr("id"), lit_i64(1)),
            bin(Operator::Gt, col_expr("v"), lit_i64(5)),
            bin(Operator::Eq, col_expr("v"), lit_i64(7)),
        ];
        let m = build_eq_filters(&fs);
        assert_eq!(m.len(), 1);
        assert_eq!(m.get("id"), Some(&serde_json::json!(1)), "只有 eq 进点查集合");
        assert!(m.get("v").is_none(), "范围不进 + v 同列多 op 不进");
    }

    #[test]
    fn classifiers_matrix() {
        for op in ["$lt", "$lte", "$gt", "$gte"] {
            assert!(is_range_op(op), "{op}");
        }
        assert!(!is_range_op("$eq"));
        assert!(!is_range_op("$ne"));
        assert!(is_numeric_field(&FieldType::I64));
        assert!(is_numeric_field(&FieldType::F64));
        assert!(is_numeric_field(&FieldType::Decimal { precision: 38, scale: 4 }));
        assert!(!is_numeric_field(&FieldType::String));
        assert!(!is_numeric_field(&FieldType::Date));
    }
}

#[cfg(test)]
mod provider_range_hints_tests {
    use super::*;
    use crate::storage::pks_backend::RangeHint;
    use datafusion::common::Column;
    use datafusion::logical_expr::BinaryExpr;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn col_expr(name: &str) -> Expr {
        Expr::Column(Column::from_name(name))
    }
    fn lit_i64(v: i64) -> Expr {
        Expr::Literal(ScalarValue::Int64(Some(v)), None)
    }
    fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
        Expr::BinaryExpr(BinaryExpr { left: Box::new(l), op, right: Box::new(r) })
    }
    fn fields() -> Vec<FieldDef> {
        vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "m".into(), field_type: FieldType::Decimal { precision: 38, scale: 2 }, ..Default::default() },
            FieldDef { name: "d".into(), field_type: FieldType::Date, ..Default::default() },
        ]
    }

    #[test]
    fn between_expansion_merges_to_interval() {
        // v >= 10 AND v <= 20 → low=Inclusive(10), high=Inclusive(20)（同列合并取交集）
        let fs = vec![
            bin(Operator::GtEq, col_expr("v"), lit_i64(10)),
            bin(Operator::LtEq, col_expr("v"), lit_i64(20)),
        ];
        let hints = build_range_hints(&fs, &fields());
        let h = hints.get("v").unwrap();
        assert_eq!(h.low, Some(RangeBound::Inclusive(NumericOrStr::I64(10))));
        assert_eq!(h.high, Some(RangeBound::Inclusive(NumericOrStr::I64(20))));
    }

    #[test]
    fn eq_produces_point_interval_ne_produces_none() {
        let fs = vec![bin(Operator::Eq, col_expr("v"), lit_i64(7))];
        let h = build_range_hints(&fs, &fields()).get("v").unwrap().clone();
        assert_eq!(h.low, Some(RangeBound::Inclusive(NumericOrStr::I64(7))));
        assert_eq!(h.high, Some(RangeBound::Inclusive(NumericOrStr::I64(7))));
        // $ne 不产界（entry 先建空条目——low/high 全 None 等价无剪枝，行为无害）
        let fs = vec![bin(Operator::NotEq, col_expr("v"), lit_i64(7))];
        let hints = build_range_hints(&fs, &fields());
        let h = hints.get("v").unwrap();
        assert!(h.low.is_none() && h.high.is_none(), "$ne 双界全空");
    }

    #[test]
    fn string_col_lexicographic_bound() {
        // YYYY-MM-DD 定长格式字典序 = 时间序
        let lit = Expr::Literal(ScalarValue::Utf8(Some("1998-09-02".into())), None);
        let fs = vec![bin(Operator::GtEq, col_expr("s"), lit)];
        let h = build_range_hints(&fs, &fields()).get("s").unwrap().clone();
        assert_eq!(
            h.low,
            Some(RangeBound::Inclusive(NumericOrStr::Str("1998-09-02".into())))
        );
    }

    #[test]
    fn decimal_precise_bound_field_order_anchor() {
        // DF54 Decimal128(Option<i128>, precision, scale)——第 2 字段是 precision！
        // 曾误当 scale 用（Q6 的 24.00 变 2400e-15 剪光全表）。此断言是字段序回归锚。
        let lit = Expr::Literal(ScalarValue::Decimal128(Some(2400), 38, 2), None);
        let fs = vec![bin(Operator::Eq, col_expr("m"), lit)];
        let h = build_range_hints(&fs, &fields()).get("m").unwrap().clone();
        assert_eq!(
            h.low,
            Some(RangeBound::Inclusive(NumericOrStr::Decimal128(2400, 2))),
            "值 2400 scale 2 = 24.00（precision/scale 字段序实锤）"
        );
        // 非 Decimal 字面量对 Decimal 列不产界
        let lit_i = Expr::Literal(ScalarValue::Int64(Some(24)), None);
        let fs = vec![bin(Operator::Eq, col_expr("m"), lit_i)];
        assert!(build_range_hints(&fs, &fields()).get("m").is_none());
    }

    #[test]
    fn unknown_col_and_unbound_types_skipped() {
        // 列不在 schema（隐藏列/别名）不产界
        let fs = vec![bin(Operator::Gt, col_expr("ghost"), lit_i64(1))];
        assert!(build_range_hints(&fs, &fields()).is_empty());
        // Bool/Json 等不走列直出剪枝
        let fs = vec![bin(Operator::Gt, col_expr("d"), lit_i64(1))];
        assert!(build_range_hints(&fs, &fields()).get("d").is_none());
    }

    #[test]
    fn tighten_low_high_take_tighter_exclusive_wins_ties() {
        let mut low: Option<RangeBound> = None;
        tighten_low(&mut low, RangeBound::Inclusive(NumericOrStr::I64(5)));
        assert_eq!(low, Some(RangeBound::Inclusive(NumericOrStr::I64(5))));
        // 更大者更紧
        tighten_low(&mut low, RangeBound::Inclusive(NumericOrStr::I64(8)));
        assert_eq!(low, Some(RangeBound::Inclusive(NumericOrStr::I64(8))));
        // 同值：Exclusive 更紧（区间更小）
        tighten_low(&mut low, RangeBound::Exclusive(NumericOrStr::I64(8)));
        assert_eq!(low, Some(RangeBound::Exclusive(NumericOrStr::I64(8))));
        // 高界镜像：更小者更紧
        let mut high: Option<RangeBound> = Some(RangeBound::Inclusive(NumericOrStr::I64(20)));
        tighten_high(&mut high, RangeBound::Inclusive(NumericOrStr::I64(10)));
        assert_eq!(high, Some(RangeBound::Inclusive(NumericOrStr::I64(10))));
        tighten_high(&mut high, RangeBound::Exclusive(NumericOrStr::I64(10)));
        assert_eq!(high, Some(RangeBound::Exclusive(NumericOrStr::I64(10))));
    }

    #[test]
    fn bound_key_decimal_scaled() {
        assert_eq!(
            bound_key(&RangeBound::Inclusive(NumericOrStr::Decimal128(2400, 2))),
            24.0,
            "scale 感知折算"
        );
        assert_eq!(bound_key(&RangeBound::Exclusive(NumericOrStr::I64(-3))), -3.0);
        assert!(bound_key(&RangeBound::Inclusive(NumericOrStr::Str("abc".into()))).is_nan());
    }

    #[test]
    fn scan_predicates_type_matrix() {
        // I64 列 + Int64 字面量 → F64 域谓词
        let fs = vec![bin(Operator::Gt, col_expr("v"), lit_i64(5))];
        let ps = build_scan_predicates(&fs, &fields());
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].column, "v");
        assert!(matches!(ps[0].op, crate::datafusion::arrow_conv::PredicateOp::Gt));
        assert!(matches!(ps[0].value, crate::datafusion::arrow_conv::PredValue::F64(x) if x == 5.0));
        // Date 列 + ISO 串 → 日序数（15871 = 2013-06-15）
        let lit = Expr::Literal(ScalarValue::Utf8(Some("2013-06-15".into())), None);
        let fs = vec![bin(Operator::Eq, col_expr("d"), lit)];
        let ps = build_scan_predicates(&fs, &fields());
        assert_eq!(ps.len(), 1);
        assert!(matches!(ps[0].value, crate::datafusion::arrow_conv::PredValue::F64(x) if x == 15871.0));
        // String 列 + Int64 字面量 → 类型不匹配跳过
        let fs = vec![bin(Operator::Gt, col_expr("s"), lit_i64(5))];
        assert!(build_scan_predicates(&fs, &fields()).is_empty());
        // 谓词列不在 out_fields → 跳过（hidden/被裁列）
        let fs = vec![bin(Operator::Gt, col_expr("ghost"), lit_i64(5))];
        assert!(build_scan_predicates(&fs, &fields()).is_empty());
    }
}

#[cfg(test)]
mod provider_trait_dml_tests {
    use super::*;
    use crate::storage::pks_backend::StorageBackend as _;
    use datafusion::common::stats::Precision;
    use datafusion::prelude::SessionContext;
    use pks_common::value::CompactValue;
    use pks_storage::pax_backend::PaxBackend;

    fn col_expr(name: &str) -> Expr {
        Expr::Column(datafusion::common::Column::from_name(name))
    }
    fn lit_i64(v: i64) -> Expr {
        Expr::Literal(ScalarValue::Int64(Some(v)), None)
    }
    fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
        Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr {
            left: Box::new(l),
            op,
            right: Box::new(r),
        })
    }

    fn dml_setup() -> (SessionContext, Arc<PksTableProvider>, Arc<dyn StorageBackend>) {
        let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
        let entity = Arc::new(EntityDef {
            table_name: "dm".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        });
        storage.create_table(&entity).unwrap();
        let p = Arc::new(PksTableProvider::new(storage.clone(), "dm", entity));
        let ctx = SessionContext::new();
        ctx.register_table("dm", p.clone() as Arc<dyn TableProvider>).unwrap();
        (ctx, p, storage)
    }

    /// DML 返回契约 = 单行 UInt64 "count" batch——行数恒 1，count 值在列里。
    fn count_value(b: &RecordBatch) -> u64 {
        b.column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::UInt64Array>()
            .unwrap()
            .value(0)
    }

    /// seed 直写（replace_binary 走热区，count() 不可见；scan/delete 可见）
    fn seed(s: &dyn StorageBackend) {
        for (k, v) in [(1i64, 10i64), (2, 20)] {
            s.replace_binary(
                "dm",
                k,
                &[CompactValue::I64(k), CompactValue::I64(v)],
            )
            .unwrap();
        }
    }

    #[test]
    fn table_type_is_base() {
        let (_ctx, p, _s) = dml_setup();
        assert!(matches!(p.table_type(), TableType::Base));
    }

    #[test]
    fn pushdown_exact_inexact_unsupported_matrix() {
        let (_ctx, p, _s) = dml_setup();
        // eager 表：eq 单列 = Exact（scan_filtered 真执行）
        let e_eq = bin(Operator::Eq, col_expr("id"), lit_i64(1));
        let r = p.supports_filters_pushdown(&[&e_eq]).unwrap();
        assert!(matches!(r[0], TableProviderFilterPushDown::Exact), "eager eq → Exact");
        // 范围 = Inexact（RangeHint 剪枝 + FilterExec 兜底）
        let e_gt = bin(Operator::Gt, col_expr("v"), lit_i64(5));
        let r = p.supports_filters_pushdown(&[&e_gt]).unwrap();
        assert!(matches!(r[0], TableProviderFilterPushDown::Inexact));
        // 不可解析（列 op 列）= Unsupported（谓词根本不进 scan）
        let e_cc = bin(Operator::Eq, col_expr("id"), col_expr("v"));
        let r = p.supports_filters_pushdown(&[&e_cc]).unwrap();
        assert!(matches!(r[0], TableProviderFilterPushDown::Unsupported));
        // 同列双 eq：合并丢条件 → 不得 Exact
        let r = p.supports_filters_pushdown(&[&e_eq, &e_eq]).unwrap();
        assert!(
            !matches!(r[0], TableProviderFilterPushDown::Exact),
            "同列多 op 的 $eq 声明 Exact 会丢过滤器（Q21 静默错误教训）"
        );
    }

    #[tokio::test]
    async fn statistics_exact_when_unconstrained() {
        let (ctx, p, _s) = dml_setup();
        // SQL INSERT 走 provider.insert_into；count() 热区补偿已修，
        // replace_binary 直写行同样计入（回归见 pks-storage backend_count_hot_zone_tests）
        let mut df = ctx.sql("INSERT INTO dm VALUES (1, 10), (2, 20)").await.unwrap();
        let _ = df.collect().await.unwrap();
        let st = p.statistics().expect("statistics 有值");
        assert!(
            matches!(st.num_rows, Precision::Exact(2)),
            "无归属约束 → Exact 行数（CBO 用）"
        );
    }

    #[tokio::test]
    async fn insert_into_via_sql_values() {
        let (ctx, _p, storage) = dml_setup();
        let mut df = ctx
            .sql("INSERT INTO dm VALUES (1, 10), (2, 20)")
            .await
            .expect("INSERT 计划");
        let _ = df.collect().await.expect("执行");
        assert_eq!(storage.count("dm").unwrap(), 2, "provider.insert_into 落库");
    }

    #[tokio::test]
    async fn delete_from_expr_checked_row_level() {
        let (ctx, p, storage) = dml_setup();
        seed(storage.as_ref());
        let state = ctx.state();
        let filters = vec![bin(Operator::Eq, col_expr("id"), lit_i64(1))];
        let plan = p.delete_from(&state, filters).await.expect("DELETE");
        let batches = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
        assert_eq!(count_value(&batches[0]), 1, "count plan 报删 1 行");
        // scan 口径（count() 热区补偿已修，replace_binary 行对两口径均可见）
        assert_eq!(storage.scan("dm").unwrap().len(), 1, "剩 id=2");
    }

    #[tokio::test]
    async fn delete_empty_filters_rejected_zero_rows() {
        // 第四刀回归锚：filters=[] 拒绝执行（防 optimizer 吞 WHERE 误删全表）
        let (ctx, p, storage) = dml_setup();
        seed(storage.as_ref());
        let state = ctx.state();
        let plan = p.delete_from(&state, vec![]).await.expect("不 panic，返回删 0 行");
        let batches = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
        assert_eq!(count_value(&batches[0]), 0, "count 值 = 0（单行 batch，值才是计数）");
        assert_eq!(storage.scan("dm").unwrap().len(), 2, "数据未动");
    }

    #[tokio::test]
    async fn update_set_where_via_provider() {
        let (ctx, p, storage) = dml_setup();
        seed(storage.as_ref());
        let state = ctx.state();
        let assignments = vec![("v".to_string(), lit_i64(99))];
        let filters = vec![bin(Operator::Eq, col_expr("id"), lit_i64(2))];
        let plan = p.update(&state, assignments, filters).await.expect("UPDATE");
        let batches = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
        assert_eq!(count_value(&batches[0]), 1, "updated=1");
        // 值验证：id=2 的 v → 99
        let rows = storage.scan("dm").unwrap();
        let v2 = rows
            .iter()
            .find(|r| r.values[0].to_json_value().as_i64() == Some(2))
            .map(|r| r.values[1].to_json_value().as_i64());
        assert_eq!(v2, Some(Some(99)));
    }

    #[tokio::test]
    async fn truncate_clears_all() {
        let (ctx, p, storage) = dml_setup();
        seed(storage.as_ref());
        let state = ctx.state();
        let plan = p.truncate(&state).await.expect("TRUNCATE");
        let _ = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
        assert_eq!(storage.scan("dm").unwrap().len(), 0, "truncate 后 scan 空");
    }

    #[tokio::test]
    async fn immutable_table_delete_forbidden() {
        // 不可变表第二层防御：__audit_log 系 DELETE 一律拒
        let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
        let entity = Arc::new(EntityDef {
            table_name: "__audit_log".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            ],
            ..Default::default()
        });
        storage.create_table(&entity).unwrap();
        let p = PksTableProvider::new(storage, "__audit_log", entity);
        let ctx = SessionContext::new();
        let state = ctx.state();
        let r = p.delete_from(&state, vec![bin(Operator::Eq, col_expr("id"), lit_i64(1))]).await;
        assert!(r.is_err(), "不可变表 DELETE 拒");
        let r = p.truncate(&state).await;
        assert!(r.is_err(), "不可变表 TRUNCATE 拒");
    }
}
