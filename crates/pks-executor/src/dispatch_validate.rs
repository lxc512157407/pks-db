/// 请求校验模块 — dry_run 预校验与 explain 执行计划
///
/// 职责：
/// 1. dry_run: 仅校验不执行，检查表名/字段名/过滤条件格式/数据类型
/// 2. explain: 返回执行计划（引擎选择、估算行数、索引使用），不执行
use super::DsqpExecutor;
use crate::entity::EntityDef;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse, DsqpWarning};

impl DsqpExecutor {
    /// dry_run 预校验：检查表名/字段名/过滤条件格式/数据类型，不执行
    pub(crate) fn execute_dry_run(&self, req: &DsqpRequest) -> DsqpResponse {
        let mut errors: Vec<serde_json::Value> = Vec::new();
        let warnings: Vec<DsqpWarning> = Vec::new();

        // 检查表是否存在（已知不会命中 TableNotFound 因为前面已检查）
        let entity = self.get_entity(&req.table);

        // 仅当表 schema 已加载时，校验字段名与运算符
        if let Some(ref entity) = entity {
            Self::validate_filters_against_schema(entity, req, &mut errors);
            Self::validate_select_fields_against_schema(entity, req, &mut errors);
        }

        // 校验操作相关的必填项（data / filters）
        Self::validate_operation_requirements(req, &mut errors);

        let valid = errors.is_empty();
        DsqpResponse::dry_run_result(valid, errors, warnings, &req.table)
    }

    /// 校验 filters 中的字段名是否在 schema 中，并检查运算符合法性
    fn validate_filters_against_schema(
        entity: &EntityDef,
        req: &DsqpRequest,
        errors: &mut Vec<serde_json::Value>,
    ) {
        for (key, val) in &req.filters {
            if key.starts_with('$') {
                continue;
            }
            // 检查字段名是否存在于 schema（支持 a.b.c 路径，取末段名）
            let field_name = key.split('.').next_back().unwrap_or(key);
            let exists = entity.fields.iter().any(|f| f.name == field_name);
            if !exists {
                errors.push(serde_json::json!({
                    "field": key,
                    "issue": format!("field '{}' not in schema of table '{}'", key, req.table),
                    "message": format!("field '{}' not in schema of table '{}'", key, req.table),
                    "suggestion": format!("check schema or use a relation path like 'other_table.{}'", key),
                    "code": "FIELD_NOT_FOUND"
                }));
            }

            // 校验 filters 运算符格式
            Self::validate_filter_operator_keys(key, val, errors);
        }
    }

    /// 校验单个 filter 值对象中的运算符 key 是否在合法集合内
    fn validate_filter_operator_keys(
        key: &str,
        val: &serde_json::Value,
        errors: &mut Vec<serde_json::Value>,
    ) {
        let Some(obj) = val.as_object() else {
            return;
        };
        let valid_ops: &[&str] = &[
            "$gt",
            "$gte",
            "$lt",
            "$lte",
            "$eq",
            "$ne",
            "$in",
            "$nin",
            "$contains",
            "$regex",
            "$like",
            "$not_like",
            "$between",
            "$is_null",
            "$exists",
            "$or",
            "$and",
            "$not",
        ];
        for op in obj.keys() {
            if op.starts_with('$') && !valid_ops.contains(&op.as_str()) {
                errors.push(serde_json::json!({
                    "field": key,
                    "issue": format!("unknown filter operator '{}', supported: {}", op, valid_ops.join(", ")),
                    "message": format!("unknown filter operator '{}'", op),
                    "suggestion": format!("supported operators: {}", valid_ops.join(", ")),
                    "code": "INVALID_FILTER_OPERATOR"
                }));
            }
        }
    }

    /// 校验 select 字段列表是否都在当前表的 schema 中
    fn validate_select_fields_against_schema(
        entity: &EntityDef,
        req: &DsqpRequest,
        errors: &mut Vec<serde_json::Value>,
    ) {
        for (table_name, field_list) in &req.fields {
            if table_name.as_str() != req.table {
                continue;
            }
            for field in field_list {
                let exists = entity.fields.iter().any(|f| &f.name == field);
                if !exists {
                    errors.push(serde_json::json!({
                        "field": field,
                        "issue": format!("select field '{}' not in table '{}'", field, req.table),
                        "message": format!("select field '{}' not in table '{}'", field, req.table),
                        "suggestion": format!(
                            "remove it from select, or qualify a relation field as 'other_table.{}'", field),
                        "code": "FIELD_NOT_FOUND"
                    }));
                }
            }
        }
    }

