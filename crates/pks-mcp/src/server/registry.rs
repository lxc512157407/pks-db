/// MCP 工具 / 资源 / 提示模板的静态注册定义
///
/// DSQP v1.5：9 个简化操作替代 60 个底层操作
///   insert / query / update / delete / transact / memory / watch / graph / actuate
use serde_json::{Value, json};

/// 所有 MCP Tool 定义（2025-11-25 协议格式 + DSQP v1.5）
pub fn mcp_tools() -> Vec<Value> {
    vec![
        // ─── DSQP 统一操作入口（9 个简化操作） ───
        json!({
            "name": "dsqp_execute",
            "description": "DSQP v1.5 统一操作入口。通过 operation 指定 9 种操作之一，server 自动路由到最优引擎。\n\n各操作所需参数：\n• insert — table(必填), data(必填, 对象=单条/数组=批量), mode(可选: create|upsert), ttl(可选, 秒)\n• query — table(必填), select/filters/order_by/page/page_size/distinct/aggregate/group_by/having(可选), query_text(全文检索), vector+top_k(向量搜索), score_threshold(可选)\n• update — table(必填), filters(必填), data(必填)\n• delete — table(必填), filters(必填)\n• transact — mode(必填: saga|pipeline), steps(必填, 数组=串行/对象=并行), compensations(saga), error_policy(pipeline: fail_fast|continue|abort)\n• memory — action(必填: remember|recall|forget), key/value(remember), query(recall), key(forget), scope(可选: session|agent|user)\n• watch — action(必填: start|poll|push|stop), table(start), subscription_id(poll/stop), since(poll)\n• graph — action(必填: add_edge|query_edge|query_degree|top_nodes|add_triple|query_triple|path|stats), data(必填)\n• actuate — action(必填: 系统维护子操作), target(可选)\n\nfilters 运算符: > >= < <= = != $in $contains $regex $like $or $and $not\nselect 格式: [\"name\", \"orders.amount\"]（主表直接写, 关联表用点号）",
            "inputSchema": {
                "oneOf": [
                    {
                        "title": "insert — 写入数据",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "insert"},
                            "table": {"type": "string", "description": "目标表名"},
                            "data": {"description": "要插入的数据。对象=单条，数组=批量"},
                            "mode": {"enum": ["create", "upsert"], "description": "create=仅插入 upsert=存在则更新"},
                            "ttl": {"type": "integer", "description": "TTL 自动过期（秒）"}
                        },
                        "required": ["operation", "table", "data"]
                    },
                    {
                        "title": "query — 查询数据",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "query"},
                            "table": {"type": "string", "description": "主表名"},
                            "select": {"type": "array", "items": {"type": "string"}, "description": "返回字段。主表字段直接写名，关联表字段用点号: [\"name\", \"orders.amount\"]"},
                            "filters": {"type": "object", "description": "过滤条件。运算符: > >= < <= = != $in $contains $regex $like $between $or $and $not"},
                            "query_text": {"type": "string", "description": "搜索文本（触发全文检索 BM25）"},
                            "vector": {"type": "array", "items": {"type": "number"}, "description": "查询向量（触发向量搜索 HNSW）"},
                            "top_k": {"type": "integer", "description": "返回上限。向量/全文搜索时为 top-K 结果数"},
                            "score_threshold": {"type": "number", "description": "最低分数阈值"},
                            "order_by": {"type": "array", "description": "排序: [{\"field\": \"age\", \"dir\": \"desc\"}]"},
                            "page": {"type": "integer", "description": "页码（从 1 开始），默认 1"},
                            "page_size": {"type": "integer", "description": "每页条数，默认 20"},
                            "distinct": {"type": "boolean", "description": "去重"},
                            "aggregate": {"type": "object", "description": "聚合: {\"type\": \"count|sum|avg|min|max\", \"field\": \"amount\"}"},
                            "group_by": {"type": "array", "items": {"type": "string"}, "description": "分组字段"},
                            "having": {"type": "object", "description": "聚合后过滤: {\"count\": {\">=\": 5}}"},
                            "dry_run": {"type": "boolean", "description": "仅验证格式不执行"},
                            "explain": {"type": "boolean", "description": "返回执行计划不执行"}
                        },
                        "required": ["operation", "table"]
                    },
                    {
                        "title": "update — 更新数据",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "update"},
                            "table": {"type": "string", "description": "目标表名"},
                            "filters": {"type": "object", "description": "匹配条件"},
                            "data": {"type": "object", "description": "更新内容"}
                        },
                        "required": ["operation", "table", "filters", "data"]
                    },
                    {
                        "title": "delete — 删除数据",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "delete"},
                            "table": {"type": "string", "description": "目标表名"},
                            "filters": {"type": "object", "description": "匹配条件"}
                        },
                        "required": ["operation", "table", "filters"]
                    },
                    {
                        "title": "transact — 事务操作",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "transact"},
                            "mode": {"enum": ["saga", "pipeline", "begin", "commit", "rollback", "backup", "restore"], "description": "事务模式"},
                            "steps": {"description": "事务步骤（数组=串行，对象=并行）: [{\"name\": \"...\", \"operation\": \"...\", \"table\": \"...\", \"data\": {...}, \"when\": {...}}]"},
                            "compensations": {"type": "object", "description": "saga 补偿操作映射 {step_name: compensation_step}"},
                            "error_policy": {"enum": ["fail_fast", "continue", "abort"], "description": "pipeline 错误策略"}
                        },
                        "required": ["operation", "mode"]
                    },
                    {
                        "title": "memory — AI 记忆管理",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "memory"},
                            "action": {"enum": ["remember", "recall", "forget"], "description": "记忆操作"},
                            "data": {"type": "object", "description": "记忆内容（remember 时使用，如 {content, importance, tags}）"},
                            "query_text": {"type": "string", "description": "搜索文本（recall 时使用）"},
                            "filters": {"type": "object", "description": "过滤条件（forget 时使用）"},
                            "top_k": {"type": "integer", "description": "recall 返回条数"},
                            "scope": {"enum": ["session", "agent", "user"], "description": "作用域（默认 session）"},
                            "ttl": {"type": "integer", "description": "存活秒数"}
                        },
                        "required": ["operation", "action"]
                    },
                    {
                        "title": "watch — 实时订阅",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "watch"},
                            "action": {"enum": ["start", "poll", "push", "stop"], "description": "订阅操作"},
                            "table": {"type": "string", "description": "监听的表名（start 时必填）"},
                            "subscription_id": {"type": "integer", "description": "订阅 ID（poll/stop 时使用）"},
                            "since": {"type": "integer", "description": "起始时间戳（poll 拉取此时间后的变更）"},
                            "mode": {"enum": ["poll", "push"], "description": "poll=拉取 push=推送（stdio 用 MCP notification, HTTP 用 SSE）"}
                        },
                        "required": ["operation", "action"]
                    },
                    {
                        "title": "graph — 图/知识图谱",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "graph"},
                            "action": {"enum": ["add_edge", "query_edge", "query_degree", "top_nodes", "kg_add", "kg_query", "kg_path", "kg_stats"], "description": "图操作类型"},
                            "data": {"type": "object", "description": "操作参数（节点/边/三元组定义）"}
                        },
                        "required": ["operation", "action"]
                    },
                    {
                        "title": "actuate — 执行动作",
                        "type": "object",
                        "properties": {
                            "operation": {"const": "actuate"},
                            "action": {"type": "string", "description": "动作名称（需在白名单中）"},
                            "target": {"type": "string", "description": "动作目标（device/service/internal）"},
                            "params": {"type": "object", "description": "动作参数"},
                            "confirm": {"type": "string", "description": "敏感操作的确认令牌"}
                        },
                        "required": ["operation", "action"]
                    }
                ]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "data": { "type": "array" },
                    "total": { "type": "integer" },
                    "operation": { "type": "string" },
                    "table": { "type": "string" }
                }
            },
            "_meta": {
                "annotations": {
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            }
        }),
        // ─── 管理工具 ───
        json!({
            "name": "create_table",
            "description": "创建表（注册实体 schema）。定义表名、字段名、字段类型、主键等。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table_name": { "type": "string", "description": "表名" },
                    "fields": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "field_type": { "type": "string", "enum": ["i64", "f64", "string", "bool", "bytes"] },
                                "primary_key": { "type": "boolean" },
                                "nullable": { "type": "boolean" },
                                "sensitive": { "type": "boolean", "description": "脱敏字段：查询返回时掩码（如手机号 138****5678）" },
                                "hidden": { "type": "boolean", "description": "隐藏字段：完全不回显（如密码、token）" },
                                "index": { "type": "boolean" },
                                "zone_map": { "type": "boolean" }
                            },
                            "required": ["name", "field_type"]
                        },
                        "description": "字段定义列表"
                    }
                },
                "required": ["table_name", "fields"]
            },
            "_meta": {
                "annotations": {
                    "readOnlyHint": false,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            }
        }),
        json!({
            "name": "list_tables",
            "description": "列出所有已注册的表（entity）。",
            "inputSchema": { "type": "object", "properties": {} },
            "_meta": {
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            }
        }),
        json!({
            "name": "get_stats",
            "description": "获取数据库统计信息：缓存命中率、表列表、内存使用等。",
            "inputSchema": { "type": "object", "properties": {} },
            "_meta": {
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            }
        }),
        json!({
            "name": "admin",
            "description": "管理操作：backup（数据库备份）/ restore（从备份恢复）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["backup", "restore"],
                        "description": "管理操作类型"
                    },
                    "path": {
                        "type": "string",
                        "description": "备份/恢复路径"
                    }
                },
                "required": ["action"]
            },
            "_meta": {
                "annotations": {
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": false,
                    "openWorldHint": false
                }
            }
        }),
    ]
}

