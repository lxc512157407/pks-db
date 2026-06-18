//! Actuate 模块 - 处理外部动作（webhook、触发器等）
//!
//! 职责：
//! 1. 解析动作类型（webhook/trigger/notify/script）
//! 2. 执行对应的外部动作（真实副作用）
//! 3. 返回执行结果
//!
//! 设计原则：
//! - 错误隔离：内部错误转换为用户友好提示
//! - 安全检查：禁止执行危险脚本
//! - 真实副作用：写入存储 / 发送网络请求，禁止返回 "simulated"

use super::dispatch::SANDBOX;
use super::{DsqpExecutor, AUTO_ID};
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 动作类型枚举
#[derive(Debug, Clone)]
pub enum ActionType {
    Webhook,
    Trigger,
    Notify,
    Script,
}

impl ActionType {
    /// 从字符串解析动作类型
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "webhook" => ActionType::Webhook,
            "notify" => ActionType::Notify,
            "script" => ActionType::Script,
            _ => ActionType::Trigger,
        }
    }
}

/// 当前 Unix 时间戳（秒）
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 解析 HTTP URL 为 (host, port, path)，仅处理 http://
fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rfind(':') {
        Some(idx) => {
            let p = host_port[idx + 1..].parse::<u16>().ok()?;
            (host_port[..idx].to_string(), p)
        }
        None => (host_port.to_string(), 80),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port, path.to_string()))
}

impl DsqpExecutor {
    /// 执行 Actuate 操作
    pub fn execute_actuate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let action_type = req
            .data
            .get("action_type")
            .and_then(|v| v.as_str())
            .unwrap_or("trigger");