    /// 校验操作级别的必填项：insert/update 需要 data；update/delete 需要 filters
    fn validate_operation_requirements(req: &DsqpRequest, errors: &mut Vec<serde_json::Value>) {
        // 检查 data 必填字段（insert/update）
        if matches!(req.operation, DsqpOperation::Insert | DsqpOperation::Update) {
            let data_map = req.data_map();
            if data_map.is_empty() {
                errors.push(serde_json::json!({
                    "field": "data",
                    "issue": "data is empty; insert/update operations require the data field"
                }));
            }
        }

        // 检查 filters 是否为空（update/delete 需要）
        if matches!(req.operation, DsqpOperation::Update | DsqpOperation::Delete)
            && req.filters.is_empty()
        {
            errors.push(serde_json::json!({
                "field": "filters",
                "issue": "filters is empty; update/delete operations require filters to bound the scope"
            }));
        }
    }

    /// explain 执行计划：返回引擎选择、估算行数、索引使用情况，不执行
    pub(crate) fn execute_explain(&self, req: &DsqpRequest) -> DsqpResponse {
        let mut plan = serde_json::Map::new();

        // 操作类型
        plan.insert(
            "operation".into(),
            serde_json::json!(req.operation.to_string()),
        );
        plan.insert("table".into(), serde_json::json!(req.table));

        // 引擎选择策略（使用通用策略名，与 ADR-021 对齐）
        let (engine, engine_detail) = self.resolve_engine(req);
        plan.insert("engine".into(), serde_json::json!(engine));
        plan.insert("engine_detail".into(), serde_json::json!(engine_detail));

        // 索引使用情况
        let indexes = self.resolve_indexes(req);
        plan.insert("indexes".into(), serde_json::Value::Array(indexes));

        // 估算行数
        let est_rows = if req.filters.is_empty() {
            "full_scan".to_string()
        } else {
            "filtered_scan".to_string()
        };
        plan.insert("scan_strategy".into(), serde_json::json!(est_rows));

        // 排序/分页
        self.resolve_sort_and_pagination(req, &mut plan);

        // plan38 S1：policy EXPLAIN--回放 strip-then-inject 管道的决策过程
        //（身份组 / 注入谓词 / 剥离的客户端引用 / 拒绝层）。对 filters 克隆
        // 求值：explain 不执行，也不改变后续真实执行的判定结果。
        if let Some(security) = self.explain_security(req) {
            plan.insert("security".into(), security);
        }

        DsqpResponse::explain_result(
            &req.operation.to_string(),
            &req.table,
            serde_json::Value::Object(plan),
        )
    }

    /// plan38 S1：对请求 filters 走一遍带 trace 的安全管道（不落任何状态），
    /// 输出 policy 决策树。读类操作（Select/向量检索）有 owner/RLS 注入面；
    /// 写类与内部表在此层无注入（skip 语义如实输出）。
    fn explain_security(&self, req: &DsqpRequest) -> Option<serde_json::Value> {
        let principal = crate::auth::current_principal();
        let mut filters = req.filters.clone();
        let mut owner_trace = crate::auth::OwnerDecisionTrace::default();
        // RLS：与 extract_table_filters 同语义（越权时 Err -> 如实记 denied）
        let rls_err = crate::auth::apply_rls_filters(&mut filters, &req.table, &self.rls_config)
            .err()
            .map(|e| e.to_string());
        let has_col = self
            .get_entity(&req.table)
            .is_some_and(|e| crate::auth::has_owner_field(&e.fields));
        let owner_err = crate::auth::apply_owner_read_filter_traced(
            &mut filters,
            &req.table,
            has_col,
            Some(&mut owner_trace),
        )
        .err()
        .map(|e| e.to_string());

        let denied_by = if owner_trace.denied {
            Some("ownership")
        } else if rls_err.is_some() {
            Some("rls")
        } else {
            None
        };
        let security = serde_json::json!({
            "principal": {
                "id": principal.as_ref().map(|p| p.id.clone()),
                "roles": principal.as_ref().map(|p| p.roles.clone()),
                "tenant": principal.as_ref().and_then(|p| p.tenant_id.clone()),
            },
            "rls": {
                "error": rls_err,
            },
            "ownership": &owner_trace,
            "verdict": if denied_by.is_some() { "denied" } else { "allowed" },
            "denied_by": denied_by,
            "owner_error": owner_err,
        });
        Some(security)
    }

    /// 解析引擎选择策略
    fn resolve_engine(&self, req: &DsqpRequest) -> (&'static str, &'static str) {
        if req.vector.is_some() || req.query_text.is_some() {
            if req.vector.is_some() && req.query_text.is_some() {
                ("hybrid_search", "HNSW + BM25 + RRF")
            } else if req.vector.is_some() {
                ("vector_search", "HNSW")
            } else {
                ("text_search", "BM25")
            }
        } else if req.aggregate.is_some() {
            ("aggregate_scan", "PAX aggregate")
        } else if !req.fields.is_empty() {
            ("columnar_scan", "PAX columnar")
        } else {
            ("kv_point_lookup", "Bitcask")
        }
    }

