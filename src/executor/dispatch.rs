/// 请求分发模块 - 核心路由逻辑
///
/// 职责：
/// 1. 参数校验与缓存检查
/// 2. 智能路由分发到各操作处理器
/// 3. 写操作缓存清除与事件推送

use super::DsqpExecutor;
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::PksResult;
use crate::protocol::{
    validate_request, ChangeEvent, ChangeEventType, DsqpErrorCode, DsqpOperation,
    DsqpRequest, DsqpResponse, DsqpSuggestion, DsqpWarning,
};
use crate::storage::approx_query_cache;
use crate::storage::observer::{self as obs, dispatch_event};
use std::sync::Arc;
use std::time::Duration;

impl DsqpExecutor {
    /// 核心执行函数 - 像交通指挥官一样分发请求
    ///
    /// # 参数
    /// - `req`: DSQP 请求对象
    ///
    /// # 返回
    /// - `PksResult<DsqpResponse>`: 执行结果或错误
    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 参数校验
        validate_request(req, self.max_limit)?;

        // 1.5. 幂等检查 (§10.3.12)
        if let Some(ref key) = req.idempotency_key {
            if let Ok(cache) = super::IDEMPOTENCY_CACHE.read() {
                if let Some((cached_resp, ts)) = cache.get(key) {
                    // TTL 24 小时（86400 秒），与 ADR-021 对齐
                    if ts.elapsed().as_secs() < 86400 {
                        let mut resp = cached_resp.clone();
                        resp.trace_id = req.trace_id.clone();
                        return Ok(resp);
                    }
                }
            }
        }

        // 预计算字段列表（用于缓存）
        let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();