/// DSQP 扩展标识（SEP-1724 extensions 键格式 `{vendor-prefix}/{extension-name}`；
/// `io.pksdb` 为自申报 vendor prefix，PKS-DB 未注册官方命名权威，仅遵守键格式约定）。
pub const DSQP_EXTENSION_ID: &str = "io.pksdb/dsqp";

/// DSQP 扩展能力声明——rmcp 引擎 extensions 挂载的**单一事实源**。
///
/// 形状：`{"version": "1.6", "supported_operations": [...], "features": [...]}`
/// （operations 从 DsqpOperation 自动派生；features 为产品能力清单，新增特性在此登记）。
///
/// **版本锚定**：version 必须与 `docs/dsqp.md` 头部版本一致（当前 v1.6，
/// 2026-08-25）。规范升版时同步此处 + `tests/rmcp_spike_smoke.rs` 版本断言。
///
/// **申报纪律**：features 只申报**已实现**能力。plan37 S0-S6 已全部落地：
/// 意图闸门（S1，meta.why / pending_confirmation / confirm_token /
/// CONFIRM_INVALID 挑战-确认链）、DC-1 confirm 物理删除（S2）、admin 双通道
/// （S3，DsqpOperation::Admin + MCP admin 工具一实现两入口）、载荷协商
/// （S4，response_format="arrow" + data_arrow，feature payload_formats 门控）、
/// IntentDefenseHook 防线（S5，enforce 表缺放行戳直写拦截）。
pub fn dsqp_extension_settings() -> Value {
    let all_ops = crate::protocol::DsqpOperation::all_operation_names();
    // payload_formats 为编译期可选能力（arrow 编码 feature 门控），按需申报
    #[cfg_attr(not(feature = "payload_formats"), allow(unused_mut))]
    let mut features: Vec<&str> = vec![
        "dry_run",
        "explain",
        "warnings",
        "type_safety",
        "watch_poll",
        "watch_notification_push",
        "watch_stop",
        "pipeline_serial",
        "pipeline_parallel",
        "saga",
        "memory_scoped",
        "contains_filter",
        "structured_when_conditions",
        "intent_gate",
        "pending_confirmation",
        "meta_intent",
        "admin_protocol",
        "intent_defense",
    ];
    #[cfg(feature = "payload_formats")]
    features.push("payload_formats");
    json!({
        "version": "1.6",
        "supported_operations": all_ops,
        "features": features
    })
}
