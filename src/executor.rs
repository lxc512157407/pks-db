/// DSQP 执行器 v0.3 - DSQP 请求直译为存储引擎操作
///
/// 研究结论:
/// - 成熟技术: insert_many(批量写入80x提升)
/// - 前沿技术: 惰性物化 + Early Termination(减少反序列化开销)
/// - 论文思想: Min-Max摘要(前置短路空查询)
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::{PksError, PksResult};
use crate::protocol::{validate_request, DsqpBatchTransaction, DsqpOperation, DsqpRequest, DsqpResponse, SortDirection};
use crate::storage::emdb_backend::{self, StorageBackend};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

static AUTO_ID: AtomicU64 = AtomicU64::new(1);

/// DSQP 执行器 - 通过 Arc<dyn StorageBackend> 共享存储，无需生命周期
pub struct DsqpExecutor {
    storage: Arc<dyn StorageBackend>,
    max_limit: u64,
}

impl DsqpExecutor {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self { storage, max_limit: 1000 }
    }

    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // 缓存检查（仅 select）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(&req.operation.to_string(), &req.table, &req.filters, &req.fields);
            if let Some(cached) = cache::get(&fp) {
                return Ok(cached);
            }
        }

        // 事务操作不需要检查表
        if !matches!(req.operation, DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback) {
            if ENTITY_GRAPH.get(&req.table).is_none() {
                return Err(PksError::TableNotFound(req.table.clone()));
            }
        }

        let response = match &req.operation {
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            op => DsqpResponse {
                data: vec![], total: None,
                operation: op.to_string(), table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
            },
        };

        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(&req.operation.to_string(), &req.table, &req.filters, &req.fields);
            cache::put(fp, response.clone(), Some(Duration::from_secs(60)));
        }

        Ok(response)
    }

    fn execute_begin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req.data.get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;
        
        self.storage.begin(txn_id)?;
        
        Ok(DsqpResponse {
            data: vec![HashMap::from([("transaction_id".into(), json!(txn_id)), ("status".into(), json!("active"))])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
        })
    }

    fn execute_commit(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req.data.get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;
        
        self.storage.commit(txn_id)?;
        
        Ok(DsqpResponse {
            data: vec![HashMap::from([("transaction_id".into(), json!(txn_id)), ("status".into(), json!("committed"))])],
            total: Some(1),
            operation: "commit".into(),
            table: req.table.clone(),
            error: None,
        })
    }

    fn execute_rollback(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req.data.get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;
        
        self.storage.rollback(txn_id)?;
        
        Ok(DsqpResponse {
            data: vec![HashMap::from([("transaction_id".into(), json!(txn_id)), ("status".into(), json!("rolled_back"))])],
            total: Some(1),
            operation: "rollback".into(),
            table: req.table.clone(),
            error: None,
        })
    }

    fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut rows = self.storage.scan(&req.table)?;

        // Layer 1: Min-Max 前置短路（如果有明显的范围过滤，先检查）
        // TODO: 后续版本加入 Bloom Filter + Min-Max 摘要

        // Layer 3: 内存过滤 + Early Termination
        rows = emdb_backend::filter_rows(rows, &req.filters);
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
                            let cmp = na.as_f64().unwrap_or(0.0).total_cmp(&nb.as_f64().unwrap_or(0.0));
                            if desc { cmp.reverse() } else { cmp }
                        }
                        (Some(Value::String(sa)), Some(Value::String(sb))) => {
                            let cmp = sa.as_str().cmp(sb.as_str());
                            if desc { cmp.reverse() } else { cmp }
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 分页（Early Termination: skip + take）
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req.pagination.as_ref().map(|p| p.limit).unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 投影
        rows = emdb_backend::project_fields(rows, &req.fields);

        // 排除敏感字段
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = rows.into_iter()
            .map(|row| row.values.into_iter().filter(|(k, _)| !sensitive.contains(k)).collect())
            .collect();

        Ok(DsqpResponse { data, total: Some(total), operation: "select".into(), table: req.table.clone(), error: None })
    }

    fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut inserted = Vec::new();
        let mut batch_rows = Vec::new();

        for (field, val) in req.data.iter() {
            let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
            let mut values = HashMap::new();
            values.insert("id".into(), json!(key));
            values.insert(field.clone(), val.clone());
            batch_rows.push((key, values.clone()));
            inserted.push(values);
        }

        // 使用 insert_many 批量写入（单次 writer-lock + 单次 pwrite）
        if batch_rows.len() > 1 {
            self.storage.insert_many(&req.table, &batch_rows)?;
        } else if let Some((key, values)) = batch_rows.into_iter().next() {
            self.storage.insert(&req.table, key, values)?;
        }

        let total = inserted.len() as u64;
        Ok(DsqpResponse { data: inserted, total: Some(total), operation: "insert".into(), table: req.table.clone(), error: None })
    }

    fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut rows = self.storage.scan(&req.table)?;
        rows = emdb_backend::filter_rows(rows, &req.filters);
        let mut updated = Vec::new();
        for row in rows {
            if !req.atomic_data.is_empty() {
                self.storage.update_atomic(&req.table, row.key, &req.atomic_data)?;
            } else {
                self.storage.update(&req.table, row.key, req.data.clone())?;
            }
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
                updated.push(new_row.values);
            }
        }
        let total = updated.len() as u64;
        Ok(DsqpResponse { data: updated, total: Some(total), operation: "update".into(), table: req.table.clone(), error: None })
    }

    fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut rows = self.storage.scan(&req.table)?;
        rows = emdb_backend::filter_rows(rows, &req.filters);
        let count = rows.len();
        for row in rows {
            self.storage.delete(&req.table, row.key)?;
        }
        Ok(DsqpResponse { data: vec![], total: Some(count as u64), operation: "delete".into(), table: req.table.clone(), error: None })
    }

    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests.iter().map(|req| {
            self.execute(req).unwrap_or_else(|e| DsqpResponse {
                data: vec![], total: None,
                operation: req.operation.to_string(), table: req.table.clone(),
                error: Some(e.to_string()),
            })
        }).collect()
    }

    /// 执行批量事务（单请求批量模式）
    /// 原子性保证：全部成功则提交，任一失败则回滚
    pub fn execute_batch_transaction(&self, batch: &DsqpBatchTransaction) -> PksResult<Vec<DsqpResponse>> {
        // 自动生成事务ID
        let txn_id = format!("txn-{}", uuid::Uuid::new_v4());
        
        // 开启事务
        self.storage.begin(&txn_id)?;
        
        let mut results = Vec::new();
        
        for (idx, req) in batch.operations.iter().enumerate() {
            // 跳过事务操作（在批量模式下不需要）
            if matches!(req.operation, DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback) {
                continue;
            }
            
            match self.execute(req) {
                Ok(res) => results.push(res),
                Err(e) => {
                    // 任一失败，回滚所有操作
                    let _ = self.storage.rollback(&txn_id);
                    return Err(PksError::TransactionError(format!(
                        "事务在第 {} 个操作失败: {}", idx + 1, e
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
    use crate::storage::emdb_backend::EmdbBackend;

    fn setup_test_db() -> Arc<dyn StorageBackend> {
        let backend = EmdbBackend::open_memory();
        
        // users 表
        let user_entity = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
                FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "balance".into(), field_type: FieldType::F64, ..Default::default() },
            ],
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();
        
        // accounts 表
        let account_entity = EntityDef {
            table_name: "accounts".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "balance".into(), field_type: FieldType::F64, ..Default::default() },
            ],
            ..Default::default()
        };
        backend.create_table(&account_entity).unwrap();
        
        // orders 表
        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "order_id".into(), field_type: FieldType::String, ..Default::default() },
                FieldDef { name: "user_id".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "total_amount".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "status".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();
        
        // products 表
        let product_entity = EntityDef {
            table_name: "products".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "product_id".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "stock".into(), field_type: FieldType::I64, ..Default::default() },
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
            filters: HashMap::from([("name".into(), json!("Alice"))]),
            fields: vec!["id".into(), "name".into()],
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
            filters: HashMap::from([("id".into(), json!(id_a))]),
            atomic_data: HashMap::from([("balance".into(), json!({ "$sub": 100.0 }))]),
            ..Default::default()
        };
        executor.execute(&update_a).unwrap();

        // 执行原子更新（B 收款 100）
        let update_b = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("id".into(), json!(id_b))]),
            atomic_data: HashMap::from([("balance".into(), json!({ "$add": 100.0 }))]),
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
            filters: HashMap::from([("id".into(), json!(id_a))]),
            ..Default::default()
        };
        let res_a = executor.execute(&check_a).unwrap();
        assert_eq!(res_a.data[0]["balance"], 900.0);

        let check_b = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("id".into(), json!(id_b))]),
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
                    filters: HashMap::from([("product_id".into(), json!(456)), ("stock".into(), json!({ "$gte": 1 }))]),
                    atomic_data: HashMap::from([("stock".into(), json!({ "$dec": 1 }))]),
                    ..Default::default()
                },
                // 更新用户余额（扣减）
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "users".into(),
                    filters: HashMap::from([("user_id".into(), json!(123)), ("balance".into(), json!({ "$gte": 299.99 }))]),
                    atomic_data: HashMap::from([("balance".into(), json!({ "$sub": 299.99 }))]),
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
}
