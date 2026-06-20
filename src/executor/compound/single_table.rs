//! 单表复合查询模块
//!
//! 处理不涉及多表 JOIN 的 $or/$and/$not/$nor 复合查询条件。
//! 在同一张表的结果上应用集合运算（交集、并集、补集）。

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::{DsqpRequest, DsqpResponse, SortDirection};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 单表复合查询：在同一张表的结果上应用 $or/$and/$not
    pub(super) fn execute_compound_query_single_table(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
        compound_nor: Option<&Value>,
    ) -> PksResult<DsqpResponse> {
        let stf = table_filters.get(&req.table).cloned().unwrap_or_default();

        // 扫描主表
        let mut rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        let all_rows_for_or = if compound_or.is_some() && stf.is_empty() {
            Some(rows.clone())
        } else {
            None
        };

        // $not: 排除满足条件的行
        if let Some(not_val) = compound_not {
            let not_conditions = Self::parse_compound_conditions(not_val, &req.table);
            rows.retain(|row| !Self::row_matches_conditions(row, &not_conditions));
        }

        // $nor: 排除满足任一条件组的行（NOR = NOT OR）
        if let Some(nor_val) = compound_nor {
            if let Some(items) = nor_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    rows.retain(|row| !Self::row_matches_conditions(row, &conditions));
                }
            }
        }

        // $and: 保留同时满足所有条件组的行（取交集语义 → 逐组过滤）
        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    rows.retain(|row| Self::row_matches_conditions(row, &conditions));
                }
            }
        }

        // $or: 并集语义 — 扫描全表，对每个 $or 条件组找匹配行，与已有结果取并集
        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                let all_rows;
                let all_rows_ref = if let Some(ref cached_rows) = all_rows_for_or {
                    cached_rows
                } else {
                    all_rows = self.storage.scan(&req.table)?;
                    &all_rows
                };
                let existing_keys: HashSet<i64> = rows.iter().map(|r| r.key).collect();
                let mut or_matched = Vec::new();
                // B27: 追踪已匹配的 key，防止不同 $or 条件组重复添加同一行
                let mut matched_keys: HashSet<i64> = HashSet::new();
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    for row in all_rows_ref {
                        if !existing_keys.contains(&row.key)
                            && !matched_keys.contains(&row.key)
                            && Self::row_matches_conditions(row, &conditions)
                        {
                            or_matched.push(row.clone());
                            matched_keys.insert(row.key);
                        }
                    }
                }
                rows.extend(or_matched);
            }
        }

        // 排序
        let total = rows.len() as u64;
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(a_val), Some(b_val)) => {
                            if let (Some(na), Some(nb)) = (a_val.as_f64(), b_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            if let (Some(sa), Some(sb)) = (a_val.as_str(), b_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        // B16: 缺失字段排在最后（非 desc 时），而非当作 Equal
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
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 投影 + 应用隐藏/脱敏策略
        let security = super::super::field_security::FieldSecurity::from_table(
            &req.table,
            &req.sensitive,
            &self.entity_graph,
        );
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|row| {
                row.iter()
                    .filter(|(k, _)| {
                        if let Some(fl) = field_list {
                            if !fl.iter().any(|f| f.as_str() == *k) {
                                return false;
                            }
                        }
                        true
                    })
                    .filter_map(|(k, v)| {
                        let json_val = v.to_json_value();
                        security
                            .apply(k, &json_val)
                            .map(|secured| (k.to_string(), secured))
                    })
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
