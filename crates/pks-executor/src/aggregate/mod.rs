//! 聚合模块 - 负责 COUNT, SUM, AVG, MIN, MAX 等聚合操作

mod aggregate_helpers;

#[cfg(feature = "approx-query")]
use aggregate_helpers::build_approx_results;
use aggregate_helpers::{
    GroupedRows, build_grouped_results, compute_agg_value_joined, matches_having,
};

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{AggregateFunction, AggregateSpec, DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行聚合查询
    pub fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let agg_spec = req.aggregate.as_ref().ok_or_else(|| {
            PksError::ValidationError("the Aggregate operation requires an aggregate spec".into())
        })?;

        // A60: 检测并执行跨表 JOIN 聚合
        let join_tables = self.detect_join_tables(req);
        if !join_tables.is_empty() {
            return self.execute_aggregate_joined_route(req, agg_spec, &join_tables);
        }

        // MM 快速路径：简单 COUNT(*) 无 GROUP BY 无 filter 无 HAVING → O(1)
        let stf = self.extract_table_filters(&req.filters, &req.table)?;
        if stf.is_empty()
            && agg_spec.group_by.is_empty()
            && agg_spec.having.is_empty()
            && agg_spec.aggregates.len() == 1
        {
            // len()==1 已在上面校验，first() 理论上恒返回 Some；但防御性用 get(0) 兜底
            let agg = agg_spec.aggregates.first().ok_or_else(|| {
                PksError::Internal("aggregates should not be empty".into())
            })?;
            let is_count_star = agg.function == AggregateFunction::Count
                && matches!(agg.field.as_deref(), None | Some("*"));
            if is_count_star {
                return self.execute_count_star_fast_path(req, agg);
            }
        }

        // 常规扫描路径
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // G5 修复：扫描预算对齐 execute_select——聚合只返回 1 行但可能扫描
        // 全表，无预算时聚合炸弹（无索引 filter 的全表 count/sum）绕过
        // max_limit 的行数限制耗尽 CPU。max_groups 只限分组数，不限扫描量。
        if rows.len() as u64 > self.max_scan_rows {
            return Err(PksError::CapacityExceeded(format!(
                "aggregate scan budget exceeded: {} rows scanned (max {}). \
                 Add indexed filters to narrow the scan range.",
                rows.len(),
                self.max_scan_rows
            )));
        }

        // 大数据量近似聚合
        #[cfg(feature = "approx-query")]
        if rows.len() > 100_000 && agg_spec.group_by.is_empty() && agg_spec.having.is_empty() {
            return self.build_approx_response(&rows, agg_spec, req);
        }

        // GROUP BY 分组 + 聚合
        self.build_grouped_response(&rows, agg_spec, req)
    }

    /// 跨表聚合路由：先 JOIN 再聚合
    fn execute_aggregate_joined_route(
        &self,
        req: &DsqpRequest,
        agg_spec: &crate::protocol::AggregateSpec,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        let join_response = self.execute_select_joined(req, join_tables)?;
        let aggregated_data = self.execute_aggregate_joined(&join_response.data, agg_spec);
        let total = aggregated_data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: aggregated_data,
            total: Some(total),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// COUNT(*) 快速路径：O(1) 直接调用 storage.count
    fn execute_count_star_fast_path(
        &self,
        req: &DsqpRequest,
        agg: &crate::protocol::AggregateField,
    ) -> PksResult<DsqpResponse> {
        let count = self.storage.count(&req.table)?;
        let alias = agg.alias.clone().unwrap_or_else(|| "count_*".into());
        let mut result_row = HashMap::new();
        result_row.insert(alias, json!(count));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result_row],
            total: Some(1),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 大数据量近似聚合响应
    #[cfg(feature = "approx-query")]
    fn build_approx_response(
        &self,
        rows: &[crate::storage::pks_backend::Row],
        agg_spec: &crate::protocol::AggregateSpec,
        req: &DsqpRequest,
    ) -> PksResult<DsqpResponse> {
        let result_data = build_approx_results(rows, agg_spec);
        Ok(DsqpResponse {
            status: "success".into(),
            data: result_data,
            total: Some(1),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// GROUP BY 分组聚合响应
    ///
    /// 安全防护（Bug 4）：GROUP BY 分组数上限，防止高基数列（如 UUID）
    /// 产生百万级 group key 撑爆内存。max_scan_rows 限制了扫描行数，
    /// 但每行的 group key 可能都不同 → HashMap key 数 = 行数。
    /// BATCH10-🟠-1: 使用 self.max_scan_rows 替代硬编码 1_000_000，
    /// 保证分组上限与扫描行数配置一致。
    fn build_grouped_response(
        &self,
        rows: &[crate::storage::pks_backend::Row],
        agg_spec: &AggregateSpec,
        req: &DsqpRequest,
    ) -> PksResult<DsqpResponse> {
        let max_groups = self.max_scan_rows as usize;
        let mut groups: HashMap<Vec<(String, Value)>, Vec<&crate::storage::pks_backend::Row>> =
            HashMap::new();
        for row in rows {
            let group_key: Vec<(String, Value)> = if agg_spec.group_by.is_empty() {
                vec![]
            } else {
                agg_spec
                    .group_by
                    .iter()
                    .filter_map(|f| row.get(f).map(|v| (f.clone(), v.to_json_value())))
                    .collect()
            };
            // 安全检查：分组数超限时拒绝（防 OOM）
            if !groups.contains_key(&group_key) && groups.len() >= max_groups {
                return Err(PksError::CapacityExceeded(format!(
                    "GROUP BY cardinality too high: {} distinct groups (max {}). \
                     Use a less selective GROUP BY column or add pre-aggregation filters.",
                    groups.len(),
                    max_groups
                )));
            }
            groups.entry(group_key).or_default().push(row);
        }
        let result_data = build_grouped_results(&groups, agg_spec);
        let total = result_data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: result_data,
            total: Some(total),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 跨表聚合：对 JOIN 后的 HashMap<String, Value> 数据做聚合
    pub fn execute_aggregate_joined(
        &self,
        rows: &[HashMap<String, Value>],
        agg_spec: &crate::protocol::AggregateSpec,
    ) -> Vec<HashMap<String, Value>> {
        let mut groups: GroupedRows = HashMap::new();
        for row in rows {
            let group_key: Vec<(String, Value)> = if agg_spec.group_by.is_empty() {
                vec![]
            } else {
                agg_spec
                    .group_by
                    .iter()
                    .filter_map(|f| row.get(f).map(|v| (f.clone(), v.clone())))
                    .collect()
            };
            groups.entry(group_key).or_default().push(row);
        }

        let mut result_data = Vec::new();
        for (group_key, group_rows) in &groups {
            let mut result_row = HashMap::new();
            for (k, v) in group_key {
                result_row.insert(k.clone(), v.clone());
            }
            for agg_field in &agg_spec.aggregates {
                let alias = agg_field.alias.clone().unwrap_or_else(|| {
                    format!(
                        "{:?}_{}",
                        agg_field.function,
                        agg_field.field.as_deref().unwrap_or("*")
                    )
                });
                let field = agg_field.field.as_deref().unwrap_or("");
                let agg_value = compute_agg_value_joined(agg_field.function, field, group_rows);
                result_row.insert(alias, agg_value);
            }
            if !agg_spec.having.is_empty() && !matches_having(&result_row, &agg_spec.having) {
                continue;
            }
            result_data.push(result_row);
        }
        result_data
    }
}
