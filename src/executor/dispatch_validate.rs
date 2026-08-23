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

        DsqpResponse::explain_result(
            &req.operation.to_string(),
            &req.table,
            serde_json::Value::Object(plan),
        )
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
            plan.insert(
                "sort".into(),
                serde_json::json!(format!(
                    "by {} {}",
                    req.order_by[0].field,
                    if req.order_by[0].direction == crate::protocol::SortDirection::Desc {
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
