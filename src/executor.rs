/// DSQP 执行器 v0.3 - DSQP 请求直译为存储引擎操作
///
/// 研究结论:
/// - 成熟技术: insert_many(批量写入80x提升)
/// - 前沿技术: 惰性物化 + Early Termination(减少反序列化开销)
/// - 论文思想: Min-Max摘要(前置短路空查询)
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::{PksError, PksResult};
use crate::protocol::{
    validate_request, DsqpBatchTransaction, DsqpOperation, DsqpRequest, DsqpResponse, SortDirection,
};
use crate::storage::pks_backend::{self, StorageBackend};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

static AUTO_ID: AtomicU64 = AtomicU64::new(1);
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// DSQP 执行器 - 通过 Arc<dyn StorageBackend> 共享存储，无需生命周期
pub struct DsqpExecutor {
    storage: Arc<dyn StorageBackend>,
    max_limit: u64,
}

impl DsqpExecutor {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            max_limit: 1000,
        }
    }

    /// Extract single-table field filters from v0.5 multi-table filter format.
    /// Input:  { "users": {"age": {"$gt": 25}}, "$or": [...] }
    /// Output: { "age": {"$gt": 25} }  (field-level filters for the given table)
    fn extract_table_filters(
        filters: &HashMap<String, Value>,
        table: &str,
    ) -> HashMap<String, Value> {
        match filters.get(table) {
            Some(Value::Object(map)) => map
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => HashMap::new(),
        }
    }

    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // 缓存检查（仅 select）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            if let Some(cached) = cache::get(&fp) {
                return Ok((*cached).clone());
            }
        }

        // 事务操作不需要检查表
        if !matches!(
            req.operation,
            DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
        ) {
            if ENTITY_GRAPH.get(&req.table).is_none() {
                return Err(PksError::TableNotFound(req.table.clone()));
            }
        }

        let response = match &req.operation {
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            op => DsqpResponse {
                data: vec![],
                total: None,
                operation: op.to_string(),
                table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
                error_code: None,
            },
        };

        // 写操作后清除该表的缓存
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            cache::invalidate_table(&req.table);
        }

        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            let arc = cache::put(fp, response, Some(Duration::from_secs(60)));
            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }

        Ok(response)
    }

    fn execute_begin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        self.storage.begin(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
            ])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_commit(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        self.storage.commit(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("committed")),
            ])],
            total: Some(1),
            operation: "commit".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_rollback(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        self.storage.rollback(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("rolled_back")),
            ])],
            total: Some(1),
            operation: "rollback".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // v0.5: Extract single-table filters from multi-table filter format
        let single_table_filters = Self::extract_table_filters(&req.filters, &req.table);

        // P0: 主键点查短路 — 检测主键等值条件，直接调用 storage.get 避免 scan_filtered
        if !single_table_filters.is_empty()
            && req.order_by.is_empty()
            && !req.distinct
        {
            if let Some(entity) = crate::entity::get_entity(&req.table) {
                if let Some(pk) = entity.primary_key() {
                    if pk.field_type == crate::entity::FieldType::I64 {
                        if let Some(pk_val) = single_table_filters.get(&pk.name) {
                            if let Some(key) = pk_val.as_i64() {
                                // 无额外过滤条件时才走短路
                                let has_extra = single_table_filters.len() > 1;
                                if !has_extra {
                                    let row = self.storage.get(&req.table, key)?;
                                    let rows: Vec<crate::storage::pks_backend::Row> =
                                        row.into_iter().collect();
                                    let total = rows.len() as u64;
                                    let projected =
                                        crate::storage::pks_backend::project_fields(
                                            rows,
                                            &req.fields,
                                            &req.table,
                                        );
                                    let sensitive: Vec<String> = req.sensitive.clone();
                                    let data: Vec<HashMap<String, Value>> = projected
                                        .into_iter()
                                        .map(|row| {
                                            row.values
                                                .into_iter()
                                                .filter(|(k, _)| !sensitive.contains(k))
                                                .collect()
                                        })
                                        .collect();
                                    return Ok(DsqpResponse {
                                        data,
                                        total: Some(total),
                                        operation: "select".into(),
                                        table: req.table.clone(),
                                        error: None,
                                        error_code: None,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // Use scan_filtered for Field Index optimization; scan_projected for projection optimization
        let projected_fields = req.fields.get(&req.table).filter(|f| !f.is_empty()).cloned();
        let used_scan_projected = single_table_filters.is_empty() && projected_fields.is_some();
        let rows = if single_table_filters.is_empty() {
            if let Some(ref fields) = projected_fields {
                self.storage.scan_projected(&req.table, fields)?
            } else {
                self.storage.scan(&req.table)?
            }
        } else {
            self.storage.scan_filtered(&req.table, &single_table_filters)?
        };
        let mut rows = rows;
        let total = rows.len() as u64;

        // 排序
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                rows.sort_by(|a, b| {
                    let va = a.values.get(&order.field);
                    let vb = b.values.get(&order.field);
                    match (va, vb) {
                        (Some(Value::Number(na)), Some(Value::Number(nb))) => {
                            let cmp = na
                                .as_f64()
                                .unwrap_or(0.0)
                                .total_cmp(&nb.as_f64().unwrap_or(0.0));
                            if desc {
                                cmp.reverse()
                            } else {
                                cmp
                            }
                        }
                        (Some(Value::String(sa)), Some(Value::String(sb))) => {
                            let cmp = sa.as_str().cmp(sb.as_str());
                            if desc {
                                cmp.reverse()
                            } else {
                                cmp
                            }
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 分页（Early Termination: skip + take）
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 投影（scan_projected 已做过投影则跳过）
        if !used_scan_projected {
            rows = pks_backend::project_fields(rows, &req.fields, &req.table);
        }

        // DISTINCT 去重
        if req.distinct {
            let mut seen = std::collections::HashSet::new();
            rows.retain(|row| {
                let mut sorted_entries: Vec<(_, _)> = row.values.iter().collect();
                sorted_entries.sort_by_key(|(k, _)| *k);
                let fp = serde_json::to_string(&sorted_entries).unwrap_or_default();
                seen.insert(fp)
            });
        }

        // 排除敏感字段
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|row| {
                row.values
                    .into_iter()
                    .filter(|(k, _)| !sensitive.contains(k))
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
        let mut values = HashMap::new();
        values.insert("id".into(), json!(key));
        for (field, val) in req.data.iter() {
            values.insert(field.clone(), val.clone());
        }
        self.storage.insert(&req.table, key, values.clone())?;
        Ok(DsqpResponse::ok(
            "insert",
            &req.table,
            vec![values],
            Some(1),
        ))
    }

    fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        let mut updated = Vec::new();
        for row in rows {
            // 检测 data 中是否包含运算符（$set/$inc 等）
            let has_operators = req
                .data
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());
            if has_operators {
                self.storage.update_atomic(&req.table, row.key, &req.data)?;
            } else {
                self.storage.update(&req.table, row.key, req.data.clone())?;
            }
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
                updated.push(new_row.values);
            }
        }
        let total = updated.len() as u64;
        Ok(DsqpResponse {
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        let count = rows.len();
        for row in rows {
            self.storage.delete(&req.table, row.key)?;
        }
        Ok(DsqpResponse {
            data: vec![],
            total: Some(count as u64),
            operation: "delete".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::protocol::AggregateFunction;

        let agg_spec = req.aggregate.as_ref().ok_or_else(|| {
            PksError::ValidationError("Aggregate 操作必须提供 aggregate 规格".into())
        })?;

        let stf = Self::extract_table_filters(&req.filters, &req.table);

        // MM 快速路径：简单 COUNT(*) 无 GROUP BY 无 filter 无 HAVING → O(1) 原子计数器
        if stf.is_empty()
            && agg_spec.group_by.is_empty()
            && agg_spec.having.is_empty()
            && agg_spec.aggregates.len() == 1
        {
            let agg = &agg_spec.aggregates[0];
            let is_count_star = agg.function == AggregateFunction::Count
                && matches!(agg.field.as_deref(), None | Some("*"));
            if is_count_star {
                let count = self.storage.count(&req.table)?;
                let alias = agg.alias.clone().unwrap_or_else(|| "count_*".into());
                let mut result_row = HashMap::new();
                result_row.insert(alias, json!(count));
                return Ok(DsqpResponse {
                    data: vec![result_row],
                    total: Some(1),
                    operation: "aggregate".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                });
            }
        }

        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        let group_by = &agg_spec.group_by;

        // GROUP BY 分组
        let mut groups: HashMap<Vec<(String, Value)>, Vec<&crate::storage::pks_backend::Row>> =
            HashMap::new();
        for row in &rows {
            let group_key: Vec<(String, Value)> = if group_by.is_empty() {
                vec![] // 无分组：所有行归为一组
            } else {
                group_by
                    .iter()
                    .filter_map(|f| row.values.get(f).map(|v| (f.clone(), v.clone())))
                    .collect()
            };
            groups.entry(group_key).or_default().push(row);
        }

        let mut result_data = Vec::new();
        for (group_key, group_rows) in &groups {
            let mut result_row = HashMap::new();

            // 写入 GROUP BY 字段值
            for (k, v) in group_key {
                result_row.insert(k.clone(), v.clone());
            }

            // 计算每个聚合函数
            for agg_field in &agg_spec.aggregates {
                let alias = agg_field.alias.clone().unwrap_or_else(|| {
                    format!(
                        "{:?}_{}",
                        agg_field.function,
                        agg_field.field.as_deref().unwrap_or("*")
                    )
                });

                let agg_value = match agg_field.function {
                    AggregateFunction::Count => {
                        json!(group_rows.len() as u64)
                    }
                    AggregateFunction::Sum => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let sum: f64 = group_rows
                            .iter()
                            .filter_map(|r| r.values.get(field).and_then(|v| v.as_f64()))
                            .sum();
                        json!(sum)
                    }
                    AggregateFunction::Avg => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let values: Vec<f64> = group_rows
                            .iter()
                            .filter_map(|r| r.values.get(field).and_then(|v| v.as_f64()))
                            .collect();
                        if values.is_empty() {
                            json!(0.0)
                        } else {
                            json!(values.iter().sum::<f64>() / values.len() as f64)
                        }
                    }
                    AggregateFunction::Max => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let max = group_rows
                            .iter()
                            .filter_map(|r| r.values.get(field).and_then(|v| v.as_f64()))
                            .fold(f64::NEG_INFINITY, f64::max);
                        if max == f64::NEG_INFINITY {
                            json!(Value::Null)
                        } else {
                            json!(max)
                        }
                    }
                    AggregateFunction::Min => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let min = group_rows
                            .iter()
                            .filter_map(|r| r.values.get(field).and_then(|v| v.as_f64()))
                            .fold(f64::INFINITY, f64::min);
                        if min == f64::INFINITY {
                            json!(Value::Null)
                        } else {
                            json!(min)
                        }
                    }
                };

                result_row.insert(alias, agg_value);
            }

            // HAVING 过滤：对聚合结果进行等值匹配
            if !agg_spec.having.is_empty() {
                let matches = agg_spec.having.iter().all(|(k, v)| {
                    result_row.get(k).map_or(false, |rv| rv == v)
                });
                if !matches {
                    continue;
                }
            }

            result_data.push(result_row);
        }

        let total = result_data.len() as u64;
        Ok(DsqpResponse {
            data: result_data,
            total: Some(total),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests
            .iter()
            .map(|req| {
                self.execute(req).unwrap_or_else(|e| DsqpResponse {
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
                })
            })
            .collect()
    }

    /// 执行批量事务（单请求批量模式）
    /// 原子性保证：全部成功则提交，任一失败则回滚
    pub fn execute_batch_transaction(
        &self,
        batch: &DsqpBatchTransaction,
    ) -> PksResult<Vec<DsqpResponse>> {
        // 使用 AtomicU64 生成事务ID，不依赖 uuid
        let txn_id = format!("txn-{}", TXN_ID_COUNTER.fetch_add(1, Ordering::SeqCst));

        // 开启事务
        self.storage.begin(&txn_id)?;

        let mut results = Vec::new();

        for (idx, req) in batch.operations.iter().enumerate() {
            // 跳过事务操作（在批量模式下不需要）
            if matches!(
                req.operation,
                DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
            ) {
                continue;
            }

            match self.execute(req) {
                Ok(res) => results.push(res),
                Err(e) => {
                    // 任一失败，回滚所有操作
                    let _ = self.storage.rollback(&txn_id);
                    return Err(PksError::TransactionError(format!(
                        "事务在第 {} 个操作失败: {}",
                        idx + 1,
                        e
                    )));
                }
            }
        }

        // 全部成功，提交事务
        self.storage.commit(&txn_id)?;
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::protocol::{AggregateSpec, AggregateField, AggregateFunction};
    use crate::storage::pks_backend::PksBackend;

    fn setup_test_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 表
        let user_entity = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();

        // accounts 表
        let account_entity = EntityDef {
            table_name: "accounts".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&account_entity).unwrap();

        // orders 表
        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "order_id".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "total_amount".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // products 表
        let product_entity = EntityDef {
            table_name: "products".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "product_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "stock".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&product_entity).unwrap();

        Arc::new(backend)
    }

    #[test]
    fn test_insert_and_select() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: HashMap::from([("name".into(), json!("Alice")), ("age".into(), json!(30))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert!(res.total.unwrap() >= 1);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
            fields: HashMap::from([("users".into(), vec!["id".into(), "name".into()])]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert!(res.total.unwrap() >= 1);
    }

    #[test]
    fn test_transaction_begin_commit() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 开始事务
        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: HashMap::from([("transaction_id".into(), json!("txn-test-001"))]),
            ..Default::default()
        };
        let begin_res = executor.execute(&begin_req).unwrap();
        assert_eq!(begin_res.operation, "begin");
        assert_eq!(begin_res.data[0]["status"], "active");

        // 提交事务
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "accounts".into(),
            data: HashMap::from([("transaction_id".into(), json!("txn-test-001"))]),
            ..Default::default()
        };
        let commit_res = executor.execute(&commit_req).unwrap();
        assert_eq!(commit_res.operation, "commit");
        assert_eq!(commit_res.data[0]["status"], "committed");
    }

    #[test]
    fn test_transaction_rollback() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 开始事务
        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: HashMap::from([("transaction_id".into(), json!("txn-test-002"))]),
            ..Default::default()
        };
        executor.execute(&begin_req).unwrap();

        // 回滚事务
        let rollback_req = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "accounts".into(),
            data: HashMap::from([("transaction_id".into(), json!("txn-test-002"))]),
            ..Default::default()
        };
        let rollback_res = executor.execute(&rollback_req).unwrap();
        assert_eq!(rollback_res.operation, "rollback");
        assert_eq!(rollback_res.data[0]["status"], "rolled_back");
    }

    #[test]
    fn test_a2b_transfer() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 初始化账户数据（不指定 id，使用自动生成的 key）
        let insert_a = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "accounts".into(),
            data: HashMap::from([("balance".into(), json!(1000.0))]),
            ..Default::default()
        };
        let res_a = executor.execute(&insert_a).unwrap();
        let id_a = res_a.data[0]["id"].as_i64().unwrap();

        let insert_b = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "accounts".into(),
            data: HashMap::from([("balance".into(), json!(500.0))]),
            ..Default::default()
        };
        let res_b = executor.execute(&insert_b).unwrap();
        let id_b = res_b.data[0]["id"].as_i64().unwrap();

        // 开始事务
        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: HashMap::from([("transaction_id".into(), json!("txn-transfer"))]),
            ..Default::default()
        };
        executor.execute(&begin_req).unwrap();

        // 执行原子更新（A 扣款 100）
        let update_a = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_a}))]),
            data: HashMap::from([("balance".into(), json!({ "$sub": 100.0 }))]),
            ..Default::default()
        };
        executor.execute(&update_a).unwrap();

        // 执行原子更新（B 收款 100）
        let update_b = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_b}))]),
            data: HashMap::from([("balance".into(), json!({ "$add": 100.0 }))]),
            ..Default::default()
        };
        executor.execute(&update_b).unwrap();

        // 提交事务
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "accounts".into(),
            data: HashMap::from([("transaction_id".into(), json!("txn-transfer"))]),
            ..Default::default()
        };
        executor.execute(&commit_req).unwrap();

        // 验证结果
        let check_a = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_a}))]),
            ..Default::default()
        };
        let res_a = executor.execute(&check_a).unwrap();
        assert_eq!(res_a.data[0]["balance"], 900.0);

        let check_b = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_b}))]),
            ..Default::default()
        };
        let res_b = executor.execute(&check_b).unwrap();
        assert_eq!(res_b.data[0]["balance"], 600.0);
    }

    #[test]
    fn test_batch_transaction_success() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 构建批量事务：创建订单 + 更新库存 + 更新余额 + 记录日志
        let batch = DsqpBatchTransaction {
            operations: vec![
                // 创建订单
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: HashMap::from([
                        ("order_id".into(), json!("ORD-20260604-001")),
                        ("user_id".into(), json!(123)),
                        ("total_amount".into(), json!(299.99)),
                        ("status".into(), json!("pending")),
                    ]),
                    ..Default::default()
                },
                // 更新库存（扣减）
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "products".into(),
                    filters: HashMap::from([(
                        "products".into(),
                        json!({"product_id": 456, "stock": {"$gte": 1}}),
                    )]),
                    data: HashMap::from([("stock".into(), json!({ "$dec": 1 }))]),
                    ..Default::default()
                },
                // 更新用户余额（扣减）
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "users".into(),
                    filters: HashMap::from([(
                        "users".into(),
                        json!({"user_id": 123, "balance": {"$gte": 299.99}}),
                    )]),
                    data: HashMap::from([("balance".into(), json!({ "$sub": 299.99 }))]),
                    ..Default::default()
                },
            ],
            isolation_level: None,
            timeout_ms: None,
        };

        // 执行批量事务
        let results = executor.execute_batch_transaction(&batch).unwrap();
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_batch_transaction_error_handling() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 构建会失败的批量事务
        let batch = DsqpBatchTransaction {
            operations: vec![
                // 第一个操作成功
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: HashMap::from([("name".into(), json!("TestUser"))]),
                    ..Default::default()
                },
                // 第二个操作失败（表不存在）
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "non_existent_table".into(),
                    data: HashMap::from([("value".into(), json!(123))]),
                    ..Default::default()
                },
            ],
            isolation_level: None,
            timeout_ms: None,
        };

        // 执行批量事务应该失败
        let result = executor.execute_batch_transaction(&batch);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("表不存在"));
    }

    #[test]
    fn test_having_filter_on_aggregate() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 插入测试数据：不同 user_id 的订单
        for i in 1..=5 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: HashMap::from([
                    ("order_id".into(), json!(format!("ORD-{}", i))),
                    ("user_id".into(), json!(1i64)),
                    ("total_amount".into(), json!(100.0 * i as f64)),
                    ("status".into(), json!("paid")),
                ]),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }
        // user_id=2 只有 1 个订单
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: HashMap::from([
                ("order_id".into(), json!("ORD-6")),
                ("user_id".into(), json!(2i64)),
                ("total_amount".into(), json!(50.0)),
                ("status".into(), json!("paid")),
            ]),
            ..Default::default()
        };
        executor.execute(&req).unwrap();

        // HAVING: 只返回订单数 > 3 的分组
        let req = DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "orders".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("cnt".into()),
                }],
                group_by: vec!["user_id".into()],
                having: HashMap::from([("cnt".into(), json!(5u64))]),
            }),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // 只有 user_id=1 有 5 个订单
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["cnt"], json!(5u64));
    }

    #[test]
    fn test_between_filter() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        // 插入不同 age 的用户
        for (name, age) in [("Alice", 20), ("Bob", 30), ("Charlie", 40), ("Dave", 50)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: HashMap::from([
                    ("name".into(), json!(name)),
                    ("age".into(), json!(age)),
                    ("balance".into(), json!(1000.0)),
                ]),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // Between: age 在 [25, 45] 之间
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"age": {"$between": [25, 45]}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Bob(30) 和 Charlie(40)
        let names: Vec<&str> = res.data.iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"Bob"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_regex_filter() {
        let backend = setup_test_db();
        let executor = DsqpExecutor::new(backend);

        for name in ["Alice", "Bob", "Charlie", "Alex", "David"] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: HashMap::from([
                    ("name".into(), json!(name)),
                    ("age".into(), json!(25i64)),
                    ("balance".into(), json!(1000.0)),
                ]),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // Regex: 以 A 开头的名字
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": {"$regex": "^A"}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Alex

        // Regex: 包含 "li" 的名字
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": {"$regex": "li"}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Charlie
    }
}
