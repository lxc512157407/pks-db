use super::*;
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
scan_impl(self, state, projection, filters, limit).await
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
                    // C-2 深化（2026-10-21）：JSON 包含谓词的 GIN 倒排剪枝
                    // 依赖谓词进 `scan(filters)`（`build_inverted_index_selections`
                    // 从中识别 `json_contains`/`jsonb_exists*` 改写产物）。这些
                    // 谓词是 ScalarFunction 形态，`try_push_filter` 解析不出
                    // `列 op 字面量` 三元组 → 此前一律 Unsupported，optimizer
                    // 直接把谓词挡在 TableScan.filters 之外（与 Like 同款坑），
                    // GIN 探测从未到达过存储层。
                    //
                    // 声明 Inexact = "可能应用"：我们只在存储层用它做**必要
                    // 条件剪枝**（不真删行语义由 FilterExec 兜底终判），零
                    // 正确性风险；收益是倒排剪枝真正生效。
                    if is_json_gin_udf(f) {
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
    ///
    /// plan64 切片5：ANALYZE 收集过的表（`table_stats` 注册表有快照）填充列级
    /// ColumnStatistics（null_count/distinct_count/min/max）；未 ANALYZE 的表
    /// 维持 Absent（精确行数仍来自 storage.count——统计快照行数可能与实时行数
    /// 漂移，行数用实时值，列级用快照值，PG 同款口径）。归属遮蔽对列级同样
    /// 生效（constrained 表整列 Absent）。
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
        if !constrained
            && let Some(stats_map) = self.stats.as_ref()
            && let Some(ts) = stats_map.get(&self.table)
        {
            let ts = ts.value().clone();
            drop(stats_map);
            let arrow_schema = self.schema();
            for (i, field) in arrow_schema.fields().iter().enumerate() {
                if let Some(cs) = ts.columns.get(field.name()) {
                    stats.column_statistics[i] = datafusion::common::stats::ColumnStatistics {
                        null_count: Precision::Exact(cs.null_count),
                        distinct_count: Precision::Exact(cs.distinct_count),
                        min_value: json_minmax(&cs.min, field.data_type()),
                        max_value: json_minmax(&cs.max, field.data_type()),
                        ..Default::default()
                    };
                }
            }
        }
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
insert_into_impl(self, state, input, insert_op).await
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
delete_from_impl(self, state, filters).await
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
update_impl(self, state, assignments, filters).await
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

/// plan64 切片5：ANALYZE 快照的 JSON min/max → DF `Precision<ScalarValue>`。
/// 按 Arrow 列类型转换（I64/F64/Utf8/Bool 基本面；其他类型 Absent——
/// 精确性优先，宁可 Absent 不给错型值）。
fn json_minmax(
    v: &Option<serde_json::Value>,
    dt: &datafusion::arrow::datatypes::DataType,
) -> datafusion::common::stats::Precision<datafusion::common::ScalarValue> {
    use datafusion::common::ScalarValue;
    use datafusion::common::stats::Precision;
    use datafusion::arrow::datatypes::DataType;
    let Some(v) = v else {
        return Precision::Absent;
    };
    let sv = match dt {
        DataType::Int64 => v.as_i64().map(|x| ScalarValue::Int64(Some(x))),
        DataType::Float64 => v.as_f64().map(|x| ScalarValue::Float64(Some(x))),
        DataType::Utf8 => v
            .as_str()
            .map(|s| ScalarValue::Utf8(Some(s.to_string()))),
        DataType::Boolean => v.as_bool().map(|x| ScalarValue::Boolean(Some(x))),
        _ => None,
    };
    match sv {
        Some(sv) => Precision::Exact(sv),
        None => Precision::Absent,
    }
}

/// C-2 深化：谓词是否为 JSON 包含族 UDF（`json_contains` / `jsonb_exists*`
/// ——`@>`/`?`/`?|`/`?&` 经 `df_jsonop` 改写的产物）。
///
/// 声明口径与 [`crate::pks_provider::pushdown_range::InvertedIndexKind`] 的
/// UDF 名表**同源**（复用其判定，不另立名单——两份名单漂移 = 剪枝静默失效）。
fn is_json_gin_udf(expr: &Expr) -> bool {
    let Expr::ScalarFunction(sf) = expr else {
        return false;
    };
    matches!(
        sf.func.name(),
        "json_contains" | "jsonb_exists" | "jsonb_exists_any" | "jsonb_exists_all"
    )
}
