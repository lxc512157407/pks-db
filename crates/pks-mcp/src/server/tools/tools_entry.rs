use super::*;
impl crate::server::McpServer {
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
        //
        // S23.0 fail-closed 适配 + P0-A 二层修复（codeview 2026-09-29）：身份
        // 策略 = **尊重已 scope 的身份，仅无身份时注入 super_admin**。原实现
        // 无条件覆盖为 `mcp-local-direct`/super_admin——而 /dsqp HTTP handler、
        // SM9 中间件等边界认证后 scope 的真实身份在最后一跳（本函数）被踩掉，
        // PROBE 实证闸门收到的恒是 mcp-local-direct：整个 /dsqp 面（per-user
        // Key / 会话 / via_principal 还原）实际都以超管执行，边界认证形同虚设。
        // 无身份（嵌入式宿主直调/MCP 工具直连，无网络认证边界）保留
        // "本地直调 = 可信管理通道"语义注入 super_admin（plan31 2.1）。
        let resp = if crate::auth::principal_context::current().is_some() {
            // 边界已认证：原样执行（task-local 身份与 auth 快照保持不变）
            match self.db.execute(&req) {
                Ok(r) => serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?,
                Err(e) => {
                    let table = req.table.as_str();
                    let envelope = crate::protocol::DsqpResponse::from_error(
                        &req.operation.to_string(),
                        table,
                        &e,
                    );
                    return serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string());
                }
            }
        } else {
            match crate::auth::principal_context::scope_with_auth_sync(
                Some(crate::auth::Principal::super_admin("mcp-local-direct")),
                None,
                || self.db.execute(&req),
            ) {
                Ok(r) => serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?,
                Err(e) => {
                    let table = req.table.as_str();
                    let envelope = crate::protocol::DsqpResponse::from_error(
                        &req.operation.to_string(),
                        table,
                        &e,
                    );
                    return serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string());
                }
            }
        };
        Ok(resp)
    }
}
