use super::*;
impl crate::server::McpServer {
    /// 根据 operation（9 选 1）构建 DsqpRequest，自动路由到内部操作
    /// 复杂度来自 9 种 operation 的逐分支请求构建。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn build_request_v2(&self, args: &Value, op: &str) -> Result<DsqpRequest, String> {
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
    pub(crate) fn apply_common_optional_fields(&self, req: &mut DsqpRequest, args: &Value) {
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
}
