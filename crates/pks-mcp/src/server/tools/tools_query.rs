use super::*;
impl crate::server::McpServer {
    /// 分页（page/page_size；v1.6 S4 物理删除 legacy limit/offset 收参——
    /// 拍板 #2：无 deprecation 过渡窗，直接 INVALID_REQUEST + suggestion）
    pub(crate) fn apply_pagination(&self, req: &mut DsqpRequest, args: &Value) -> Result<(), String> {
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
    pub(crate) fn apply_order_by(&self, req: &mut DsqpRequest, args: &Value) {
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
    pub(crate) fn parse_sort_direction(&self, obj: &serde_json::Map<String, Value>) -> SortDirection {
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
    pub(crate) fn apply_aggregate(&self, req: &mut DsqpRequest, args: &Value) -> Result<(), String> {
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
}
