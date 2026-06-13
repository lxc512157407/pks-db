/// MCP Tool 实现：DSQP v1.5 智能路由层
///
/// 职责：
/// 1. 将 AI 传入的 9 个高层操作（operation）路由到 60 个内部 DsqpOperation
/// 2. 翻译 DSQP 数学运算符（> >= < <= = !=）为内部 $ 运算符（$gt $gte ...）
/// 3. 解析 select 点号跨表语法为内部 fields HashMap
/// 4. 向后兼容旧的底层操作名称（select, vector_search 等 51 个）
use crate::entity::EntityDef;
use crate::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest, OrderBy,
    Pagination, SortDirection,
};
use serde_json::{json, Value};
use std::collections::HashMap;

impl super::McpServer {
    // ════════════════════════════════════════════════════════════════════
    //  DSQP v1.5 统一操作入口
    // ════════════════════════════════════════════════════════════════════

    /// dsqp_execute：统一使用 operation 字段
    /// - 9 个高层操作（insert/query/...）→ 智能路由
    /// - 旧底层操作（select/vector_search/...）→ legacy 直通
    pub fn call_dsqp(&self, args: &Value) -> Result<String, String> {
        let op_str = args
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or("missing 'operation' field. Expected one of: insert|query|update|delete|transact|memory|watch|graph|actuate")?;

        let is_v2 = matches!(
            op_str,
            "insert"
                | "query"
                | "update"
                | "delete"
                | "transact"
                | "memory"
                | "watch"
                | "graph"
                | "actuate"
        );
        let req = if is_v2 {
            self.build_request_v2(args, op_str)?
        } else {
            self.build_request_legacy(args)?
        };

        // 调试日志：打印 DSQP → 内部 DsqpRequest 的翻译链路
        // 通过环境变量 PKS_MCP_DEBUG=1 开启
        if std::env::var("PKS_MCP_DEBUG").as_deref() == Ok("1") {
            eprintln!("┌─ DSQP 翻译链路 ───────────────────────────────");
            eprintln!(
                "│ [输入] operation = {} ({})",
                op_str,
                if is_v2 {
                    "v2 智能路由"
                } else {
                    "legacy 直通"
                }
            );
            eprintln!(
                "│ [输入] args      = {}",
                serde_json::to_string_pretty(args).unwrap_or_default()
            );
            eprintln!("│ [路由] {:?}", req.operation);
            eprintln!("│ [翻译] table    = {}", req.table);
            if !req.filters.is_empty() {
                eprintln!(
                    "│ [翻译] filters  = {}",
                    serde_json::to_string_pretty(&req.filters).unwrap_or_default()
                );
            }
            if !req.fields.is_empty() {
                eprintln!("│ [翻译] fields   = {:?}", req.fields);
            }
            if req.data != json!({}) {
                eprintln!(
                    "│ [翻译] data     = {}",
                    serde_json::to_string_pretty(&req.data).unwrap_or_default()
                );
            }
            if let Some(p) = &req.pagination {
                eprintln!(
                    "│ [翻译] pagination = limit={}, offset={}",
                    p.limit, p.offset
                );
            }
            eprintln!("└────────────────────────────────────────────────");
        }

        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    // ────────────────────────────────────────────────────────────────────
    //  DSQP v1.5 请求构建
    // ────────────────────────────────────────────────────────────────────

    /// 根据 operation（9 选 1）构建 DsqpRequest，自动路由到内部操作
    fn build_request_v2(&self, args: &Value, op: &str) -> Result<DsqpRequest, String> {
        let operation = route_operation(op, args)?;

        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        // 过滤条件：翻译数学运算符 → $ 运算符
        let filters: HashMap<String, Value> = args
            .get("filters")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .map(|f: HashMap<String, Value>| translate_filters(&f))
            .unwrap_or_default();

        // select 点号语法 → fields HashMap
        let fields: HashMap<String, Vec<String>> = args
            .get("select")
            .and_then(|v| v.as_array())
            .map(|arr| parse_select(arr, &table))
            .unwrap_or_default();

        let data = args.get("data").cloned().unwrap_or(json!({}));

        let mut req = DsqpRequest {
            operation,
            table,
            data,
            filters,
            fields,
            ..Default::default()
        };

        // ── 公共可选字段 ──
        if let Some(v) = args.get("top_k").and_then(|v| v.as_u64()) {
            req.top_k = Some(v as usize);
        }
        if let Some(v) = args.get("query_text").and_then(|v| v.as_str()) {
            req.query_text = Some(v.to_string());
        }
        if let Some(vec) = args.get("vector").and_then(|v| v.as_array()) {
            req.vector = Some(
                vec.iter()
                    .filter_map(|v| v.as_f64().map(|f| f as f32))
                    .collect(),
            );
        }
        if let Some(v) = args.get("score_threshold").and_then(|v| v.as_f64()) {
            req.score_threshold = Some(v as f32);
        }
        if let Some(v) = args.get("distinct").and_then(|v| v.as_bool()) {
            req.distinct = v;
        }
        if let Some(v) = args.get("ttl").and_then(|v| v.as_u64()) {
            req.ttl = Some(v);
        }
        if let Some(v) = args.get("since").and_then(|v| v.as_u64()) {
            req.since = Some(v);
        }

        // 分页（page/page_size 或旧版 limit/offset）
        let page = args.get("page").and_then(|v| v.as_u64()).unwrap_or(1);
        let page_size = args.get("page_size").and_then(|v| v.as_u64()).unwrap_or(20);
        if let Some(limit) = args.get("limit").and_then(|v| v.as_u64()) {
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            req.pagination = Some(Pagination { limit, offset });
        } else if page > 1 || page_size != 20 {
            req.pagination = Some(Pagination {
                limit: page_size,
                offset: (page.saturating_sub(1)) * page_size,
            });
        }

        // 排序（支持 dir: "asc"/"desc" 新格式，向后兼容 desc: bool 旧格式）
        if let Some(arr) = args.get("order_by").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(obj) = item.as_object() {
                    let field = obj.get("field").and_then(|v| v.as_str()).unwrap_or("");
                    if !field.is_empty() {
                        let direction = if let Some(dir) = obj.get("dir").and_then(|v| v.as_str()) {
                            // 新格式: {"field": "age", "dir": "desc"}
                            if dir.eq_ignore_ascii_case("desc") {
                                SortDirection::Desc
                            } else {
                                SortDirection::Asc
                            }
                        } else if obj.get("desc").and_then(|v| v.as_bool()).unwrap_or(false) {
                            // 旧格式: {"field": "age", "desc": true}
                            SortDirection::Desc
                        } else {
                            SortDirection::Asc
                        };
                        req.order_by.push(OrderBy {
                            field: field.to_string(),
                            direction,
                        });
                    }
                }
            }
        }

