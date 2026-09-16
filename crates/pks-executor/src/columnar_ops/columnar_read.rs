//! 列存读取操作模块
//!
//! 职责：
//! 1. 列存扫描（按列查询）
//! 2. 列存聚合（count/sum/avg/min/max/count_distinct）
//! 3. 列存过滤（$gt/$lt/$eq/$gte/$lte/$ne）

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::columnar_store::ColumnValue;
use serde_json::Value;
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 列存扫描
    ///
    /// # 参数
    /// - `req`: 包含 column（列名）
    pub fn execute_columnar_scan(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析列名
        let col_name = req
            .column
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("the column field must not be empty".into()))?;

        // 2. 获取列存表
        let tables = self
            .columnar_tables()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get columnar manager: {}", e)))?;
        let table = tables
            .get_table(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("columnar table {} not found", req.table)))?;

        // 3. 扫描列数据
        let values = table.scan_column(col_name);

        let data: Vec<HashMap<String, Value>> = values
            .into_iter()
            .map(|v| {
                let mut row = HashMap::new();
                row.insert(col_name.to_string(), Self::column_value_to_json(&v));
                row
            })
            .collect();

        // 4. 构建响应
        let total = data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "columnar_scan".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 列存聚合
    pub fn execute_columnar_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::columnar_store::Aggregation;

        let col_name = req
            .column
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("the column field must not be empty".into()))?;
        let agg_type = req.agg_type.as_deref().ok_or_else(|| {
            PksError::ValidationError(
                "the agg_type field must not be empty (count/sum/avg/min/max/count_distinct)".into(),
            )
        })?;

        let agg = match agg_type {
            "count" => Aggregation::Count,
            "count_non_null" => Aggregation::CountNonNull,
            "sum" => Aggregation::Sum,
            "avg" => Aggregation::Avg,
            "min" => Aggregation::Min,
            "max" => Aggregation::Max,
            "count_distinct" => Aggregation::CountDistinct,
            _ => {
                return Err(PksError::ValidationError(format!(
                    "unknown aggregate type: {}",
                    agg_type
                )));
            }
        };

        let tables = self
            .columnar_tables()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire columnar-manager lock: {}", e)))?;
        let table = tables
            .get_table(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("columnar table {} not found", req.table)))?;

        let result = table.aggregate(col_name, &agg);

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("aggregation".into(), json!(agg_type)),
                ("value".into(), json!(result)),
            ])],
            total: Some(1),
            operation: "columnar_aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 列存过滤
    pub fn execute_columnar_filter(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req
            .column
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("the column field must not be empty".into()))?;
        let filter_op = req.filter_op.as_deref().ok_or_else(|| {
            PksError::ValidationError("filter_op must not be empty ($gt/$lt/$eq/$gte/$lte/$ne)".into())
        })?;
        let filter_val = req
            .filter_value
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("filter_value must not be empty".into()))?;

        let tables = self
            .columnar_tables()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire columnar-manager lock: {}", e)))?;
        let table = tables
            .get_table(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("columnar table {} not found", req.table)))?;

        // 将 JSON filter_val 转为 ColumnValue 进行比较
        let target = match filter_val {
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    ColumnValue::I64(i)
                } else if let Some(f) = n.as_f64() {
                    ColumnValue::F64(f)
                } else {
                    ColumnValue::Null
                }
            }
            Value::String(s) => ColumnValue::Str(s.clone()),
            Value::Bool(b) => ColumnValue::Bool(*b),
            _ => ColumnValue::Null,
        };
        // 🟡-18.13 修复：未知 filter_op 原先落入 `_ => false` 静默返回 0 行（status:"success"），
        // 拼错的操作符（如 "$greated"）让调用方误以为无匹配数据。
        // 现提前校验，拼错时返回 ValidationError 而非空结果。
        const KNOWN_FILTER_OPS: &[&str] = &["$eq", "$ne", "$neq", "$gt", "$lt", "$gte", "$lte"];
        if !KNOWN_FILTER_OPS.contains(&filter_op) {
            return Err(PksError::ValidationError(format!(
                "unknown filter_op '{}'; supported operators are {}",
                filter_op,
                KNOWN_FILTER_OPS.join("/")
            )));
        }
        // CO1: 提取公共比较逻辑，消除 $gt/$lt/$gte/$lte 4 处重复模式
        let matched = table.filter_scan(col_name, |v| match filter_op {
            "$eq" => v == &target,
            "$ne" | "$neq" => v != &target,
            "$gt" => matches!(
                column_value_ordering(v, &target),
                Some(std::cmp::Ordering::Greater)
            ),
            "$lt" => matches!(
                column_value_ordering(v, &target),
                Some(std::cmp::Ordering::Less)
            ),
            "$gte" => matches!(
                column_value_ordering(v, &target),
                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
            ),
            "$lte" => matches!(
                column_value_ordering(v, &target),
                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
            ),
            // 已由上方 KNOWN_FILTER_OPS 校验保证不会走到这里
            _ => false,
        });

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("filter_op".into(), json!(filter_op)),
                ("matched_count".into(), json!(matched.len())),
                ("matched_rows".into(), json!(matched)),
            ])],
            total: Some(matched.len() as u64),
            operation: "columnar_filter".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

