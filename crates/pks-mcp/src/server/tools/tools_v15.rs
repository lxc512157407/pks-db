use super::*;
impl crate::server::McpServer {
    /// DSQP v1.5 协议字段：dry_run / explain / trace_id / idempotency_key / scope
    pub(crate) fn apply_dsqp_v15_fields(&self, req: &mut DsqpRequest, args: &Value) {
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
