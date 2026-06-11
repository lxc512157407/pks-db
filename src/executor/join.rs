/// JOIN 模块 - 负责处理跨表关联查询（Hash Join）

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 执行 JOIN 查询
    pub fn execute_select_joined(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        // 1. 找 JOIN 路径（支持 via 消歧）
        let paths = crate::entity::find_join_paths(&req.table, join_tables, Some(&req.via));
        for t in join_tables {
            if !paths.contains_key(t) {
                return Err(PksError::ValidationError(format!(
                    "找不到从 {} 到 {} 的关联路径",
                    req.table, t
                )));
            }
        }

        // 2. 扫描主表
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let main_rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // 3. 初始化结果（主表字段不加前缀）
        // 收集所有 JOIN key（路径第一跳的 source_key），确保它们始终包含在投影中
        let join_keys: HashSet<String> = paths
            .values()
            .filter_map(|p| p.first())
            .map(|hop| hop.source_key.clone())
            .collect();
        let main_fields = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let mut result_rows: Vec<HashMap<String, Value>> = main_rows
            .iter()
            .map(|r| {
                if let Some(fields) = main_fields {
                    r.iter()
                        .filter(|(k, _)| {
                            fields.iter().any(|f| f.as_str() == *k)
                                || join_keys.iter().any(|j| j.as_str() == *k)
                        })
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                } else {
                    r.iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                }
            })
            .collect();

        // 4. 对每个关联表执行 Hash Join（支持多跳）
        for target_table in join_tables {
            let path = match paths.get(target_table) {
                Some(p) => p,
                None => continue,
            };

            // 逐跳执行：每一跳从当前结果中收集 join key → 查找下一跳表 → 合并
            for (hop_idx, hop) in path.iter().enumerate() {
                let is_last_hop = hop_idx == path.len() - 1;
                let hop_target_table = &hop.table;

                // 确定 join key 在结果行中的字段名
                // 第一跳：source_key 来自主表（无前缀）
                // 后续跳：source_key 来自中间表（带前缀）
                let join_key_field = if hop_idx == 0 {
                    hop.source_key.clone()
                } else {
                    format!("{}.{}", path[hop_idx - 1].table, hop.source_key)
                };

                // 收集当前结果中的 join key 值
                let join_values: Vec<Value> = result_rows
                    .iter()
                    .filter_map(|row| row.get(&join_key_field).cloned())
                    .collect();

                if join_values.is_empty() {
                    result_rows.clear();
                    break;
                }

                // 批量查找关联表: In(join_key) + 用户指定的过滤条件（仅最后一跳应用用户过滤）
                let mut target_filters = HashMap::new();
                if is_last_hop {
                    target_filters = Self::extract_table_filters(&req.filters, target_table);
                }
                target_filters.insert(hop.target_key.clone(), json!({"$in": join_values}));
                let target_rows = self
                    .storage
                    .scan_filtered(hop_target_table, &target_filters)?;

                // 构建 hash map: target_key_value → Vec<filtered_values>
                // 最后一跳使用用户指定的字段，中间跳保留所有字段
                let target_fields = if is_last_hop {
                    req.fields.get(target_table).filter(|f| !f.is_empty())
                } else {
                    None
                };
                let mut target_map: HashMap<Value, Vec<HashMap<String, Value>>> = HashMap::new();

                for row in &target_rows {
                    let target_key_value = match row.get(&hop.target_key) {
                        Some(v) => v.to_json_value(),
                        None => continue,
                    };
                    let projected: HashMap<String, Value> = if let Some(fields) = target_fields {
                        row.iter()
                            .filter(|(k, _)| fields.iter().any(|f| f.as_str() == *k))
                            .map(|(k, v)| (format!("{}.{}", hop_target_table, k), v.to_json_value()))
                            .collect()
                    } else {
                        row.iter()
                            .map(|(k, v)| (format!("{}.{}", hop_target_table, k), v.to_json_value()))
                            .collect()
                    };
                    target_map.entry(target_key_value).or_default().push(projected);
                }

                // Hash Join：遍历当前结果，根据 join key 匹配并展开
                let mut new_results = Vec::new();
                for row in &result_rows {
                    if let Some(join_val) = row.get(&join_key_field) {
                        if let Some(matching_rows) = target_map.get(join_val) {
                            for matched in matching_rows {
                                let mut merged = row.clone();
                                merged.extend(matched.clone());
                                new_results.push(merged);
                            }
                        }
                    }
                }
                result_rows = new_results;

                if result_rows.is_empty() {
                    break;
                }
            }
        }

        let total = result_rows.len() as u64;
        Ok(DsqpResponse {
            data: result_rows,
            total: Some(total),
            operation: "join".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }
}