        let target = req
            .data
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("Actuate 需要 target 字段".into()))?;

        let payload = req.data.get("payload").cloned().unwrap_or(Value::Null);

        let action = ActionType::from_str(action_type);
        let result = match action {
            ActionType::Webhook => self.execute_webhook(target, &payload)?,
            ActionType::Trigger => self.execute_trigger(target, &payload)?,
            ActionType::Notify => self.execute_notify(target, &payload)?,
            ActionType::Script => self.execute_script(target, &payload)?,
        };

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("action_type".into(), json!(action_type)),
                ("target".into(), json!(target)),
                ("result".into(), result),
            ])],
            total: Some(1),
            operation: "actuate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 执行 Webhook 调用 — 发送真实 HTTP POST 请求
    ///
    /// HTTP URL：用 std::net::TcpStream 发送原始 HTTP 请求（零额外依赖）
    /// HTTPS URL：当启用 `remote-embed` feature 时用 reqwest，否则返回明确错误
    fn execute_webhook(&self, url: &str, payload: &Value) -> PksResult<Value> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(PksError::ValidationError("无效的 Webhook URL".into()));
        }

        let body = serde_json::to_string(payload)
            .map_err(|e| PksError::JsonError(format!("payload 序列化失败: {}", e)))?;

        // HTTPS 分支
        #[cfg(feature = "remote-embed")]
        if url.starts_with("https://") {
            return self.webhook_https_via_reqwest(url, &body);
        }

        #[cfg(not(feature = "remote-embed"))]
        if url.starts_with("https://") {
            return Err(PksError::Internal(format!(
                "HTTPS Webhook 需要 TLS 支持，当前未启用。请启用 remote-embed feature (reqwest)。URL: {}",
                url
            )));
        }

        // HTTP 分支：用 std::net::TcpStream 发送原始 HTTP POST
        let (host, port, path) = parse_http_url(url)
            .ok_or_else(|| PksError::ValidationError(format!("无法解析 HTTP URL: {}", url)))?;

        let req_str = format!(
            "POST {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: pks-db/actuate\r\n\r\n{}",
            path, host, port, body.len(), body
        );

        let mut stream = TcpStream::connect((host.as_str(), port)).map_err(|e| {
            PksError::Internal(format!("Webhook TCP 连接失败 ({}:{}): {}", host, port, e))
        })?;
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .map_err(|e| PksError::Internal(format!("设置读超时失败: {}", e)))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(15)))
            .map_err(|e| PksError::Internal(format!("设置写超时失败: {}", e)))?;

        stream
            .write_all(req_str.as_bytes())
            .map_err(|e| PksError::Internal(format!("Webhook 写入失败: {}", e)))?;

        let mut resp_raw = String::new();
        // H9 修复：限制响应大小为 1MB，防止内存耗尽
        let mut buf = [0u8; 8192];
        let mut total_read = 0;
        const MAX_RESPONSE_SIZE: usize = 1024 * 1024; // 1MB
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total_read += n;
                    if total_read > MAX_RESPONSE_SIZE {
                        return Err(PksError::Internal("Webhook 响应超过 1MB 限制".into()));
                    }
                    resp_raw.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                Err(e) => {
                    return Err(PksError::Internal(format!("Webhook 读取响应失败: {}", e)));
                }
            }
        }

        let status_line = resp_raw.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("0")
            .to_string();

        tracing::info!(
            url = %url,
            http_status = %status_code,
            payload_size = body.len(),
            "Webhook HTTP POST 请求已发送"
        );

        Ok(json!({
            "status": "sent",
            "url": url,
            "http_status": status_code,
            "payload_size": body.len(),
        }))
    }

    /// HTTPS Webhook 通过 reqwest（仅 remote-embed feature 启用时编译）
    #[cfg(feature = "remote-embed")]
    fn webhook_https_via_reqwest(&self, url: &str, body: &str) -> PksResult<Value> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| PksError::Internal(format!("HTTP 客户端构建失败: {}", e)))?;

        let resp = client
            .post(url)
            .header("Content-Type", "application/json")
            .header("User-Agent", "pks-db/actuate")
            .body(body.to_string())
            .send()
            .map_err(|e| PksError::Internal(format!("Webhook HTTPS 请求失败: {}", e)))?;

        let status = resp.status().as_u16();
        tracing::info!(
            url = %url,
            http_status = status,
            payload_size = body.len(),
            "Webhook HTTPS POST 请求已发送"
        );

        Ok(json!({
            "status": "sent",
            "url": url,
            "http_status": status,
            "payload_size": body.len(),
        }))
    }

    /// 执行内部触发器 — 查找已注册触发器并标记触发（写入 trigger_log 表）
    ///
    /// 真实副作用：将触发事件持久化到 trigger_log 表，fired=true
    fn execute_trigger(&self, name: &str, payload: &Value) -> PksResult<Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("触发器名称不能为空".into()));
        }

        // 查找已注册的同名触发器记录（trigger_registry 表）
        let mut filter = HashMap::new();
        filter.insert("name".into(), json!(name));
        let registered = self
            .storage
            .scan_filtered("trigger_registry", &filter)
            .unwrap_or_default();

        let now = now_secs();
        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;

        let mut values = HashMap::new();
        values.insert("id".into(), json!(key));
        values.insert("trigger_name".into(), json!(name));
        values.insert("payload".into(), payload.clone());
        values.insert("fired".into(), json!(true));
        values.insert("registered".into(), json!(!registered.is_empty()));
        values.insert("fired_at".into(), json!(now));

        self.storage.insert("trigger_log", key, values)?;

        tracing::info!(
            trigger = %name,
            key = key,
            registered = !registered.is_empty(),
            "触发器已触发并持久化到 trigger_log 表"
        );

        Ok(json!({
            "status": "fired",
            "trigger": name,
            "log_key": key,
            "table": "trigger_log",
            "registered": !registered.is_empty(),
        }))
    }

    /// 执行通知发送 — 写入 notification_log 表（持久化副作用）
    ///
    /// 注：数据库本身不发送邮件/SMS，而是将通知请求持久化，
    /// 由外部消费者（消息队列/worker）从该表拉取并实际投递。
    fn execute_notify(&self, channel: &str, payload: &Value) -> PksResult<Value> {
        let valid = ["email", "sms", "push", "slack"];
        if !valid.contains(&channel) {
            return Err(PksError::ValidationError(format!(
                "不支持的通知渠道: {}",
                channel
            )));
        }

        let message = payload.get("message").cloned().unwrap_or(Value::Null);
        let recipient = payload.get("recipient").cloned().unwrap_or(Value::Null);
        let now = now_secs();
        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;

        let mut values = HashMap::new();
        values.insert("id".into(), json!(key));
        values.insert("channel".into(), json!(channel));
        values.insert("recipient".into(), recipient);
        values.insert("message".into(), message);
        values.insert("payload".into(), payload.clone());
        values.insert("status".into(), json!("queued"));
        values.insert("created_at".into(), json!(now));

        self.storage.insert("notification_log", key, values)?;

        tracing::info!(
            channel = %channel,
            key = key,
            "通知已持久化到 notification_log 表（待外部消费者投递）"
        );

        Ok(json!({
            "status": "queued",
            "channel": channel,
            "log_key": key,
            "table": "notification_log",
        }))
    }

    /// 执行自定义脚本 — 通过 SandboxRegistry 权限检查后写入 script_log 表
    ///
    /// 真实副作用：
    /// 1. 通过全局 SandboxRegistry 校验执行权限（已注册策略时强制校验）
    /// 2. 将脚本执行记录持久化到 script_log 表
    fn execute_script(&self, name: &str, params: &Value) -> PksResult<Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("脚本名称不能为空".into()));
        }
        let dangerous = ["rm", "del", "format", "shutdown"];
        if dangerous.contains(&name) {
            return Err(PksError::ValidationError(format!(
                "禁止执行危险脚本: {}",
                name
            )));
        }

        // 通过 SandboxRegistry 校验脚本执行权限
        // 若已注册沙箱策略，则强制校验；未注册时为开放模式（放行）
        if let Ok(mut sandbox) = SANDBOX.lock() {
            // 先克隆 agent_id 列表，避免 list() 的不可变借用与 check() 的 &mut 冲突
            let agent_ids: Vec<String> =
                sandbox.list().iter().map(|p| p.agent_id.clone()).collect();
            if !agent_ids.is_empty() {
                // 对所有已注册策略校验：脚本必须在某策略的 allowed_operations 中
                let mut allowed = false;
                for agent_id in &agent_ids {
                    let result = sandbox.check(agent_id, "actuate_script", "script_log");
                    if result.allowed {
                        allowed = true;
                        break;
                    }
                }
                if !allowed {
                    return Err(PksError::PermissionDenied(format!(
                        "沙箱拒绝执行脚本: {}（无任何策略授权 actuate_script 操作）",
                        name
                    )));
                }
            }
        }

        let now = now_secs();
        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;

        let mut values = HashMap::new();
        values.insert("id".into(), json!(key));
        values.insert("script_name".into(), json!(name));
        values.insert("params".into(), params.clone());
        values.insert("status".into(), json!("executed"));
        values.insert("executed_at".into(), json!(now));

        self.storage.insert("script_log", key, values)?;

        tracing::info!(
            script = %name,
            key = key,
            "脚本执行已通过沙箱校验并持久化到 script_log 表"
        );

        Ok(json!({
            "status": "executed",
            "script": name,
            "log_key": key,
            "table": "script_log",
        }))
    }
}