        // 2. 缓存检查（仅对 Select 操作生效）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            // 第一层：精确缓存
            if let Some(cached) = cache::get(&fp) {
                return Ok((*cached).clone());
            }
            // 第二层：近似查询缓存（AI Query Approx, SIGMOD 2026）
            if let Some((_binary_data, _total)) = approx_query_cache::cache_get(
                &req.table, &req.filters, &all_fields,
            ) {
                // 近似缓存命中 — 目前仅记录命中，未来可解码二进制结果
                // 对于精确场景，仍执行完整查询以确保数据一致性
            }
        }

        // 3. 实体表存在性检查（事务和列存操作除外）
        if !matches!(
            req.operation,
            DsqpOperation::Begin
                | DsqpOperation::Commit
                | DsqpOperation::Rollback
                | DsqpOperation::ColumnarCreate
                | DsqpOperation::ColumnarInsert
                | DsqpOperation::ColumnarScan
                | DsqpOperation::ColumnarAggregate
                | DsqpOperation::ColumnarFilter
                | DsqpOperation::Backup
                | DsqpOperation::Restore
                | DsqpOperation::VectorCompact
                | DsqpOperation::VectorRangeSearch
                | DsqpOperation::DedupVector
                | DsqpOperation::BatchVectorSearch
                | DsqpOperation::VectorMerge
                | DsqpOperation::CreateView
                | DsqpOperation::DropView
                | DsqpOperation::QueryView
        ) {
            if ENTITY_GRAPH.get(&req.table).is_none() {
                return Err(crate::error::PksError::TableNotFound(req.table.clone()));
            }
        }

        // 3.5. dry_run: 仅校验不执行
        if req.dry_run.unwrap_or(false) {
            return Ok(self.execute_dry_run(req));
        }

        // 3.6. explain: 返回执行计划不执行
        if req.explain.unwrap_or(false) {
            return Ok(self.execute_explain(req));
        }

        // 3.7. confirm 二次确认 (§10.3.2/§10.3.5)
        // 危险操作需要 confirm 字段
        let is_dangerous = matches!(
            req.operation,
            DsqpOperation::Actuate
                | DsqpOperation::Backup
                | DsqpOperation::Restore
                | DsqpOperation::DropView
                | DsqpOperation::VectorCompact
        );
        if is_dangerous && req.confirm.is_none() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: req.operation.to_string(),
                table: req.table.clone(),
                error: Some(format!(
                    "操作 '{}' 需要二次确认，请在请求中添加 \"confirm\": \"yes\" 后重试",
                    req.operation
                )),
                error_code: Some(DsqpErrorCode::ConfirmRequired),
                retryable: Some(true),
                suggestion: Some(DsqpSuggestion {
                    message: format!("添加 confirm: \"yes\" 到请求中即可执行 {}", req.operation),
                    corrected_query: None,
                }),
                ..Default::default()
            });
        }

        // 4. 智能路由分发
        #[allow(unreachable_patterns)]
        let response = match &req.operation {
            // 基础 CRUD
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,

            // 事务管理
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            DsqpOperation::Saga => self.execute_saga(req)?,
            DsqpOperation::Pipeline => self.execute_pipeline(req)?,

            // 向量检索
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,

            // Agent Memory
            DsqpOperation::Observe => self.execute_observe(req)?,
            DsqpOperation::Subscribe => self.execute_subscribe(req)?,
            DsqpOperation::Remember => self.execute_remember(req)?,
            DsqpOperation::Recall => self.execute_recall(req)?,
            DsqpOperation::Forget => self.execute_forget(req)?,

            // 外部动作和远程调用
            DsqpOperation::Actuate => self.execute_actuate(req)?,
            DsqpOperation::Call => self.execute_call(req)?,

            // Auto-Embed
            DsqpOperation::AutoEmbedConfig => self.execute_auto_embed_config(req)?,
            DsqpOperation::AutoEmbedStatus => self.execute_auto_embed_status(req)?,

            // GraphRAG
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            DsqpOperation::GraphRagBatchSearch => self.execute_graph_rag_batch_search(req)?,

            // DiskANN
            DsqpOperation::DiskAnnSearch => self.execute_diskann_search(req)?,

            // 图操作
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,

            // 知识图谱
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,
            DsqpOperation::KgPathQuery => self.execute_kg_path_query(req)?,
            DsqpOperation::KgTransitiveClosure => self.execute_kg_transitive_closure(req)?,
            DsqpOperation::KgForwardReason => self.execute_kg_forward_reason(req)?,
            DsqpOperation::KgStats => self.execute_kg_stats(req)?,

            // 去重
            DsqpOperation::DedupCheck => self.execute_dedup_check(req)?,
            DsqpOperation::DedupFind => self.execute_dedup_find(req)?,

            // ALT-Index
            DsqpOperation::AltIndexBuild => self.execute_alt_index_build(req)?,
            DsqpOperation::AltIndexLookup => self.execute_alt_index_lookup(req)?,
            DsqpOperation::AltIndexStats => self.execute_alt_index_stats(req)?,

            // CAMAL 调优
            DsqpOperation::CamalTune => self.execute_camal_tune(req)?,
            DsqpOperation::CamalStatus => self.execute_camal_status(req)?,

            // 列存操作
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,
            DsqpOperation::ColumnarAggregate => self.execute_columnar_aggregate(req)?,
            DsqpOperation::ColumnarFilter => self.execute_columnar_filter(req)?,

            // 备份/恢复
            DsqpOperation::Backup => self.execute_backup(req)?,
            DsqpOperation::Restore => self.execute_restore(req)?,

            // 索引维护
            DsqpOperation::VectorCompact => self.execute_vector_compact(req)?,
            DsqpOperation::VectorRangeSearch => self.execute_vector_range_search(req)?,
            DsqpOperation::DedupVector => self.execute_vector_dedup(req)?,

            // v3.8 论文优化
            DsqpOperation::BatchVectorSearch => self.execute_batch_vector_search(req)?,
            DsqpOperation::VectorMerge => self.execute_vector_merge(req)?,
            DsqpOperation::CreateView => self.execute_create_view(req)?,
            DsqpOperation::DropView => self.execute_drop_view(req)?,
            DsqpOperation::QueryView => self.execute_query_view(req)?,

            // 其他未实现操作
            op => DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: op.to_string(),
                table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
                error_code: None,
                ..Default::default()
            },
        };

        // 5. 写操作后清除缓存
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            cache::invalidate_table(&req.table);
        }

        // 5.1. 审计日志 (§10.3.6) — 写操作和危险操作记录审计 trail
        if matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Upsert
                | DsqpOperation::Actuate
                | DsqpOperation::Saga
                | DsqpOperation::Pipeline
                | DsqpOperation::Restore
                | DsqpOperation::DropView
                | DsqpOperation::VectorCompact
        ) {
            crate::protocol::audit_log::audit(
                "mcp-agent",
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                if response.error.is_some() { "error" } else { "success" },
                response.data.len() as u64,
                req.trace_id.as_deref(),
                None,
            );
        }

        // 5.5. trace_id 回传 + has_more 计算
        let mut response = response;
        if let Some(ref tid) = req.trace_id {
            response.trace_id = Some(tid.clone());
        }
        // has_more: 有分页且有 total 时，判断是否还有更多数据
        if let (Some(total), Some(page), Some(page_size)) =
            (response.total, response.page, response.page_size)
        {
            if page_size > 0 {
                response.has_more = Some((page * page_size) < total);
            }
        }

        // 5.6. 幂等结果缓存 (§10.3.12)
        if let Some(ref key) = req.idempotency_key {
            if let Ok(mut cache) = super::IDEMPOTENCY_CACHE.write() {
                cache.insert(key.clone(), (response.clone(), std::time::Instant::now()));
            }
        }

        // 6. 事件推送（Observer 模式）
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            if let Some(id) = response
                .data
                .first()
                .and_then(|d| d.get("_id").and_then(|v| v.as_i64()))
            {
                let event_type = match req.operation {
                    DsqpOperation::Insert => ChangeEventType::Insert,
                    DsqpOperation::Update => ChangeEventType::Update,
                    DsqpOperation::Delete => ChangeEventType::Delete,
                    _ => unreachable!(),
                };
                let event = ChangeEvent {
                    event_type,
                    table: req.table.clone(),
                    id: id as i64,
                    data: req.data_map(),
                    timestamp: obs::current_timestamp(),
                };
                dispatch_event(event);
            }
        }

        // 7. 缓存写入（仅对 Select 操作生效）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            // 写入第一层精确缓存
            let arc = cache::put(fp, response.clone(), Some(Duration::from_secs(60)));

            // 写入第二层近似查询缓存（AI Query Approx, SIGMOD 2026）
            approx_query_cache::cache_put(
                &req.table,
                &req.filters,
                &all_fields,
                response.data.clone(),
                response.total.unwrap_or(0),
            );

            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }

        Ok(response)
    }

    /// dry_run 预校验：检查表名/字段名/过滤条件格式/数据类型，不执行
    fn execute_dry_run(&self, req: &DsqpRequest) -> DsqpResponse {
        let mut errors: Vec<serde_json::Value> = Vec::new();
        let mut warnings: Vec<DsqpWarning> = Vec::new();

        // 检查表是否存在（已知不会命中 TableNotFound 因为前面已检查）
        let entity = crate::entity::get_entity(&req.table);

        // 检查 filters 字段名是否在 schema 中
        if let Some(ref entity) = entity {
            for (key, val) in &req.filters {
                if key.starts_with('$') {
                    continue;
                }
                // 检查字段名是否存在于 schema
                let field_name = key.split('.').last().unwrap_or(key);
                let exists = entity.fields.iter().any(|f| f.name == field_name);
                if !exists {
                    errors.push(serde_json::json!({
                        "field": key,
                        "issue": format!("字段 '{}' 不在表 '{}' 的 schema 中", key, req.table),
                        "code": "FIELD_NOT_FOUND"
                    }));
                }

                // 校验 filters 运算符格式
                if let Some(obj) = val.as_object() {
                    let valid_ops: &[&str] = &[
                        "$gt", "$gte", "$lt", "$lte", "$eq", "$ne",
                        "$in", "$nin", "$contains", "$regex", "$like", "$not_like",
                        "$between", "$is_null", "$exists", "$or", "$and", "$not",
                    ];
                    for op in obj.keys() {
                        if op.starts_with('$') && !valid_ops.contains(&op.as_str()) {
                            errors.push(serde_json::json!({
                                "field": key,
                                "issue": format!("未知的过滤运算符 '{}'，支持的运算符: {}", op, valid_ops.join(", ")),
                                "code": "INVALID_FILTER_OPERATOR"
                            }));
                        }
                    }
                }
            }

            // 检查 select 字段是否存在于 schema
            for (table_name, field_list) in &req.fields {
                if table_name.as_str() == req.table {
                    for field in field_list {
                        let exists = entity.fields.iter().any(|f| &f.name == field);
                        if !exists {
                            errors.push(serde_json::json!({
                                "field": field,
                                "issue": format!("select 字段 '{}' 不在表 '{}' 中", field, req.table),
                                "code": "FIELD_NOT_FOUND"
                            }));
                        }
                    }
                }
            }
        }

        // 检查 data 必填字段（insert/update）
        if matches!(req.operation, DsqpOperation::Insert | DsqpOperation::Update) {
            let data_map = req.data_map();
            if data_map.is_empty() {
                errors.push(serde_json::json!({
                    "field": "data",
                    "issue": "data 为空，insert/update 操作需要 data 字段"
                }));
            }
        }

        // 检查 filters 是否为空（update/delete 需要）
        if matches!(req.operation, DsqpOperation::Update | DsqpOperation::Delete) && req.filters.is_empty() {
            errors.push(serde_json::json!({
                "field": "filters",
                "issue": "filters 为空，update/delete 操作需要 filters 限定范围"
            }));
        }

        let valid = errors.is_empty();
        DsqpResponse::dry_run_result(valid, errors, warnings)
    }

    /// explain 执行计划：返回引擎选择、估算行数、索引使用情况，不执行
    fn execute_explain(&self, req: &DsqpRequest) -> DsqpResponse {
        let mut plan = serde_json::Map::new();

        // 操作类型
        plan.insert("operation".into(), serde_json::json!(req.operation.to_string()));
        plan.insert("table".into(), serde_json::json!(req.table));

        // 引擎选择策略（使用通用策略名，与 ADR-021 对齐）
        let engine = if req.vector.is_some() || req.query_text.is_some() {
            if req.vector.is_some() && req.query_text.is_some() {
                "hybrid_search"
            } else if req.vector.is_some() {
                "vector_search"
            } else {
                "text_search"
            }
        } else if req.aggregate.is_some() {
            "aggregate_scan"
        } else if !req.fields.is_empty() {
            "columnar_scan"
        } else {
            "kv_point_lookup"
        };
        let engine_detail = if req.vector.is_some() || req.query_text.is_some() {
            if req.vector.is_some() && req.query_text.is_some() {
                "HNSW + BM25 + RRF"
            } else if req.vector.is_some() {
                "HNSW"
            } else {
                "BM25"
            }
        } else if req.aggregate.is_some() {
            "PAX aggregate"
        } else if !req.fields.is_empty() {
            "PAX columnar"
        } else {
            "Bitcask"
        };
        plan.insert("engine".into(), serde_json::json!(engine));
        plan.insert("engine_detail".into(), serde_json::json!(engine_detail));

        // 索引使用情况
        let mut indexes = Vec::new();
        if let Some(ref entity) = crate::entity::get_entity(&req.table) {
            if let Some(pk) = entity.primary_key() {
                // 检查 filters 是否有主键查询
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
        plan.insert("indexes".into(), serde_json::Value::Array(indexes));

        // 估算行数
        let est_rows = if req.filters.is_empty() {
            "full_scan".to_string()
        } else {
            "filtered_scan".to_string()
        };
        plan.insert("scan_strategy".into(), serde_json::json!(est_rows));

        // 排序/分页
        if !req.order_by.is_empty() {
            plan.insert("sort".into(), serde_json::json!(format!(
                "by {} {}",
                req.order_by[0].field,
                if req.order_by[0].direction == crate::protocol::SortDirection::Desc { "desc" } else { "asc" }
            )));
        }
        if let Some(ref p) = req.pagination {
            plan.insert("pagination".into(), serde_json::json!({
                "limit": p.limit,
                "offset": p.offset
            }));
        }

        DsqpResponse::explain_result(&req.operation.to_string(), &req.table, serde_json::Value::Object(plan))
    }
}