        // 聚合
        if let Some(agg) = args.get("aggregate").and_then(|v| v.as_object()) {
            let func_str = agg.get("type").and_then(|v| v.as_str()).unwrap_or("count");
            let field = agg.get("field").and_then(|v| v.as_str());
            req.aggregate = Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: parse_agg_func(func_str),
                    field: field.map(|s| s.to_string()),
                    alias: None,
                }],
                group_by: agg
                    .get("group_by")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
                having: HashMap::new(),
            });
        }

        // ── DSQP v1.5 协议字段 ──
        if let Some(v) = args.get("dry_run").and_then(|v| v.as_bool()) {
            req.dry_run = Some(v);
        }
        if let Some(v) = args.get("explain").and_then(|v| v.as_bool()) {
            req.explain = Some(v);
        }
        if let Some(v) = args.get("trace_id").and_then(|v| v.as_str()) {
            req.trace_id = Some(v.to_string());
        }
        if let Some(v) = args.get("idempotency_key").and_then(|v| v.as_str()) {
            req.idempotency_key = Some(v.to_string());
        }
        if let Some(v) = args.get("confirm").and_then(|v| v.as_str()) {
            req.confirm = Some(v.to_string());
        }
        if let Some(v) = args.get("scope").and_then(|v| v.as_str()) {
            req.scope = Some(v.to_string());
        }

        // ── watch action 传递（executor 用于区分 stop）──
        if op == "watch" {
            if let Some(action) = args.get("action").and_then(|v| v.as_str()) {
                req.data = json!({ "watch_action": action });
            }
        }

        // ── transact 专属字段 ──
        if op == "transact" {
            self.apply_transact_fields(&mut req, args)?;
        }

        Ok(req)
    }

    /// 填充 transact(saga/pipeline) 的步骤、补偿、错误策略
    fn apply_transact_fields(&self, req: &mut DsqpRequest, args: &Value) -> Result<(), String> {
        match req.operation {
            DsqpOperation::Saga => {
                let steps_arr = args
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .ok_or("transact(saga) requires 'steps' array")?;

                let default_table = steps_arr
                    .first()
                    .and_then(|s| s.get("table"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&req.table);
                if req.table.is_empty() {
                    req.table = default_table.to_string();
                }

                let saga_steps: Vec<crate::storage::saga::SagaStep> = steps_arr
                    .iter()
                    .map(|s| crate::storage::saga::SagaStep {
                        name: s
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        operation: s
                            .get("operation")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        table: s
                            .get("table")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        filters: s
                            .get("filters")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default(),
                        data: s
                            .get("data")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default(),
                        vector: s.get("vector").and_then(|v| v.as_array()).map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_f64().map(|f| f as f32))
                                .collect()
                        }),
                        query_text: s
                            .get("query_text")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                    })
                    .collect();

                // 补偿操作
                if let Some(comps) = args.get("compensations").and_then(|v| v.as_object()) {
                    for (k, v) in comps {
                        if let Ok(step) =
                            serde_json::from_value::<crate::storage::saga::SagaStep>(v.clone())
                        {
                            req.compensations.insert(k.clone(), step);
                        }
                    }
                }

                req.steps = saga_steps;
            }
            DsqpOperation::Pipeline => {
                let steps_arr = args
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .ok_or("transact(pipeline) requires 'steps' array")?;

                let default_table = steps_arr
                    .first()
                    .and_then(|s| s.get("table"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&req.table);
                if req.table.is_empty() {
                    req.table = default_table.to_string();
                }

                let pipe_steps: Vec<crate::storage::pipeline::PipelineStep> = steps_arr
                    .iter()
                    .map(|s| crate::storage::pipeline::PipelineStep {
                        name: s
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        operation: s
                            .get("operation")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        table: s
                            .get("table")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        filters: s
                            .get("filters")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default(),
                        data: s
                            .get("data")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default(),
                        when: s
                            .get("when")
                            .and_then(|v| serde_json::from_value(v.clone()).ok()),
                        retry: None,
                        repeat: None,
                        vector: None,
                        query_text: None,
                    })
                    .collect();

                req.pipeline_steps = pipe_steps;
                req.error_policy = args
                    .get("error_policy")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
            }
            _ => {}
        }
        Ok(())
    }

    // ════════════════════════════════════════════════════════════════════
    //  管理工具
    // ════════════════════════════════════════════════════════════════════

    /// create_table：创建表
    pub fn call_create_table(&self, args: &Value) -> Result<String, String> {
        let table_name = args
            .get("table_name")
            .and_then(|v| v.as_str())
            .ok_or("missing table_name")?;

        let fields_arr = args
            .get("fields")
            .and_then(|v| v.as_array())
            .ok_or("missing fields array")?;

        let mut fields = Vec::new();
        for f in fields_arr {
            let name = f
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("field missing name")?;
            let ft_str = f
                .get("field_type")
                .and_then(|v| v.as_str())
                .ok_or("field missing field_type")?;
            let field_type = match ft_str.to_lowercase().as_str() {
                "i64" | "int64" | "int" => crate::entity::FieldType::I64,
                "f64" | "float64" | "float" => crate::entity::FieldType::F64,
                "string" | "str" => crate::entity::FieldType::String,
                "bool" | "boolean" => crate::entity::FieldType::Bool,
                "bytes" | "binary" => crate::entity::FieldType::Bytes,
                _ => return Err(format!("unknown field_type: {}", ft_str)),
            };
            fields.push(crate::entity::FieldDef {
                name: name.to_string(),
                field_type,
                primary_key: f
                    .get("primary_key")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                nullable: f.get("nullable").and_then(|v| v.as_bool()).unwrap_or(false),
                indexed: f.get("indexed").and_then(|v| v.as_bool()).unwrap_or(false),
                zone_map: f.get("zone_map").and_then(|v| v.as_bool()).unwrap_or(false),
                ..Default::default()
            });
        }

        let entity = EntityDef {
            table_name: table_name.to_string(),
            fields,
            ..Default::default()
        };

        self.db.create_table(entity).map_err(|e| e.to_string())?;
        Ok(json!({ "status": "ok", "table": table_name, "fields": fields_arr.len() }).to_string())
    }

    /// list_tables：列出所有表
    pub fn call_list_tables(&self) -> Result<String, String> {
        let tables = crate::entity::list_entities();
        let table_info: Vec<Value> = tables
            .iter()
            .map(|t| {
                if let Some(entity) = crate::entity::get_entity(t) {
                    let fields: Vec<Value> = entity
                        .fields
                        .iter()
                        .map(|f| {
                            json!({
                                "name": f.name,
                                "type": f.field_type,
                                "primary_key": f.primary_key,
                                "nullable": f.nullable
                            })
                        })
                        .collect();
                    json!({
                        "name": t,
                        "fields": fields,
                        "primary_key": entity.primary_key().map(|pk| pk.name.clone())
                    })
                } else {
                    json!({ "name": t, "fields": [] })
                }
            })
            .collect();
        Ok(json!({ "tables": table_info }).to_string())
    }

    /// get_stats：获取数据库统计信息
    pub fn call_get_stats(&self) -> Result<String, String> {
        let cache = self.db.cache_stats();
        let tables = self.db.list_tables();
        Ok(json!({
            "tables": tables,
            "table_count": tables.len(),
            "cache": {
                "entries": cache.entries,
                "total_hits": cache.total_hits
            }
        })
        .to_string())
    }

    /// admin：管理操作（backup/restore）
    pub fn call_admin(&self, args: &Value) -> Result<String, String> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or("missing 'action' field. Expected: backup|restore")?;
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");

        let operation = match action {
            "backup" => DsqpOperation::Backup,
            "restore" => DsqpOperation::Restore,
            _ => {
                return Err(format!(
                    "unknown admin action: '{}' (expected: backup|restore)",
                    action
                ))
            }
        };

        let req = DsqpRequest {
            operation,
            data: json!({"path": path}),
            ..Default::default()
        };

        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    // ════════════════════════════════════════════════════════════════════
    //  Legacy 向后兼容
    // ════════════════════════════════════════════════════════════════════

    /// 旧版格式：直接使用 operation 字段（如 "select", "vector_search"）
    fn build_request_legacy(&self, args: &Value) -> Result<DsqpRequest, String> {
        let op_str = args
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or("missing operation")?;
        let operation = parse_legacy_operation(op_str)?;

        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let data = args.get("data").cloned().unwrap_or(json!({}));
        let filters: HashMap<String, Value> = args
            .get("filters")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let fields: HashMap<String, Vec<String>> = args
            .get("fields")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        let mut req = DsqpRequest {
            operation,
            table,
            data,
            filters,
            fields,
            ..Default::default()
        };

        if let Some(v) = args.get("top_k").and_then(|v| v.as_u64()) {
            req.top_k = Some(v as usize);
        }
        if let Some(v) = args.get("query_text").and_then(|v| v.as_str()) {
            req.query_text = Some(v.to_string());
        }
        if let Some(vec) = args.get("vector").and_then(|v| v.as_array()) {
            req.vector = Some(
                vec.iter()
                    .filter_map(|v| v.as_f64().map(|f| f as f32))
                    .collect(),
            );
        }
        if let Some(limit) = args.get("limit").and_then(|v| v.as_u64()) {
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            req.pagination = Some(Pagination { limit, offset });
        }
        if let Some(v) = args.get("score_threshold").and_then(|v| v.as_f64()) {
            req.score_threshold = Some(v as f32);
        }

        Ok(req)
    }
}

