/// DSQP 执行器 - 将 DSQP 请求直译为存储引擎操作
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::{PksError, PksResult};
use crate::protocol::{validate_request, DsqpOperation, DsqpRequest, DsqpResponse, SortDirection};
use crate::storage::redb_backend::{self, StorageBackend};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

static AUTO_ID: AtomicU64 = AtomicU64::new(1);

/// DSQP 执行器
pub struct DsqpExecutor {
    storage: Arc<dyn StorageBackend>,
    max_limit: u64,
    cache_ttl: Option<Duration>,
}

impl DsqpExecutor {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self { storage, max_limit: 1000, cache_ttl: Some(Duration::from_secs(60)) }
    }

    /// 执行 DSQP 请求
    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // 缓存检查（仅 select）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(&req.operation.to_string(), &req.table, &req.filters, &req.fields);
            if let Some(cached) = cache::get(&fp) {
                return Ok(cached);
            }
        }

        if ENTITY_GRAPH.get(&req.table).is_none() {
            return Err(PksError::TableNotFound(req.table.clone()));
        }

        let response = match &req.operation {
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            op => DsqpResponse {
                data: vec![], total: None,
                operation: op.to_string(), table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
            },
        };

        // 写入缓存
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(&req.operation.to_string(), &req.table, &req.filters, &req.fields);
            cache::put(fp, response.clone(), self.cache_ttl);
        }

        Ok(response)
    }

    fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut rows = self.storage.scan(&req.table)?;
        rows = redb_backend::filter_rows(rows, &req.filters);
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

        // 分页
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req.pagination.as_ref().map(|p| p.limit).unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 投影
        rows = redb_backend::project_fields(rows, &req.fields);

        // 排除敏感字段
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = rows.into_iter()
            .map(|row| row.values.into_iter().filter(|(k, _)| !sensitive.contains(k)).collect())
            .collect();

        Ok(DsqpResponse { data, total: Some(total), operation: "select".into(), table: req.table.clone(), error: None })
    }

    fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut inserted = Vec::new();
        for (_i, (field, val)) in req.data.iter().enumerate() {
            let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
            let mut values = HashMap::new();
            values.insert("id".into(), json!(key));
            values.insert(field.clone(), val.clone());
            self.storage.insert(&req.table, key, values.clone())?;
            inserted.push(values);
        }
        let total = inserted.len() as u64;
        Ok(DsqpResponse { data: inserted, total: Some(total), operation: "insert".into(), table: req.table.clone(), error: None })
    }

    fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut rows = self.storage.scan(&req.table)?;
        rows = redb_backend::filter_rows(rows, &req.filters);
        let mut updated = Vec::new();
        for row in rows {
            self.storage.update(&req.table, row.key, req.data.clone())?;
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
                updated.push(new_row.values);
            }
        }
        let total = updated.len() as u64;
        Ok(DsqpResponse { data: updated, total: Some(total), operation: "update".into(), table: req.table.clone(), error: None })
    }

    fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut rows = self.storage.scan(&req.table)?;
        rows = redb_backend::filter_rows(rows, &req.filters);
        let count = rows.len();
        for row in rows {
            self.storage.delete(&req.table, row.key)?;
        }
        Ok(DsqpResponse { data: vec![], total: Some(count as u64), operation: "delete".into(), table: req.table.clone(), error: None })
    }

    /// 批量执行
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests.iter().map(|req| {
            self.execute(req).unwrap_or_else(|e| DsqpResponse {
                data: vec![], total: None,
                operation: req.operation.to_string(), table: req.table.clone(),
                error: Some(e.to_string()),
            })
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::storage::redb_backend::RedbBackend;
    use tempfile::tempdir;

    fn setup_test_db() -> (tempfile::TempDir, Arc<RedbBackend>) {
        let dir = tempdir().unwrap();
        let backend = Arc::new(RedbBackend::new());
        backend.open(&dir.path().join("test.db")).unwrap();
        let user_entity = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, sensitive: false, default: None },
                FieldDef { name: "name".into(), field_type: FieldType::String, primary_key: false, nullable: false, sensitive: false, default: None },
                FieldDef { name: "age".into(), field_type: FieldType::I64, primary_key: false, nullable: true, sensitive: false, default: None },
                FieldDef { name: "email".into(), field_type: FieldType::String, primary_key: false, nullable: true, sensitive: true, default: None },
            ],
            relations: std::collections::HashMap::new(),
        };
        backend.create_table(&user_entity).unwrap();
        (dir, backend)
    }

    #[test]
    fn test_insert_and_select() {
        let (_dir, backend) = setup_test_db();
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
            sensitive: vec!["email".into()],
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.data[0].get("name").unwrap(), &json!("Alice"));
    }
}
