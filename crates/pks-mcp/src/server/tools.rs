/// MCP Tool 实现：DSQP v1.5 智能路由层
///
/// 职责：
/// 1. 将 AI 传入的 9 个高层操作（operation）路由到 60 个内部 DsqpOperation
/// 2. 翻译 DSQP 数学运算符（> >= < <= = !=）为内部 $ 运算符（$gt $gte ...）
/// 3. 解析 select 点号跨表语法为内部 fields HashMap
/// 4. 向后兼容旧的底层操作名称（select, vector_search 等 51 个）
///
/// 模块拆分结构：
/// - 本文件：call_dsqp（统一入口）+ build_request_v2（v2 请求构建）
/// - tools_transact：事务（saga/pipeline）字段填充 + legacy 请求构建
/// - tools_admin：管理/运维工具方法（create_table/list_tables/get_stats/admin）
/// - tools_route：9 个 DSQP 操作 → 内部 DsqpOperation 的智能路由
/// - tools_translate：过滤器翻译、select 解析、聚合函数解析、legacy 操作解析等辅助函数
use crate::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest, OrderBy,
    Pagination, SortDirection,
};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::tools_route::route_operation;
use super::tools_translate::{parse_agg_func, parse_select, translate_filters};

impl super::McpServer {
    // ════════════════════════════════════════════════════════════════════
    //  DSQP v1.5 统一操作入口
    // ════════════════════════════════════════════════════════════════════

    /// dsqp_execute：统一使用 operation 字段
    /// - 9 个高层操作（insert/query/...）→ 智能路由
    /// - 旧底层操作（select/vector_search/...）→ legacy 直通
    #[allow(clippy::cognitive_complexity)] // MCP 工具路由包含多个操作分支（9个高层操作+legacy直通），拆分会破坏业务完整性
    pub fn call_dsqp(&self, args: &Value) -> Result<String, String> {
        let op_str = args
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or("missing 'operation' field. Expected one of: insert|query|update|delete|transact|memory|watch|graph|actuate")?;

        // B74: MCP 入口操作级鉴权 — 通过环境变量 PKS_MCP_ALLOWED_OPS 收紧
        // 默认（未设置）为全开放，保持向后兼容；运维设置后仅允许白名单内操作
        // 例：PKS_MCP_ALLOWED_OPS="query,select" 将拒绝 write 类操作
        if let Ok(allowed) = std::env::var("PKS_MCP_ALLOWED_OPS") {
            let allowed_set: std::collections::HashSet<&str> = allowed
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if !allowed_set.is_empty() && !allowed_set.contains(op_str) {
                return Err(format!(
                    "operation '{}' is not in the MCP allow-list (PKS_MCP_ALLOWED_OPS={})",
                    op_str, allowed
                ));
            }
        }

        // 必需字段验证（安全关键）：防止误操作导致数据丢失
        // B54: 必需字段不能为 null，防止 null 值绕过验证导致静默全表操作
        match op_str {
            "insert" => match args.get("data") {
                None | Some(serde_json::Value::Null) => {
                    return Err("Missing required 'data' field for insert operation".to_string());
                }
                _ => {}
            },
            "update" => {
                // 安全关键：update 必须同时提供 data 和 filters
                // 缺 filters → 全表更新（危险）；缺 data → 空更新或误清空字段
                match args.get("data") {
                    None | Some(serde_json::Value::Null) => {
                        return Err("Missing required 'data' field for update operation. Without data, no fields would be updated".to_string());
                    }
                    _ => {}
                }
                match args.get("filters") {
                    None | Some(serde_json::Value::Null) => {
                        return Err("Missing required 'filters' field for update operation. Without filters, all rows would be updated, which is unsafe".to_string());
                    }
                    _ => {}
                }
            }
            "delete" => match args.get("filters") {
                None | Some(serde_json::Value::Null) => {
                    return Err("Missing required 'filters' field for delete operation. Without filters, all rows would be deleted, which is catastrophic".to_string());
                }
                _ => {}
            },
            _ => {}
        }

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
                | "admin"
        );