// ════════════════════════════════════════════════════════════════════════
//  智能路由：9 个 DSQP 操作 → 60 个内部 DsqpOperation
// ════════════════════════════════════════════════════════════════════════

/// 根据高层 op 和参数上下文，自动选择最优内部操作
fn route_operation(op: &str, args: &Value) -> Result<DsqpOperation, String> {
    match op {
        "insert" => route_insert(args),
        "query" => route_query(args),
        "update" => Ok(DsqpOperation::Update),
        "delete" => route_delete(args),
        "transact" => route_transact(args),
        "memory" => route_memory(args),
        "watch" => route_watch(args),
        "graph" => route_graph(args),
        "actuate" => route_actuate(args),
        _ => Err(format!(
            "unknown operation: '{}' (expected: insert|query|update|delete|transact|memory|watch|graph|actuate)",
            op
        )),
    }
}

/// insert 路由：根据数据特征选择 Insert / Upsert / KgAddTriple / GraphAddEdge / ColumnarInsert
fn route_insert(args: &Value) -> Result<DsqpOperation, String> {
    if args.get("subject").is_some() {
        return Ok(DsqpOperation::KgAddTriple);
    }
    if args.get("src").is_some() && args.get("dst").is_some() {
        return Ok(DsqpOperation::GraphAddEdge);
    }
    if args
        .get("upsert")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(DsqpOperation::Upsert);
    }
    if args
        .get("columnar")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(DsqpOperation::ColumnarInsert);
    }
    Ok(DsqpOperation::Insert)
}