    /// 解析索引使用情况
    fn resolve_indexes(&self, req: &DsqpRequest) -> Vec<serde_json::Value> {
        let mut indexes = Vec::new();
        if let Some(ref entity) = self.get_entity(&req.table) {
            if let Some(pk) = entity.primary_key() {
                let has_pk = req.filters.keys().any(|k| k == &pk.name);
                if has_pk {
                    indexes.push(serde_json::json!({
                        "type": "primary_key",
                        "field": pk.name,
                        "strategy": "point_lookup"
                    }));
                }
            }
            for f in &entity.fields {
                if f.indexed && req.filters.contains_key(&f.name) {
                    indexes.push(serde_json::json!({
                        "type": "secondary_index",
                        "field": f.name
                    }));
                }
                if f.zone_map {
                    indexes.push(serde_json::json!({
                        "type": "zone_map",
                        "field": f.name
                    }));
                }
            }
        }
        indexes
    }

    /// 解析排序和分页信息
    fn resolve_sort_and_pagination(
        &self,
        req: &DsqpRequest,
        plan: &mut serde_json::Map<String, serde_json::Value>,
    ) {
        if !req.order_by.is_empty() {
            // is_empty 检查后 first() 理论上安全，get 防御性访问
            let first = match req.order_by.first() {
                Some(o) => o,
                None => return,
            };
            plan.insert(
                "sort".into(),
                serde_json::json!(format!(
                    "by {} {}",
                    first.field,
                    if first.direction == crate::protocol::SortDirection::Desc {
                        "desc"
                    } else {
                        "asc"
                    }
                )),
            );
        }
        if let Some(ref p) = req.pagination {
            plan.insert(
                "pagination".into(),
                serde_json::json!({
                    "limit": p.limit,
                    "offset": p.offset
                }),
            );
        }
    }
}

#[cfg(test)]
mod dry_run_explain_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "dv".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("dv".into(), entity);
        e
    }

    fn req(op: DsqpOperation, filters: HashMap<String, serde_json::Value>, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "dv".into(),
            via: HashMap::new(),
            data,
            filters,
            dry_run: Some(true),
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
    fn dry_run_valid_request_passes() {
        let e = executor();
        as_admin(&e, |e| {
            let r = req(
                DsqpOperation::Select,
                HashMap::from([("id".to_string(), json!(1))]),
                json!({}),
            );
            let resp = e.execute(&r).expect("dry run");
            assert!(resp.error.is_none());
            // 契约：valid 时 data 空 + status=success（errors 才走 data 行）
            assert_eq!(resp.status, "success");
            assert!(resp.data.is_empty(), "无错误 → 空 errors");
            assert!(e.storage.scan("dv").unwrap().is_empty(), "无副作用");
        })
    }

    #[test]
    fn dry_run_unknown_filter_field_flagged() {
        let e = executor();
        as_admin(&e, |e| {
            let r = req(
                DsqpOperation::Select,
                HashMap::from([("ghost_col".to_string(), json!(1))]),
                json!({}),
            );
            let resp = e.execute(&r).expect("dry run");
            let s = serde_json::to_string(&resp.data).unwrap();
            assert!(s.contains("FIELD_NOT_FOUND"), "未知字段标记: {s}");
            assert!(s.contains("ghost_col"), "{s}");
            assert_eq!(resp.status, "error", "invalid → error 态");
        })
    }

    #[test]
    fn dry_run_insert_missing_data_flagged() {
        let e = executor();
        as_admin(&e, |e| {
            let r = req(DsqpOperation::Insert, HashMap::new(), json!({}));
            let resp = e.execute(&r).expect("dry run");
            // 操作必填项校验（insert 缺 data → data 行承载 issue + error 态）
            assert_eq!(resp.status, "error", "valid=false");
            assert!(resp.data.iter().any(|row| serde_json::to_string(row).unwrap().contains("data is empty")),
                "data 必填提示: {:?}", resp.data);
        })
    }

    #[test]
    fn explain_returns_plan_shape() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = req(DsqpOperation::Select, HashMap::new(), json!({}));
            r.dry_run = Some(false);
            r.explain = Some(true);
            let resp = e.execute(&r).expect("explain");
            assert!(resp.error.is_none());
            // 契约：plan 走 resp.explain 字段（data 恒空）
            let plan = resp.explain.expect("plan 载体");
            let s = serde_json::to_string(&plan).unwrap();
            assert!(s.contains("engine"), "含引擎选择: {s}");
            assert!(s.contains("scan_strategy"), "{s}");
        })
    }
}

// plan41.1 P0 批次K：dry_run 校验矩阵 + explain 执行计划全臂
#[cfg(test)]
#[path = "dispatch_validate_cov_tests.rs"]
mod dispatch_validate_cov_tests;