        // v1.6 S3：admin 双通道闸门（admin_enabled == false → 拒绝）
        if op_str == "admin" && !self.db.admin_enabled {
            // F1 同口径：结构化信封（AI 可程序化读 error_code），非纯文本 Err
            let envelope = crate::protocol::DsqpResponse {
                status: "error".into(),
                operation: "admin".into(),
                error: Some(
                    "admin operations are disabled (set admin_enabled=true in config)".into(),
                ),
                error_code: Some(pks_common::protocol_types::DsqpErrorCode::OperationNotSupported),
                retryable: Some(false),
                ..Default::default()
            };
            return serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string());
        }

        // actuate 管理子动作拦截：create_table/list_tables/drop_table/get_stats/
        // backup|restore 这组能力只存在于 McpServer 层（tools_admin）。
        // DC-1（v1.6/ADR-034）已移除 confirm 通道；毁灭性操作的确认唯一走
        // DSQP 意图闸门（meta.why / pending_confirmation / confirm_token）。
        // MCP 入口认证（HTTP API key / stdio 本地）承担入口鉴权，
        // 不在此层重复实现确认逻辑。
        if op_str == "actuate" {
            // target=internal + action=call 特判（spec §2.9「调用内部子操作」）：
            // params 是嵌套 DSQP 操作，递归 call_dsqp 执行并回包——经 db.execute
            // 全链路（意图闸门/鉴权/审计），ADR-039 整链语义在此通道成立。
            if args.get("target").and_then(|v| v.as_str()) == Some("internal")
                && args.get("action").and_then(|v| v.as_str()) == Some("call")
            {
                return match args.get("params") {
                    Some(inner) if inner.get("operation").is_some() => self.call_dsqp(inner),
                    _ => Err(
                        "actuate internal call requires params.operation (nested DSQP request)"
                            .to_string(),
                    ),
                };
            }
            if let Some(action) = args.get("action").and_then(|v| v.as_str()) {
                match action {
                    "list_tables" | "get_stats" => {
                        return if action == "list_tables" {
                            self.call_list_tables()
                        } else {
                            self.call_get_stats()
                        };
                    }
                    "create_table" => {
                        // 参数适配：DSQP 协议面用 table 字段（与 select/insert 一致），
                        // call_create_table 期望 table_name（/mcp 工具 schema 形态）
                        if args.get("table_name").is_none()
                            && let Some(t) = args.get("table").and_then(|v| v.as_str())
                        {
                            let mut adapted = args.clone();
                            if let Some(obj) = adapted.as_object_mut() {
                                obj.insert("table_name".to_string(), json!(t));
                            }
                            return self.call_create_table(&adapted);
                        }
                        return self.call_create_table(args);
                    }
                    "drop_table" => {
                        let table = args
                            .get("table")
                            .and_then(|v| v.as_str())
                            .ok_or("missing 'table' field for drop_table")?;
                        return self
                            .db
                            .drop_table(table)
                            .map(|_| {
                                json!({ "status": "ok", "table": table, "dropped": true })
                                    .to_string()
                            })
                            .map_err(|e| e.to_string());
                    }
                    "backup" | "restore" => {
                        return self.call_admin(args);
                    }
                    _ => {}
                }
            }
        }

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

        // DSQP v1.6 错误信封统一（spec §标准错误码体系）：执行失败不再是纯文本
        // Err——包装成结构化 DsqpResponse（error/error_code/retryable），AI 可程序化
        // 处理。error_code 由 PksError 统一映射（DsqpResponse::from_error）。
        // S23.0 fail-closed 适配：call_dsqp 是本地直调入口（无网络面），
        // rmcp_engine 的 OAuth/API Key 认证层不在此路径上。本地直调 =
        // 可信管理通道，注入 super_admin 身份（与 plan31 2.1 直调入口定位
        // 一致）。无此注入则 S23.0 后所有 DML 被权限闸门拒（anonymous）。
        let resp = match crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("mcp-local-direct")),
            None,
            || self.db.execute(&req),
        ) {
            Ok(r) => r,
            Err(e) => {
                let table = req.table.as_str();
                let envelope = crate::protocol::DsqpResponse::from_error(
                    &req.operation.to_string(),
                    table,
                    &e,
                );
                return serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string());
            }
        };
        serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())
    }

    // ────────────────────────────────────────────────────────────────────
    //  DSQP v1.5 请求构建
    // ────────────────────────────────────────────────────────────────────

    /// 根据 operation（9 选 1）构建 DsqpRequest，自动路由到内部操作
    /// 复杂度来自 9 种 operation 的逐分支请求构建。
    #[allow(clippy::cognitive_complexity)]
    fn build_request_v2(&self, args: &Value, op: &str) -> Result<DsqpRequest, String> {
        let operation = route_operation(op, args)?;

        // v1.6 S3：admin 双通道 — 直接透传 action + data，不走通用字段翻译
        if operation == DsqpOperation::Admin {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .ok_or("missing 'action' field for admin operation")?;
            // F2 补遗（admin 分支）：meta 意图容器同步透传——admin
            // backup/restore 属无条件危险集，meta.why/confirm_token 丢失
            // 会让挑战-响应对 admin 通道整体失效（此前提前 return 漏提取）
            // data 剥离 meta（协议容器；混入会让确认重发的指纹因 confirm_token
            // 入 data 而必变——同 tools_admin 口径）
            let mut admin_data = args.clone();
            if let Some(obj) = admin_data.as_object_mut() {
                obj.remove("meta");
            }
            let meta = args.get("meta").and_then(|m| {
                serde_json::from_value::<crate::protocol::request::RequestMeta>(m.clone()).ok()
            });
            return Ok(DsqpRequest {
                operation: DsqpOperation::Admin,
                action: Some(action.to_string()),
                data: admin_data,
                meta,
                ..Default::default()
            });
        }

        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        // D7 歧义推断材料（spec §3.3 自动推断）：主表全字段集 + 一跳关联表
        // 字段映射（首个命中表胜出——多表同名全返回形态属 JOIN 响应层）。
        // filters 与 select 两处共用。
        let main_field_names: std::collections::HashSet<String> = self
            .db
            .get_entity(&table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default();
        // 字段 → 全部命中表（多表同名全返回形态：select 展开为多条限定名，
        // spec §3.3"直接全部返回并用点号区分"；filters 取首表——过滤条件
        // 多值无语义）。保持插入序（邻接边序）保证输出稳定。
        let mut relation_field_tables: HashMap<String, Vec<String>> = HashMap::new();
        {
            let adj = self.db.relation_graph.adjacency.read();
            if let Some(edges) = adj.get(&table) {
                for edge in edges {
                    if let Some(entity) = self.db.get_entity(&edge.target_table) {
                        for fld in &entity.fields {
                            relation_field_tables
                                .entry(fld.name.clone())
                                .or_default()
                                .push(edge.target_table.clone());
                        }
                    }
                }
            }
        }
        // 过滤条件：翻译数学运算符 → $ 运算符 + D7 歧义推断
        //（裸字段不在主表、一跳关联表有同名 → 点号限定；多命中取首表）
        let filters: HashMap<String, Value> = args
            .get("filters")
            .and_then(|v| serde_json::from_value::<HashMap<String, Value>>(v.clone()).ok())
            .map(|f| {
                let rewritten: HashMap<String, Value> = f
                    .into_iter()
                    .map(|(k, v)| {
                        if !k.contains('.')
                            && !k.starts_with('$')
                            && !main_field_names.contains(&k)
                            && let Some(first) =
                                relation_field_tables.get(&k).and_then(|t| t.first())
                        {
                            (format!("{first}.{k}"), v)
                        } else {
                            (k, v)
                        }
                    })
                    .collect();
                translate_filters(&rewritten)
            })
            .unwrap_or_default();

        // select 点号语法 → fields HashMap
        // 硬化：select 字段数上限，防止恶意超长数组构造巨大 HashMap
        const MAX_SELECT_FIELDS: usize = 256;
        // D6：主表 JSON（object）字段集（嵌套路径判别依据——点号前缀命中
        // 则视为同记录嵌套字段而非跨表字段）。schema 未加载时 None = 纯拆分退化。
        let main_object_fields: std::collections::HashSet<String> = self
            .db
            .get_entity(&table)
            .map(|e| {
                e.fields
                    .iter()
                    .filter(|f| f.field_type == crate::entity::FieldType::Json)
                    .map(|f| f.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let main_object_refs: std::collections::HashSet<&str> =
            main_object_fields.iter().map(|s| s.as_str()).collect();
        // D7（续）：select 裸字段的歧义推断——材料（main_field_names/
        // relation_field_tables）已在上方构建，此处改写数组：
        // 裸字段 + 主表无此列 + 关联表有 → 展开为**每个命中表**的限定名
        //（spec §3.3 多表同名"全部返回并用点号区分"）
        let select_arr: Option<Vec<Value>> =
            args.get("select").and_then(|v| v.as_array()).map(|arr| {
                let mut out: Vec<Value> = Vec::with_capacity(arr.len());
                for item in arr.iter().take(MAX_SELECT_FIELDS) {
                    match item.as_str() {
                        Some(s) if !s.contains('.') => {
                            if !main_field_names.contains(s)
                                && !main_object_fields.contains(s)
                                && let Some(tables) = relation_field_tables.get(s)
                                && !tables.is_empty()
                            {
                                for t in tables {
                                    out.push(json!(format!("{t}.{s}")));
                                }
                            } else {
                                out.push(item.clone());
                            }
                        }
                        _ => out.push(item.clone()),
                    }
                }
                out
            });
        let fields: HashMap<String, Vec<String>> = select_arr
            .map(|arr| {
                parse_select(
                    &arr,
                    &table,
                    if main_object_refs.is_empty() {
                        None
                    } else {
                        Some(&main_object_refs)
                    },
                )
            })
            .unwrap_or_default();

        let data = args.get("data").cloned().unwrap_or(json!({}));

        // 请求层 sensitive：动态隐藏指定字段（安全关键，必须从用户参数提取）
        let sensitive: Vec<String> = args
            .get("sensitive")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .take(64) // 上限防止滥用
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let mut req = DsqpRequest {
            operation,
            table,
            data,
            filters,
            fields,
            sensitive,
            ..Default::default()
        };

        // 分段填充各可选字段组（每段独立，互不依赖）
        self.apply_common_optional_fields(&mut req, args);
        self.apply_pagination(&mut req, args)?;
        self.apply_order_by(&mut req, args);
        self.apply_aggregate(&mut req, args)?;
        self.apply_dsqp_v15_fields(&mut req, args);

        // watch action/subscription_id 传递（executor 用于区分 stop/pull 与定位订阅）
        if op == "watch"
            && let Some(action) = args.get("action").and_then(|v| v.as_str())
        {
            // spec §2.8：poll/stop 携带顶层 subscription_id → 执行器从 data 读
            let mut watch_data = serde_json::Map::new();
            watch_data.insert("watch_action".into(), json!(action));
            if let Some(sid) = args.get("subscription_id") {
                watch_data.insert("subscription_id".into(), sid.clone());
            }
            req.data = Value::Object(watch_data);
        }

        // graph wire 参数回填（spec §2.7）：顶层 src/dst/weight/node 映射到
        // DsqpRequest 同名字段（执行器从 req.src/req.dst/req.node 读）。此前
        // call_dsqp 入口不提取，spec 形态的 query_degree 必报 requires node。
        if op == "graph" {
            req.src = args.get("src").and_then(|v| v.as_str()).map(String::from);
            req.dst = args.get("dst").and_then(|v| v.as_str()).map(String::from);
            req.node = args.get("node").and_then(|v| v.as_str()).map(String::from);
            req.weight = args.get("weight").and_then(|v| v.as_u64());
            // kg wire 参数回填（spec §2.7 知识图谱族）：subject/predicate/
            // object/predicates/max_depth 顶层字段映射到 DsqpRequest 同名
            // 字段。与上方 src/dst/node 同理——不提取则执行器读不到，
            // spec 形态的 kg_add 必报 "subject must not be empty"。
            req.subject = args
                .get("subject")
                .and_then(|v| v.as_str())
                .map(String::from);
            req.predicate = args
                .get("predicate")
                .and_then(|v| v.as_str())
                .map(String::from);
            req.object = args
                .get("object")
                .and_then(|v| v.as_str())
                .map(String::from);
            req.predicates = args
                .get("predicates")
                .and_then(|v| v.as_str())
                .map(String::from);
            req.max_depth = args
                .get("max_depth")
                .and_then(|v| v.as_u64())
                .map(|d| d as usize);
        }

        // 其余 actuate target 落内部执行器形态。action_type 从 action 映射：
        // send→notification 语义由 ActionType::from_str 的 notify|notification
        // 分支承接；未知 action 保持 trigger 默认。
        if op == "actuate"
            && let Some(target) = args.get("target").and_then(|v| v.as_str())
        {
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let action_type = match (target, action) {
                ("notification", _) => "notify",
                (_, "send") => "notify",
                (_, "http_request") => "webhook",
                _ => "trigger",
            };
            req.data = json!({
                "action_type": action_type,
                // wire 原始 action（§10.3.2 白名单轴：send/turn_on/http_request…）
                "action": action,
                "target": target,
                "payload": args.get("params").cloned().unwrap_or(json!({}))
            });
        }

        // memory remember 形态归一（spec §10.3.14 key/value 形态 → 执行器的
        // data.content）：remember 携带顶层 key/value 且 data 无 content 时，
        // 合成为 {"content": "<key>: <value>"}——键值都保留，recall(BM25) 可命中。
        if op == "memory"
            && args.get("action").and_then(|v| v.as_str()) == Some("remember")
            && let (Some(k), Some(v)) =
                (args.get("key").and_then(|v| v.as_str()), args.get("value"))
            && req.data.get("content").is_none()
        {
            req.data = json!({
                "content": format!("{}: {}", k, v),
                "importance": args.get("importance").cloned().unwrap_or(json!(0.5))
            });
        }

        // transact 专属字段
        if op == "transact" {
            self.apply_transact_fields(&mut req, args)?;
        }

        Ok(req)
    }

    /// 公共可选字段：top_k / query_text / vector / score_threshold / distinct / ttl / since
    fn apply_common_optional_fields(&self, req: &mut DsqpRequest, args: &Value) {
        // B53: top_k 上界限制，防止恶意大值 OOM
        if let Some(v) = args.get("top_k").and_then(|v| v.as_u64()) {
            req.top_k = Some((v as usize).min(10000));
        }
        if let Some(v) = args.get("query_text").and_then(|v| v.as_str()) {
            req.query_text = Some(v.to_string());
        }
        if let Some(vec) = args.get("vector").and_then(|v| v.as_array()) {
            // B55: 过滤非有限值（inf/NaN），防止距离计算污染
            req.vector = Some(
                vec.iter()
                    .filter_map(|v| v.as_f64())
                    .filter(|f| f.is_finite())
                    .map(|f| f as f32)
                    .collect(),
            );
        }
        if let Some(v) = args.get("score_threshold").and_then(|v| v.as_f64()) {
            // B55: 非有限值不设置阈值
            if v.is_finite() {
                req.score_threshold = Some(v as f32);
            }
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
    }

    /// 分页（page/page_size；v1.6 S4 物理删除 legacy limit/offset 收参——
    /// 拍板 #2：无 deprecation 过渡窗，直接 INVALID_REQUEST + suggestion）
    fn apply_pagination(&self, req: &mut DsqpRequest, args: &Value) -> Result<(), String> {
        // legacy 参数物理删除：见到即拒（plan37 §4 行为变更——ADR-010 分页唯一口径）
        if args.get("limit").is_some() || args.get("offset").is_some() {
            return Err(
                "invalid_request: legacy pagination parameters 'limit'/'offset' were removed \
                 in DSQP v1.6; use 'page' (1-based) and 'page_size' instead"
                    .to_string(),
            );
        }
        let page = args.get("page").and_then(|v| v.as_u64()).unwrap_or(1);
        // page_size 上界限制（DSQP v1.5 标准：最多 10000）
        let page_size = args
            .get("page_size")
            .and_then(|v| v.as_u64())
            .unwrap_or(20)
            .min(10000);
        // §7.2 智能默认值：无论是否传分页参数，一律注入分页（默认 page_size=20）。
        // 此前"未传参"不注入——无分页请求全量返回，可一路放行到
        // ABSOLUTE_MAX_LIMIT，违背防意外大结果集的默认语义。
        {
            // 硬化：page 为 u64 且未封顶，(page-1)*page_size 用普通乘法会在
            // release 下静默回绕（debug 下 panic），回绕后的小 offset 可能绕过
            // 下游 validate_request 的 offset≤1M 校验。
            // - saturating_sub 防 page==0 下溢
            // - saturating_mul 防溢出：饱和到 u64::MAX 后必被 validate_request 拒绝
            let page = page.min(100_000_000); // 1亿页 × 10000/页 = 1万亿行，远超任何实际需求
            req.pagination = Some(Pagination {
                limit: page_size,
                offset: page.saturating_sub(1).saturating_mul(page_size),
            });
        }
        Ok(())
    }

    /// 排序（支持 dir: "asc"/"desc" 新格式，向后兼容 desc: bool 旧格式）
    fn apply_order_by(&self, req: &mut DsqpRequest, args: &Value) {
        // 硬化：order_by 字段数上限，防止恶意超长数组构造排序树导致 CPU 耗尽
        const MAX_ORDER_BY_FIELDS: usize = 16;
        if let Some(arr) = args.get("order_by").and_then(|v| v.as_array()) {
            for item in arr.iter().take(MAX_ORDER_BY_FIELDS) {
                if let Some(obj) = item.as_object() {
                    let field = obj.get("field").and_then(|v| v.as_str()).unwrap_or("");
                    if !field.is_empty() {
                        let direction = self.parse_sort_direction(obj);
                        req.order_by.push(OrderBy {
                            field: field.to_string(),
                            direction,
                            // 对齐同事 WIP（types.rs 新增 nulls_first）；本调用
                            // 点无 NULLS FIRST/LAST 解析——None = 引擎默认。
                            nulls_first: None,
                        });
                    }
                }
            }
        }
    }

    /// 解析单条排序方向：优先 dir 字符串，回退 desc 布尔旧格式
    fn parse_sort_direction(&self, obj: &serde_json::Map<String, Value>) -> SortDirection {
        if let Some(dir) = obj.get("dir").and_then(|v| v.as_str()) {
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
        }
    }

    /// 聚合
    fn apply_aggregate(&self, req: &mut DsqpRequest, args: &Value) -> Result<(), String> {
        // DSQP v1.5 标准：aggregate 支持数组格式（多聚合）和对象格式（单聚合，向后兼容）
        // 数组格式：[{func, field, alias}, ...]  字段名用 func
        // 对象格式：{type, field}               字段名用 type（旧格式兼容）
        // DSQP v1.6（ADR-030）唯一合法 spec 形态：对象内 aggregates 数组
        //   {aggregates: [{function, field, alias}, ...], group_by: [...], having: {...}}

        // §四 having：{alias: {op: val}} → filters map（执行层 matches_having 消费）
        fn having_of(src: &serde_json::Map<String, Value>) -> HashMap<String, Value> {
            src.get("having")
                .and_then(|v| v.as_object())
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default()
        }

        // 提取 group_by（两种格式都在顶层 args 中）
        // 硬化：group_by 字段数上限
        const MAX_GROUP_BY_FIELDS: usize = 32;
        let group_by: Vec<String> = args
            .get("group_by")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .take(MAX_GROUP_BY_FIELDS)
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        // 硬化：aggregate 字段数上限，防止恶意超长数组构造巨大 Vec
        const MAX_AGGREGATE_FIELDS: usize = 64;

        // 路径 A：数组格式（DSQP v1.5 标准多聚合）
        if let Some(agg_arr) = args.get("aggregate").and_then(|v| v.as_array()) {
            let mut aggregates = Vec::new();
            for item in agg_arr.iter().take(MAX_AGGREGATE_FIELDS) {
                let obj = item
                    .as_object()
                    .ok_or("aggregate array item must be object")?;
                // function 是 spec §四字段名，func/type 是历史兼容
                let func_str = obj
                    .get("function")
                    .or_else(|| obj.get("func"))
                    .or_else(|| obj.get("type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("count");
                let field = obj.get("field").and_then(|v| v.as_str());
                let alias = obj.get("alias").and_then(|v| v.as_str());
                let function = parse_agg_func(func_str)?;
                // sum, avg, max, min 必须有 field 参数
                match function {
                    AggregateFunction::Sum
                    | AggregateFunction::Avg
                    | AggregateFunction::Max
                    | AggregateFunction::Min
                        if field.is_none() =>
                    {
                        return Err(format!(
                            "aggregate function '{}' requires a 'field' parameter",
                            func_str
                        ));
                    }
                    _ => {}
                }
                aggregates.push(AggregateField {
                    function,
                    field: field.map(|s| s.to_string()),
                    alias: alias.map(|s| s.to_string()),
                });
            }
            if !aggregates.is_empty() {
                req.aggregate = Some(AggregateSpec {
                    aggregates,
                    group_by,
                    having: having_of(args.as_object().unwrap_or(&serde_json::Map::new())),
                });
            }
            return Ok(());
        }

        // 路径 B：对象格式
        if let Some(agg) = args.get("aggregate").and_then(|v| v.as_object()) {
            // 对象格式中也可能嵌套 group_by（同样受 MAX_GROUP_BY_FIELDS 限制）
            let group_by = if group_by.is_empty() {
                agg.get("group_by")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .take(MAX_GROUP_BY_FIELDS)
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                group_by
            };

            // v1.6 spec 形态：{aggregates: [...], group_by: [...], having: {...}}
            //（此前未识别该形态，静默降级为 count(*)——多聚合与 alias 全丢）
            if let Some(inner_arr) = agg.get("aggregates").and_then(|v| v.as_array()) {
                let mut aggregates = Vec::new();
                for item in inner_arr.iter().take(MAX_AGGREGATE_FIELDS) {
                    let obj = item
                        .as_object()
                        .ok_or("aggregates array item must be object")?;
                    let func_str = obj
                        .get("function")
                        .or_else(|| obj.get("func"))
                        .or_else(|| obj.get("type"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("count");
                    let field = obj.get("field").and_then(|v| v.as_str());
                    let alias = obj.get("alias").and_then(|v| v.as_str());
                    let function = parse_agg_func(func_str)?;
                    match function {
                        AggregateFunction::Sum
                        | AggregateFunction::Avg
                        | AggregateFunction::Max
                        | AggregateFunction::Min
                            if field.is_none() =>
                        {
                            return Err(format!(
                                "aggregate function '{}' requires a 'field' parameter",
                                func_str
                            ));
                        }
                        _ => {}
                    }
                    aggregates.push(AggregateField {
                        function,
                        field: field.map(|s| s.to_string()),
                        alias: alias.map(|s| s.to_string()),
                    });
                }
                if aggregates.is_empty() {
                    return Err("aggregate.aggregates must contain at least one entry".into());
                }
                req.aggregate = Some(AggregateSpec {
                    aggregates,
                    group_by,
                    having: having_of(agg),
                });
                return Ok(());
            }

            // 旧格式单聚合对象兼容（{func|type|function, field, alias}）
            let func_str = agg
                .get("function")
                .or_else(|| agg.get("func"))
                .or_else(|| agg.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("count");
            let field = agg.get("field").and_then(|v| v.as_str());
            let alias = agg.get("alias").and_then(|v| v.as_str());
            let function = parse_agg_func(func_str)?;
            // sum, avg, max, min 必须有 field 参数
            match function {
                AggregateFunction::Sum
                | AggregateFunction::Avg
                | AggregateFunction::Max
                | AggregateFunction::Min
                    if field.is_none() =>
                {
                    return Err(format!(
                        "aggregate function '{}' requires a 'field' parameter",
                        func_str
                    ));
                }
                _ => {}
            }
            req.aggregate = Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function,
                    field: field.map(|s| s.to_string()),
                    alias: alias.map(|s| s.to_string()),
                }],
                group_by,
                having: having_of(agg),
            });
        }
        Ok(())
    }

    /// DSQP v1.5 协议字段：dry_run / explain / trace_id / idempotency_key / scope
    fn apply_dsqp_v15_fields(&self, req: &mut DsqpRequest, args: &Value) {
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
        if let Some(v) = args.get("scope").and_then(|v| v.as_str()) {
            req.scope = Some(v.to_string());
        }
        // v1.6 S4：载荷格式协商（"json"|"arrow"）——dispatch 入口校验合法值，
        // 此处仅透传（非法值由 dispatch 拒并带 suggestion）。
        if let Some(v) = args.get("response_format").and_then(|v| v.as_str()) {
            req.response_format = Some(v.to_string());
        }
        // plan35：协议版本声明透传（spec §10.3.3）——与 response_format 同款
        // 协商字段（上帝视角复核抓到的断链：e2e 直调 db.execute 绕过本层，
        // 漏透传则 /dsqp 主路径版本声明静默丢失——plan37 ① response_format
        // 断链完全同款同位置）。
        if let Some(v) = args.get("protocol_version").and_then(|v| v.as_str()) {
            req.protocol_version = Some(v.to_string());
        }
        // v1.6 S6 收口补漏：meta 意图容器透传（spec §10.3.16）——此前 call_dsqp
        // 入口不提取 meta，意图闸门在 MCP/HTTP 协议面断链（毁灭性操作带 why 也
        // 被判缺戳；直调 db.execute 的测试无法暴露此层）。serde 直映 RequestMeta，
        // 字段超集/格式错按 None 处理由闸门 L1 兜底。
        if let Some(m) = args.get("meta")
            && let Ok(meta) =
                serde_json::from_value::<crate::protocol::request::RequestMeta>(m.clone())
        {
            req.meta = Some(meta);
        }
    }
}