/// query 路由：根据参数自动选择 Select / VectorSearch / TextSearch / HybridSearch / Aggregate / DedupFind / Columnar*
fn route_query(args: &Value) -> Result<DsqpOperation, String> {
    let has_vector = args.get("vector").is_some();
    let has_text = args.get("query_text").is_some();

    // 混合检索：同时提供 vector + query_text
    if has_vector && has_text {
        return Ok(DsqpOperation::HybridSearch);
    }
    // 向量检索
    if has_vector {
        return Ok(DsqpOperation::VectorSearch);
    }
    // 全文检索
    if has_text {
        return Ok(DsqpOperation::TextSearch);
    }
    // 聚合查询
    if args.get("aggregate").is_some() {
        return Ok(DsqpOperation::Aggregate);
    }
    // 去重查找
    if args.get("dedup_threshold").is_some() {
        return Ok(DsqpOperation::DedupFind);
    }
    // 列存查询
    if args
        .get("columnar")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        if args.get("filter_op").is_some() {
            return Ok(DsqpOperation::ColumnarFilter);
        }
        if args.get("agg_type").is_some() {
            return Ok(DsqpOperation::ColumnarAggregate);
        }
        return Ok(DsqpOperation::ColumnarScan);
    }
    // 默认：PK 精确查找 / Zone Map 扫描
    Ok(DsqpOperation::Select)
}

