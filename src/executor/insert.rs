/// 插入模块 - 负责处理 Insert 和 Upsert 操作
///
/// 职责：
/// 1. 数据验证和转换
/// 2. 自动生成主键（ID）
/// 3. 调用存储后端写入数据
/// 4. 触发自动索引（向量/文本）
///
/// 设计原则：
/// - 单一职责：只负责写入，不关心查询
/// - 自动化：ID 生成和索引自动完成
use super::DsqpExecutor;
use super::{AUTO_ID, TEXT_INDEXES};
use crate::cache;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::bm25::TextPostingIndex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

impl DsqpExecutor {
    /// 执行插入操作
    pub fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rows = req.data_array();
        let mut results = Vec::new();

        for row_data in &rows {
            let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
            let mut values = HashMap::new();
            values.insert("id".into(), json!(key));
            for (field, val) in row_data {
                values.insert(field.clone(), val.clone());
            }

            self.storage.insert(&req.table, key, values.clone())?;

            if let Some(ttl_secs) = req.ttl {
                if ttl_secs > 0 {
                    cache::register_ttl(&req.table, key, ttl_secs);
                }
            }

            // 调用 vector_ops 和 bm25 的索引逻辑
            Self::index_vector_if_present(&req.table, key, &values)?;
            Self::index_text_if_present(&req.table, key, &values);

            results.push(values);
        }

        let total = results.len() as u64;
        Ok(DsqpResponse::ok("insert", &req.table, results, Some(total)))
    }

    /// 执行 Upsert 操作
    pub fn execute_upsert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let filters = Self::extract_table_filters(&req.filters, &req.table);

        let existing = if filters.is_empty() {
            vec![]
        } else {
            self.storage.scan_filtered(&req.table, &filters)?
        };

        let result = if existing.is_empty() {
            let insert_resp = self.execute_insert(req)?;
            let mut data = insert_resp.data;
            for row in &mut data {
                row.insert("upsert_action".into(), json!("inserted"));
            }
            data
        } else {
            let key = existing[0].key;
            let data_map = req.data_map();

            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());

            if has_operators {
                self.storage.update_atomic(&req.table, key, &data_map)?;
            } else {
                self.storage.update(&req.table, key, data_map)?;
            }

            let mut updated = Vec::new();
            if let Some(new_row) = self.storage.get(&req.table, key)? {
                let mut row: HashMap<String, Value> = (*new_row)
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                row.insert("upsert_action".into(), json!("updated"));
                updated.push(row);
            }

            updated
        };

        let total = result.len() as u64;
        Ok(DsqpResponse {
            data: result,
            total: Some(total),
            operation: "upsert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 自动索引文本数据（兼容原始字段名：$text, content, text, body, description, title）
    pub(crate) fn index_text_if_present(table: &str, key: i64, values: &HashMap<String, Value>) {
        let text_val = values
            .get("$text")
            .or_else(|| values.get("content"))
            .or_else(|| values.get("text"))
            .or_else(|| values.get("body"))
            .or_else(|| values.get("description"))
            .or_else(|| values.get("title"));
        if let Some(text_val) = text_val {
            if let Some(text) = text_val.as_str() {
                if !text.is_empty() {
                    if let Ok(mut indexes) = TEXT_INDEXES.write() {
                        let index = indexes
                            .entry(table.to_string())
                            .or_insert_with(|| TextPostingIndex::new());
                        index.insert_doc(key as u64, text);
                    }
                }
            }
        }
    }
}
