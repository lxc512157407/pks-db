/// MCP 工具 / 资源 / 提示模板的静态注册定义

use serde_json::{json, Value};

/// 所有 MCP Tool 定义
pub fn mcp_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "dsqp_execute",
            "description": "执行任意 DSQP 操作（通用工具）。支持 insert/select/update/delete/upsert/aggregate/vector_search/text_search/hybrid_search/remember/recall/saga/pipeline 等全部 40+ 种操作。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": { "type": "string", "description": "DSQP 操作类型，如 select, insert, update, delete, vector_search, text_search, hybrid_search, saga, pipeline 等" },
                    "table": { "type": "string", "description": "目标表名" },
                    "data": { "description": "操作数据（insert/update 时使用，对象=单条，数组=批量）" },
                    "filters": { "type": "object", "description": "过滤条件，支持 $gt/$lt/$eq/$in/$regex 等运算符" },
                    "fields": { "type": "object", "description": "投影字段 {table: [field1, field2]}" },
                    "top_k": { "type": "integer", "description": "返回结果数量上限" },
                    "query_text": { "type": "string", "description": "全文检索查询文本" },
                    "vector": { "type": "array", "items": { "type": "number" }, "description": "向量搜索的查询向量" }
                },
                "required": ["operation", "table"]
            }
        }),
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
                                "index": { "type": "boolean" }
                            },
                            "required": ["name", "field_type"]
                        },
                        "description": "字段定义列表"
                    }
                },
                "required": ["table_name", "fields"]
            }
        }),
        json!({
            "name": "list_tables",
            "description": "列出所有已注册的表（entity）。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "run_workflow",
            "description": "执行 Agentic 工作流（Saga 事务或 Pipeline）。AI Agent 通过一次调用触发多步操作，支持失败补偿（Saga）和条件路由（Pipeline）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["saga", "pipeline"], "description": "工作流模式：saga=事务补偿，pipeline=条件编排" },
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string", "description": "步骤名称" },
                                "operation": { "type": "string" },
                                "table": { "type": "string" },
                                "data": { "description": "操作数据" },
                                "filters": { "type": "object" },
                                "when": { "type": "string", "description": "条件表达式（pipeline 模式）" }
                            },
                            "required": ["name", "operation"]
                        },
                        "description": "工作流步骤列表"
                    },
                    "compensations": { "type": "object", "description": "Saga 补偿操作映射 {step_name: compensation_step}" },
                    "error_policy": { "type": "string", "enum": ["fail_fast", "continue", "retry"], "description": "Pipeline 错误处理策略" }
                },
                "required": ["mode", "steps"]
            }
        }),
        json!({
            "name": "get_stats",
            "description": "获取数据库统计信息：缓存命中率、表列表、内存使用等。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}

/// 所有 MCP Resource 定义
pub fn mcp_resources() -> Vec<Value> {
    vec![
        json!({
            "uri": "pks://info",
            "name": "PKS-DB 信息",
            "description": "数据库版本、DSQP 协议版本、支持的操作列表",
            "mimeType": "application/json"
        }),
        json!({
            "uri": "pks://schema",
            "name": "表 Schema",
            "description": "所有已注册表的 schema 定义",
            "mimeType": "application/json"
        }),
    ]
}

/// 所有 MCP Prompt 模板定义
pub fn mcp_prompts() -> Vec<Value> {
    vec![
        json!({
            "name": "search_similar",
            "description": "搜索相似文档（向量搜索 + 全文检索混合模式）",
            "arguments": [
                { "name": "table", "description": "目标表", "required": true },
                { "name": "query", "description": "查询文本", "required": true }
            ]
        }),
        json!({
            "name": "insert_and_remember",
            "description": "插入数据并同步存入 Agent 记忆",
            "arguments": [
                { "name": "table", "description": "目标表", "required": true },
                { "name": "data", "description": "要插入的数据", "required": true }
            ]
        }),
    ]
}