// ========================================================================
// 独立辅助函数（CO1：消除比较逻辑重复）
// ========================================================================

/// CO1: 列值比较的公共逻辑（消除 $gt/$lt/$gte/$lte 4 处重复模式）
///
/// 行为保持与原始内联代码一致：
/// - 双方均可转为 f64 → 数值比较
/// - 仅一方可转为 f64 → 返回 None（调用方按 false 处理）
/// - 双方均不可转为 f64 → 尝试字符串比较
fn column_value_ordering(v: &ColumnValue, target: &ColumnValue) -> Option<std::cmp::Ordering> {
    match (v.as_f64(), target.as_f64()) {
        (Some(a), Some(b)) => a.partial_cmp(&b),
        // 仅一方为数值时不回退字符串，保持与原实现一致
        (Some(_), None) | (None, Some(_)) => None,
        (None, None) => match (v.as_str(), target.as_str()) {
            (Some(a), Some(b)) => a.partial_cmp(b),
            _ => None,
        },
    }
}

#[cfg(test)]
mod columnar_read_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor_with_data() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        // 列存表 v: [10, 20, 30, 20]（DML 需超管 scope——fail-closed）
        let create = DsqpRequest {
            operation: DsqpOperation::ColumnarCreate,
            table: "cr".into(),
            via: HashMap::new(),
            data: json!({"columns": [{"name": "v", "type": "i64"}]}),
            ..Default::default()
        };
        let e2 = &e;
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                let _ = e2.execute(&create);
            },
        );
        let insert = DsqpRequest {
            operation: DsqpOperation::ColumnarInsert,
            table: "cr".into(),
            via: HashMap::new(),
            data: json!({"rows": [{"v": 10}, {"v": 20}, {"v": 30}, {"v": 20}]}),
            ..Default::default()
        };
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                let _ = e2.execute(&insert);
            },
        );
        e
    }

    fn cread_req(op: DsqpOperation, column: Option<&str>, agg: Option<&str>, fop: Option<&str>, fval: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "cr".into(),
            via: HashMap::new(),
            data: json!({}),
            column: column.map(String::from),
            agg_type: agg.map(String::from),
            filter_op: fop.map(String::from),
            filter_value: Some(fval),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    #[test]
    fn columnar_aggregate_family() {
        let e = executor_with_data();
        as_admin(&e, |e| {
            for (agg, expect) in [
                ("count", "4"),
                ("sum", "80"),     // 10+20+30+20
                ("avg", "20"),
                ("min", "10"),
                ("max", "30"),
                ("count_distinct", "3"), // 10/20/30
            ] {
                let resp = e
                    .execute(&cread_req(DsqpOperation::ColumnarAggregate, Some("v"), Some(agg), None, json!(null)))
                    .unwrap_or_else(|_| panic!("{agg}"));
                let s = serde_json::to_string(&resp.data).unwrap();
                assert!(s.contains(expect), "{agg} 含 {expect}: {s}");
            }
        })
    }

    #[test]
    fn columnar_aggregate_missing_fields_rejected() {
        let e = executor_with_data();
        as_admin(&e, |e| {
            let err = e
                .execute(&cread_req(DsqpOperation::ColumnarAggregate, None, Some("count"), None, json!(null)))
                .unwrap_err();
            assert!(err.to_string().contains("column"), "{err}");
            let err = e
                .execute(&cread_req(DsqpOperation::ColumnarAggregate, Some("v"), None, None, json!(null)))
                .unwrap_err();
            assert!(err.to_string().contains("agg_type"), "{err}");
        })
    }

    #[test]
    fn columnar_aggregate_unknown_type_rejected() {
        let e = executor_with_data();
        as_admin(&e, |e| {
            let err = e
                .execute(&cread_req(DsqpOperation::ColumnarAggregate, Some("v"), Some("median"), None, json!(null)))
                .unwrap_err();
            assert!(err.to_string().contains("unknown aggregate type"), "{err}");
        })
    }

    #[test]
    fn columnar_filter_ops() {
        let e = executor_with_data();
        as_admin(&e, |e| {
            for (op, val, expect_len) in [
                ("$gt", json!(20), 1), // 30
                ("$gte", json!(20), 3), // 20,30,20
                ("$lt", json!(20), 1),  // 10
                ("$eq", json!(20), 2),  // 20,20
                ("$ne", json!(20), 2),  // 10,30
            ] {
                let resp = e
                    .execute(&cread_req(DsqpOperation::ColumnarFilter, Some("v"), None, Some(op), val.clone()))
                    .unwrap_or_else(|_| panic!("{op}"));
                // 响应契约：单行汇总 {filter_op, matched_rows, matched_count}
                let count = resp.data[0]
                    .get("matched_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(u64::MAX);
                assert_eq!(
                    count, expect_len as u64,
                    "{op} {:?}: {:?}",
                    val, resp.data
                );
            }
        })
    }

    #[test]
    fn columnar_filter_missing_parts_rejected() {
        let e = executor_with_data();
        as_admin(&e, |e| {
            let err = e
                .execute(&cread_req(DsqpOperation::ColumnarFilter, Some("v"), None, None, json!(0)))
                .unwrap_err();
            assert!(err.to_string().contains("filter_op"), "{err}");
        })
    }
}