/// delete 路由：Delete / DropView / Forget
fn route_delete(args: &Value) -> Result<DsqpOperation, String> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if action == "forget" {
        return Ok(DsqpOperation::Forget);
    }
    if args.get("view").and_then(|v| v.as_str()).is_some() || action == "drop_view" {
        return Ok(DsqpOperation::DropView);
    }
    Ok(DsqpOperation::Delete)
}

/// transact 路由：Saga / Pipeline / Begin / Commit / Rollback
fn route_transact(args: &Value) -> Result<DsqpOperation, String> {
    let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("saga");
    match mode {
        "saga" => Ok(DsqpOperation::Saga),
        "pipeline" => Ok(DsqpOperation::Pipeline),
        "begin" => Ok(DsqpOperation::Begin),
        "commit" => Ok(DsqpOperation::Commit),
        "rollback" => Ok(DsqpOperation::Rollback),
        _ => Err(format!(
            "unknown transact mode: '{}' (expected: saga|pipeline|begin|commit|rollback)",
            mode
        )),
    }
}

/// memory 路由：Remember / Recall / Forget
fn route_memory(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .or_else(|| args.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("remember");
    match action {
        "remember" | "store" => Ok(DsqpOperation::Remember),
        "recall" | "search" => Ok(DsqpOperation::Recall),
        "forget" | "delete" => Ok(DsqpOperation::Forget),
        _ => Ok(DsqpOperation::Remember),
    }
}

/// watch 路由：Observe / Subscribe
fn route_watch(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .or_else(|| args.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("observe");
    match action {
        "observe" | "start" | "push" => Ok(DsqpOperation::Observe),
        "subscribe" | "poll" => Ok(DsqpOperation::Subscribe),
        "stop" => Ok(DsqpOperation::Subscribe), // stop: 复用 subscribe 路由，在 executor 中通过 action 字段区分
        _ => Ok(DsqpOperation::Observe),
    }
}

/// graph 路由：知识图谱 / Graph Stream / 列存分析 / GraphRAG
fn route_graph(args: &Value) -> Result<DsqpOperation, String> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");

    // ── 知识图谱 ──
    if args.get("subject").is_some() || action.starts_with("kg") {
        if args.get("predicates").is_some() || action == "kg_path" {
            return Ok(DsqpOperation::KgPathQuery);
        }
        if args.get("max_depth").is_some() {
            return Ok(DsqpOperation::KgTransitiveClosure);
        }
        if action == "kg_stats" {
            return Ok(DsqpOperation::KgStats);
        }
        if action == "kg_reason" || action == "kg_forward_reason" {
            return Ok(DsqpOperation::KgForwardReason);
        }
        return Ok(DsqpOperation::KgQuery);
    }

    // ── Graph Stream ──
    if args.get("node").is_some() {
        return Ok(DsqpOperation::GraphQueryDegree);
    }
    if args.get("src").is_some() && args.get("dst").is_some() {
        return Ok(DsqpOperation::GraphQueryEdge);
    }
    if action == "top_nodes" {
        return Ok(DsqpOperation::GraphTopNodes);
    }

    // ── 列存分析 ──
    if args.get("column").is_some() || action.starts_with("columnar") {
        if args.get("filter_op").is_some() || action == "columnar_filter" {
            return Ok(DsqpOperation::ColumnarFilter);
        }
        if args.get("agg_type").is_some() || action == "columnar_aggregate" {
            return Ok(DsqpOperation::ColumnarAggregate);
        }
        return Ok(DsqpOperation::ColumnarScan);
    }

    // ── GraphRAG ──
    match action {
        "graph_rag_search" | "rag_search" => Ok(DsqpOperation::GraphRagSearch),
        "graph_rag_communities" | "rag_communities" => Ok(DsqpOperation::GraphRagCommunities),
        "graph_rag_batch_search" | "rag_batch" => Ok(DsqpOperation::GraphRagBatchSearch),
        _ => Ok(DsqpOperation::GraphQueryEdge),
    }
}

/// actuate 路由：系统维护操作（索引 / 视图 / 压缩 / ALT-Index / CAMAL / Auto-Embedding）
fn route_actuate(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("actuate");
    match action {
        "actuate" | "" => Ok(DsqpOperation::Actuate),
        "alt_index" | "build_index" => Ok(DsqpOperation::AltIndexBuild),
        "alt_lookup" | "alt_index_lookup" => Ok(DsqpOperation::AltIndexLookup),
        "alt_stats" | "alt_index_stats" => Ok(DsqpOperation::AltIndexStats),
        "camal_tune" | "tune" => Ok(DsqpOperation::CamalTune),
        "camal_status" => Ok(DsqpOperation::CamalStatus),
        "compact" | "vector_compact" => Ok(DsqpOperation::VectorCompact),
        "merge" | "vector_merge" => Ok(DsqpOperation::VectorMerge),
        "create_view" => Ok(DsqpOperation::CreateView),
        "drop_view" => Ok(DsqpOperation::DropView),
        "query_view" => Ok(DsqpOperation::QueryView),
        "auto_embed_config" | "embed_config" => Ok(DsqpOperation::AutoEmbedConfig),
        "auto_embed_status" | "embed_status" => Ok(DsqpOperation::AutoEmbedStatus),
        "graph_rag_insert" | "rag_insert" => Ok(DsqpOperation::GraphRagInsert),
        "diskann_search" => Ok(DsqpOperation::DiskAnnSearch),
        "dedup_vector" => Ok(DsqpOperation::DedupVector),
        "batch_vector_search" => Ok(DsqpOperation::BatchVectorSearch),
        "vector_range_search" => Ok(DsqpOperation::VectorRangeSearch),
        "columnar_create" => Ok(DsqpOperation::ColumnarCreate),
        _ => Ok(DsqpOperation::Actuate),
    }
}

// ════════════════════════════════════════════════════════════════════════
//  过滤器翻译：数学运算符 → 内部 $ 运算符
// ════════════════════════════════════════════════════════════════════════

/// DSQP 数学运算符 (>, >=, <, <=, =, !=) → 内部 $ 运算符 ($gt, $gte, $lt, $lte, $eq, $ne)
/// 已是 $ 格式的原样保留，兼容两种格式混合使用。
fn translate_filters(filters: &HashMap<String, Value>) -> HashMap<String, Value> {
    filters
        .iter()
        .map(|(k, v)| (k.clone(), translate_filter_value(v)))
        .collect()
}

fn translate_filter_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            // 逻辑运算符 $and/$or/$nor：递归翻译嵌套元素
            for logical in &["$and", "$or", "$nor"] {
                if map.len() == 1 && map.contains_key(*logical) {
                    if let Some(arr) = map[*logical].as_array() {
                        let new_arr: Vec<Value> = arr
                            .iter()
                            .map(|item| match item {
                                Value::Object(m) => {
                                    let translated: HashMap<String, Value> = m
                                        .iter()
                                        .map(|(k, v)| (k.clone(), translate_filter_value(v)))
                                        .collect();
                                    serde_json::to_value(&translated)
                                        .unwrap_or_else(|_| item.clone())
                                }
                                _ => item.clone(),
                            })
                            .collect();
                        let mut new_map = serde_json::Map::new();
                        new_map.insert((*logical).to_string(), Value::Array(new_arr));
                        return Value::Object(new_map);
                    }
                }
            }

            // $not：递归翻译
            if map.len() == 1 && map.contains_key("$not") {
                let mut new_map = serde_json::Map::new();
                new_map.insert("$not".to_string(), translate_filter_value(&map["$not"]));
                return Value::Object(new_map);
            }

            // 检查是否包含数学运算符
            let has_math = map
                .keys()
                .any(|k| matches!(k.as_str(), ">" | ">=" | "<" | "<=" | "=" | "!="));
            if has_math {
                let mut new_map = serde_json::Map::new();
                for (k, val) in map {
                    let new_k = match k.as_str() {
                        ">" => "$gt",
                        ">=" => "$gte",
                        "<" => "$lt",
                        "<=" => "$lte",
                        "=" => "$eq",
                        "!=" => "$ne",
                        _ => k.as_str(),
                    }
                    .to_string();
                    new_map.insert(new_k, val.clone());
                }
                Value::Object(new_map)
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

// ════════════════════════════════════════════════════════════════════════
//  Select 解析：点号跨表语法 → fields HashMap
// ════════════════════════════════════════════════════════════════════════

/// ["name", "age", "orders.amount"] → {"<main_table>": ["name", "age"], "orders": ["amount"]}
fn parse_select(select: &[Value], main_table: &str) -> HashMap<String, Vec<String>> {
    let mut fields: HashMap<String, Vec<String>> = HashMap::new();
    for item in select {
        if let Some(s) = item.as_str() {
            if let Some(dot_pos) = s.find('.') {
                let (table_part, field_part) = s.split_at(dot_pos);
                let field = &field_part[1..]; // 跳过点号
                if !table_part.is_empty() && !field.is_empty() {
                    fields
                        .entry(table_part.to_string())
                        .or_default()
                        .push(field.to_string());
                }
            } else if !s.is_empty() {
                fields
                    .entry(main_table.to_string())
                    .or_default()
                    .push(s.to_string());
            }
        }
    }
    fields
}

// ════════════════════════════════════════════════════════════════════════
//  辅助函数
// ════════════════════════════════════════════════════════════════════════

fn parse_agg_func(s: &str) -> AggregateFunction {
    match s.to_lowercase().as_str() {
        "count" | "count_distinct" => AggregateFunction::Count,
        "sum" => AggregateFunction::Sum,
        "avg" | "average" | "mean" => AggregateFunction::Avg,
        "max" => AggregateFunction::Max,
        "min" => AggregateFunction::Min,
        _ => AggregateFunction::Count,
    }
}

// ════════════════════════════════════════════════════════════════════════
//  Legacy 操作解析（全 60 个内部操作的向后兼容）
// ════════════════════════════════════════════════════════════════════════

fn parse_legacy_operation(op_str: &str) -> Result<DsqpOperation, String> {
    match op_str.to_lowercase().as_str() {
        "select" => Ok(DsqpOperation::Select),
        "insert" => Ok(DsqpOperation::Insert),
        "upsert" => Ok(DsqpOperation::Upsert),
        "update" => Ok(DsqpOperation::Update),
        "delete" => Ok(DsqpOperation::Delete),
        "aggregate" => Ok(DsqpOperation::Aggregate),
        "vector_search" | "vectorsearch" => Ok(DsqpOperation::VectorSearch),
        "text_search" | "textsearch" => Ok(DsqpOperation::TextSearch),
        "hybrid_search" | "hybridsearch" => Ok(DsqpOperation::HybridSearch),
        "observe" => Ok(DsqpOperation::Observe),
        "actuate" => Ok(DsqpOperation::Actuate),
        "subscribe" => Ok(DsqpOperation::Subscribe),
        "remember" => Ok(DsqpOperation::Remember),
        "recall" => Ok(DsqpOperation::Recall),
        "forget" => Ok(DsqpOperation::Forget),
        "saga" => Ok(DsqpOperation::Saga),
        "pipeline" => Ok(DsqpOperation::Pipeline),
        "call" => Ok(DsqpOperation::Call),
        "begin" => Ok(DsqpOperation::Begin),
        "commit" => Ok(DsqpOperation::Commit),
        "rollback" => Ok(DsqpOperation::Rollback),
        "dedup_check" => Ok(DsqpOperation::DedupCheck),
        "dedup_find" => Ok(DsqpOperation::DedupFind),
        "graph_add_edge" => Ok(DsqpOperation::GraphAddEdge),
        "graph_query_edge" => Ok(DsqpOperation::GraphQueryEdge),
        "graph_query_degree" => Ok(DsqpOperation::GraphQueryDegree),
        "graph_top_nodes" => Ok(DsqpOperation::GraphTopNodes),
        "alt_index_build" => Ok(DsqpOperation::AltIndexBuild),
        "alt_index_lookup" => Ok(DsqpOperation::AltIndexLookup),
        "alt_index_stats" => Ok(DsqpOperation::AltIndexStats),
        "camal_tune" => Ok(DsqpOperation::CamalTune),
        "camal_status" => Ok(DsqpOperation::CamalStatus),
        "kg_add_triple" => Ok(DsqpOperation::KgAddTriple),
        "kg_query" => Ok(DsqpOperation::KgQuery),
        "kg_path_query" => Ok(DsqpOperation::KgPathQuery),
        "kg_transitive_closure" => Ok(DsqpOperation::KgTransitiveClosure),
        "kg_forward_reason" => Ok(DsqpOperation::KgForwardReason),
        "kg_stats" => Ok(DsqpOperation::KgStats),
        "columnar_create" => Ok(DsqpOperation::ColumnarCreate),
        "columnar_insert" => Ok(DsqpOperation::ColumnarInsert),
        "columnar_scan" => Ok(DsqpOperation::ColumnarScan),
        "columnar_aggregate" => Ok(DsqpOperation::ColumnarAggregate),
        "columnar_filter" => Ok(DsqpOperation::ColumnarFilter),
        "auto_embed_config" => Ok(DsqpOperation::AutoEmbedConfig),
        "auto_embed_status" => Ok(DsqpOperation::AutoEmbedStatus),
        "graph_rag_insert" => Ok(DsqpOperation::GraphRagInsert),
        "graph_rag_search" => Ok(DsqpOperation::GraphRagSearch),
        "graph_rag_communities" => Ok(DsqpOperation::GraphRagCommunities),
        "graph_rag_batch_search" => Ok(DsqpOperation::GraphRagBatchSearch),
        "diskann_search" => Ok(DsqpOperation::DiskAnnSearch),
        "backup" => Ok(DsqpOperation::Backup),
        "restore" => Ok(DsqpOperation::Restore),
        "vector_compact" => Ok(DsqpOperation::VectorCompact),
        "vector_range_search" => Ok(DsqpOperation::VectorRangeSearch),
        "dedup_vector" => Ok(DsqpOperation::DedupVector),
        "batch_vector_search" => Ok(DsqpOperation::BatchVectorSearch),
        "vector_merge" => Ok(DsqpOperation::VectorMerge),
        "create_view" => Ok(DsqpOperation::CreateView),
        "drop_view" => Ok(DsqpOperation::DropView),
        "query_view" => Ok(DsqpOperation::QueryView),
        _ => Err(format!("unknown operation: {}", op_str)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_route_query_select() {
        let args = json!({"table": "users"});
        assert_eq!(
            route_operation("query", &args).unwrap(),
            DsqpOperation::Select
        );
    }

    #[test]
    fn test_route_query_vector() {
        let args = json!({"vector": [0.1, 0.2]});
        assert_eq!(
            route_operation("query", &args).unwrap(),
            DsqpOperation::VectorSearch
        );
    }

    #[test]
    fn test_route_query_hybrid() {
        let args = json!({"vector": [0.1], "query_text": "hello"});
        assert_eq!(
            route_operation("query", &args).unwrap(),
            DsqpOperation::HybridSearch
        );
    }

    #[test]
    fn test_route_insert_upsert() {
        let args = json!({"upsert": true});
        assert_eq!(
            route_operation("insert", &args).unwrap(),
            DsqpOperation::Upsert
        );
    }

    #[test]
    fn test_translate_filters() {
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({">=": 18, "<": 65}));
        filters.insert("name".to_string(), json!({"!=": "admin"}));
        filters.insert("status".to_string(), json!("active"));
        let result = translate_filters(&filters);
        assert_eq!(result["age"], json!({"$gte": 18, "$lt": 65}));
        assert_eq!(result["name"], json!({"$ne": "admin"}));
        assert_eq!(result["status"], json!("active"));
    }

    #[test]
    fn test_parse_select() {
        let select = vec![
            json!("name"),
            json!("age"),
            json!("orders.amount"),
            json!("orders.date"),
        ];
        let fields = parse_select(&select, "users");
        assert_eq!(fields["users"], vec!["name", "age"]);
        assert_eq!(fields["orders"], vec!["amount", "date"]);
    }

    #[test]
    fn test_parse_agg_func() {
        assert_eq!(parse_agg_func("count"), AggregateFunction::Count);
        assert_eq!(parse_agg_func("SUM"), AggregateFunction::Sum);
        assert_eq!(parse_agg_func("avg"), AggregateFunction::Avg);
    }
}
