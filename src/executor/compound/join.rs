//! 多表 JOIN 复合查询模块
//!
//! 处理涉及多表 JOIN 的 $or/$and/$not/$nor 复合查询条件。
//! 先执行 JOIN 获取联合结果，再在 JOIN 结果上应用复合过滤。

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::{DsqpRequest, DsqpResponse, SortDirection};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 带 JOIN 的复合查询：先执行 JOIN，再在 JOIN 结果上应用复合过滤
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_compound_query_with_join(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
        compound_nor: Option<&Value>,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        // 构建 JOIN 查询的 filters（不含复合条件）
        let mut join_filters: HashMap<String, Value> = HashMap::new();
        for (table, filters) in table_filters {
            let map: serde_json::Map<String, Value> = filters
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            join_filters.insert(table.clone(), Value::Object(map));
        }

        // 创建一个不带复合条件的临时请求用于 JOIN
        let join_req = DsqpRequest {
            operation: req.operation.clone(),
            table: req.table.clone(),
            filters: join_filters,
            fields: req.fields.clone(),
            data: req.data.clone(),
            via: req.via.clone(),
            pagination: None,
            order_by: vec![],
            ..Default::default()
        };

        let mut response = self.execute_select_joined(&join_req, join_tables)?;

        // 在 JOIN 结果上应用复合过滤
        if let Some(not_val) = compound_not {
            let conditions = Self::parse_compound_conditions_from_value(not_val);
            response
                .data
                .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
        }

        if let Some(nor_val) = compound_nor {
            if let Some(items) = nor_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    response
                        .data
                        .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
                }
            }
        }

        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    response
                        .data
                        .retain(|row| Self::data_row_matches_conditions(row, &conditions));
                }
            }
        }

        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                // B9: 只执行一次 JOIN，而非每个 $or 条件组都重新 JOIN
                let or_join_response = self.execute_select_joined(&join_req, join_tables)?;

                // B23: 预计算已有行的指纹（一次性计算）
                let existing_fps: HashSet<String> = response
                    .data
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|(k, v)| format!("{}:{:?}", k, v))
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .collect();

                // 解析所有 $or 条件组
                let or_conditions: Vec<_> = items
                    .iter()
                    .map(Self::parse_compound_conditions_from_value)
                    .collect();

                // 遍历 JOIN 结果一次，对每行检查是否匹配任一 $or 条件组
                let mut seen_fps: HashSet<String> = HashSet::new();
                for row in or_join_response.data {
                    let fp: String = row
                        .iter()
                        .map(|(k, v)| format!("{}:{:?}", k, v))
                        .collect::<Vec<_>>()
                        .join("|");
                    if existing_fps.contains(&fp) || seen_fps.contains(&fp) {
                        continue;
                    }
                    // 匹配任一 $or 条件组即可
                    if or_conditions
                        .iter()
                        .any(|cond| Self::data_row_matches_conditions(&row, cond))
                    {
                        seen_fps.insert(fp);
                        response.data.push(row);
                    }
                }
            }
        }

        let total = response.data.len() as u64;

        // 排序
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                response.data.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(va_val), Some(vb_val)) => {
                            if let (Some(na), Some(nb)) = (va_val.as_f64(), vb_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            if let (Some(sa), Some(sb)) = (va_val.as_str(), vb_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        // B16: 缺失字段排在最后（非 desc 时）
                        (Some(_), None) => {
                            if desc {
                                std::cmp::Ordering::Less
                            } else {
                                std::cmp::Ordering::Greater
                            }
                        }
                        (None, Some(_)) => {
                            if desc {
                                std::cmp::Ordering::Greater
                            } else {
                                std::cmp::Ordering::Less
                            }
                        }
                        (None, None) => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 分页
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        response.data = response.data.into_iter().skip(offset).take(limit).collect();

        // 应用隐藏/脱敏策略
        let security =
            super::super::field_security::FieldSecurity::from_table(&req.table, &req.sensitive);
        response.data = response
            .data
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter_map(|(k, v)| security.apply(&k, &v).map(|secured| (k, secured)))
                    .collect()
            })
            .collect();

        response.total = Some(total);
        Ok(response)
    }
}
