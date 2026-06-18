/// 查询模块 - 负责处理 Select 操作
///
/// 职责：
/// 1. 解析查询条件（过滤、排序、分页）
/// 2. 执行数据扫描（全表扫描或索引点查）
/// 3. 投影（只返回需要的字段）
///
/// 设计模式：
/// - 职责链模式：按顺序执行多个处理步骤
/// - 短路优化：遇到主键点查直接返回
use super::field_security::FieldSecurity;
use super::select_postprocess::json_to_column_value;
use super::DsqpExecutor;
use crate::cache::{get_filter_plan, prepare_filter, PlanCache};
use crate::error::PksResult;
use crate::execution::ffx_engine;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::pks_backend::Row;
use crate::storage::planner::QueryPlanner;
use crate::storage::{FilterCondition, FilterGroup, FilterOptimizer, TableFilterContext};
use serde_json::Value;
use std::collections::HashMap;

/// A39: 全局查询计划缓存（供 QueryPlanner 复用计划指纹）
static PLAN_CACHE_VALUE: once_cell::sync::Lazy<std::sync::Arc<PlanCache<Value>>> =
    once_cell::sync::Lazy::new(|| std::sync::Arc::new(PlanCache::new(512)));

// A59: 全局二级索引 — 跨 Region 等值/范围查询加速
// 使用 parking_lot::Mutex 避免锁中毒问题
static GSI: once_cell::sync::Lazy<
    parking_lot::Mutex<crate::storage::secondary_index::GlobalSecondaryIndex>,
> = once_cell::sync::Lazy::new(|| {
    parking_lot::Mutex::new(crate::storage::secondary_index::GlobalSecondaryIndex::new())
});

/// 将主键编码为 GSI RecordPtr（region 置 0，低 48 位保存 key）
fn gsi_record_ptr(key: i64) -> crate::storage::secondary_index::RecordPtr {
    key.max(0) as u64 & 0x0000_FFFF_FFFF_FFFF
}

/// 将一行数据增量写入全局二级索引
pub(crate) fn update_global_secondary_index(row: &Row) {
    let mut records = Vec::with_capacity(row.field_names.len());
    for field in row.field_names.iter() {
        if field == "_id" || field == "id" {
            continue;
        }
        if let Some(value) = row.get(field) {
            let json = value.to_json_value();
            let str_val = json
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| json.to_string());
            records.push((
                field.clone(),
                str_val,
                json.as_f64(),
                gsi_record_ptr(row.key),
            ));
        }
    }
    if !records.is_empty() {
        GSI.lock().build_from_records(records);
    }
}

/// 删除指定主键的 GSI 条目
pub(crate) fn remove_global_secondary_index_key(key: i64) {
    GSI.lock().remove_ptr(gsi_record_ptr(key));
}

impl DsqpExecutor {
    /// 确保 GSI 在冷启动或恢复后有可用索引数据
    fn ensure_global_secondary_index(&self, table: &str) -> PksResult<()> {
        if GSI.lock().total_entries() > 0 {
            return Ok(());
        }
        for row in self.storage.scan(table)? {
            update_global_secondary_index(&row);
        }
        Ok(())
    }

    /// 执行查询操作 - 智能路由入口
    pub fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 复合查询检测（$or/$and/$not）
        if Self::has_compound_filters(&req.filters) {
            return self.execute_compound_query(req);
        }
        // 2. JOIN 检测（跨表关联）
        let join_tables = Self::detect_join_tables(req);
        if !join_tables.is_empty() {
            return self.execute_select_joined(req, &join_tables);
        }
        // 3. 主键点查短路（P0 优化）
        if let Some(resp) = self.try_pk_short_circuit(req)? {
            return Ok(resp);
        }
        // A39: 使用查询计划器生成执行计划（索引选择 / region 裁剪 / JOIN 路径）
        let planner = QueryPlanner::new(std::sync::Arc::clone(&PLAN_CACHE_VALUE));
        let plan = planner.plan(req, None);
        tracing::debug!(
            fast_path = plan.fast_path,
            indexed_fields = ?plan.indexed_filter_fields,
            candidate_regions = ?plan.candidate_regions,
            "查询计划已生成 (A39)"
        );
        // 4. OPT-7: 优先从预编译缓存获取过滤条件，命中则跳过解析
        let filters = if let Some(ref fid) = req.filter_id {
            match get_filter_plan(fid) {
                Some(fp) => {
                    tracing::debug!(filter_id = %fid, "OPT-7: filter plan 命中缓存");
                    fp.to_filters_map()
                }
                None => {
                    // 缓存未命中，回退到正常解析并编译缓存
                    let f = Self::extract_table_filters(&req.filters, &req.table);
                    if !f.is_empty() {
                        let new_fid = prepare_filter(&f);
                        tracing::debug!(filter_id = %new_fid, "OPT-7: 缓存未命中，已编译");
                    }
                    f
                }
            }
        } else {
            // 无 filter_id，正常解析并预编译缓存供后续复用
            let f = Self::extract_table_filters(&req.filters, &req.table);
            if !f.is_empty() {
                let fid = prepare_filter(&f);
                tracing::debug!(filter_id = %fid, "OPT-7: 过滤条件已编译缓存");
            }
            f
        };
        // 智能扫描：无过滤 + 有投影 → scan_projected 下推
        if !filters.is_empty() {
            self.ensure_global_secondary_index(&req.table)?;
        }
        // A59: GSI point query short-circuit
        let gsi_hit_rows: Option<Vec<Row>> = if !filters.is_empty() {
            let gsi = GSI.lock();
            let mut hit_rows = Vec::new();
            for (field, value) in &filters {
                if let Some(val_str) = value.as_str() {
                    let keys = gsi.equality.lookup(field, val_str);
                    if !keys.is_empty() {
                        tracing::debug!(hits = keys.len(), field = %field, "A59: GSI hit, point lookup");
                        for &key in keys {
                            if let Ok(Some(arc_row)) = self.storage.get(&req.table, key as i64) {
                                hit_rows.push((*arc_row).clone());
                            }
                        }
                    }
                }
            }
            if hit_rows.is_empty() {
                None
            } else {
                Some(hit_rows)
            }
        } else {
            None
        };
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let (rows, need_projection) = if let Some(gsi_rows) = gsi_hit_rows {
            // A59: GSI hit, use point query results directly
            (gsi_rows, true)
        } else {
            match (filters.is_empty(), field_list) {
                (true, Some(fields)) => {
                    // P1 optimization: projection pushdown
                    let rows = self.storage.scan_projected(&req.table, fields)?;
                    (rows, false)
                }
                (false, _) if plan.fast_path => {
                    // A39: fast path - skip FilterOptimizer/FFX overhead
                    tracing::debug!("A39: fast_path active, skipping FilterOptimizer/FFX init");
                    (self.storage.scan_filtered(&req.table, &filters)?, true)
                }
                _ => (self.execute_filtered_scan(req)?, true),
            }
        };
        // 5. 排序
        let sorted_rows = self.apply_sorting(rows, req)?;
        // 6. 投影（A69: 提前到分页前，以便 distinct 在分页前去重）
        let security = FieldSecurity::from_table(&req.table, &req.sensitive);
        let mut data = if need_projection {
            self.apply_projection(sorted_rows, req, &security)
        } else {
            self.apply_security_filter(sorted_rows, &security)
        };
        // 7. distinct 去重（A69: 在分页前执行，避免分页截断后去重导致行数不足）
        if req.distinct {
            let mut seen = std::collections::HashSet::new();
            data.retain(|row| {
                let mut pairs: Vec<_> = row.iter().collect();
                pairs.sort_by_key(|(k, _)| k.as_str());
                let key: String = pairs
                    .iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect::<Vec<_>>()
                    .join(",");
                seen.insert(key)
            });
        }
        // 8. 记录总匹配行数（distinct 后、分页前）
        let total = data.len() as u64;
        // 9. 分页（A69: 对投影+去重后的数据分页）
        let (offset, limit) = match &req.pagination {
            Some(p) => (p.offset as usize, p.limit as usize),
            None => (0, self.max_limit as usize),
        };
        let data: Vec<HashMap<String, Value>> = data.into_iter().skip(offset).take(limit).collect();
        // 10. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            total: Some(total),
            data,
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 尝试主键点查短路
    fn try_pk_short_circuit(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        let filters = Self::extract_table_filters(&req.filters, &req.table);
        if let Some(row) = self.try_pk_lookup(&req.table, &filters)? {
            let security = FieldSecurity::from_table(&req.table, &req.sensitive);
            let data = vec![self.row_to_json(&row, req, &security)];
            return Ok(Some(DsqpResponse {
                status: "success".into(),
                data,
                total: Some(1),
                operation: "select".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            }));
        }
        Ok(None)
    }

    /// 主键点查：通过 entity 主键定义直接 O(1) 查找
    /// 复用于 select 短路和 upsert 存在性检查
    pub(crate) fn try_pk_lookup(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<std::sync::Arc<Row>>> {
        if let Some(entity) = crate::entity::get_entity(table) {
            if let Some(pk) = entity.primary_key() {
                if let Some(pk_val) = filters.get(&pk.name) {
                    if let Some(key) = pk_val.as_i64() {
                        return self.storage.get(table, key);
                    }
                }
            }
        }
        Ok(None)
    }

    /// 执行过滤扫描，返回匹配的行列表
    fn execute_filtered_scan(&self, req: &DsqpRequest) -> PksResult<Vec<Row>> {
        let filters = Self::extract_table_filters(&req.filters, &req.table);
        let rows = self.storage.scan_filtered(&req.table, &filters)?;

        // A40: 用 FilterOptimizer 分析过滤字段 — 构建等值条件组并执行过滤管线
        let mut filter_group = FilterGroup::new();
        for (field, value) in &filters {
            // 等值条件：value 是标量（非操作符对象如 {$gt: ...}）
            if !value.is_object() {
                if let Some(cv) = json_to_column_value(value) {
                    filter_group.conditions.push(FilterCondition::Eq {
                        field: field.clone(),
                        value: cv,
                    });
                }
            }
        }
        let mut optimizer = FilterOptimizer::new();
        let ctx = TableFilterContext::new(1);
        let (candidates, stats) = optimizer.filter(&filter_group, &ctx);

        // A40: 消费 optimizer 结果 — 无候选块时提前返回空（optimizer 判定无数据满足条件）
        if !filter_group.conditions.is_empty() && candidates.is_empty() {
            tracing::debug!(
                table = %req.table,
                equality_conditions = filter_group.conditions.len(),
                "A40: FilterOptimizer 零候选，提前终止"
            );
            return Ok(Vec::new());
        }

        // A52/A40: FFX Bitmap 对扫描结果做二次精确过滤（等值条件）
        // 使用 FFX 引擎的 batch_evaluate 实现向量化过滤
        let bitmap = ffx_engine::batch_evaluate(&rows, &filters);
        let filtered = bitmap.materialize_rows(rows);
        tracing::debug!(
            table = %req.table,
            scanned = bitmap.len(),
            matched = bitmap.count(),
            optimizer_candidates = stats.final_candidates,
            equality_conditions = filter_group.conditions.len(),
            "A40: FilterOptimizer 分析 + FFX Bitmap 二次过滤"
        );
        Ok(filtered)
    }
}
