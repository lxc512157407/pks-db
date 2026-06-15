//! Actuate 模块 - 处理外部动作（webhook、触发器等）
//!
//! 职责：
//! 1. 解析动作类型（webhook/trigger/notify/script）
//! 2. 执行对应的外部动作
//! 3. 返回执行结果
//!
//! 设计原则：
//! - 错误隔离：内部错误转换为用户友好提示
//! - 安全检查：禁止执行危险脚本

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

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

        let payload = req
            .data
            .get("payload")
            .cloned()
            .unwrap_or(serde_json::Value::Null);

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

    /// 执行 Webhook 调用
    fn execute_webhook(
        &self,
        url: &str,
        payload: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(PksError::ValidationError("无效的 Webhook URL".into()));
        }
        tracing::warn!(url = %url, "Webhook 执行（模拟模式，未发送 HTTP 请求）");
        Ok(json!({"status": "simulated", "url": url, "payload_size": payload.to_string().len()}))
    }

    /// 执行内部触发器
    fn execute_trigger(
        &self,
        name: &str,
        payload: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("触发器名称不能为空".into()));
        }
        tracing::warn!(trigger = %name, "触发器执行（模拟模式，未触发实际事件）");
        Ok(json!({"status": "simulated", "trigger": name, "payload": payload}))
    }

    /// 执行通知发送
    fn execute_notify(
        &self,
        channel: &str,
        payload: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        let valid = ["email", "sms", "push", "slack"];
        if !valid.contains(&channel) {
            return Err(PksError::ValidationError(format!(
                "不支持的通知渠道: {}",
                channel
            )));
        }
        tracing::warn!(channel = %channel, "通知发送（模拟模式，未发送实际消息）");
        Ok(json!({"status": "simulated", "channel": channel, "message": payload.get("message")}))
    }

    /// 执行自定义脚本
    fn execute_script(
        &self,
        name: &str,
        params: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("脚本名称不能为空".into()));
        }
        let dangerous = ["rm", "del", "format", "shutdown"];
        if dangerous.contains(&name) {
            return Err(PksError::ValidationError("禁止执行危险脚本".into()));
        }
        tracing::warn!(script = %name, "脚本执行（模拟模式，未实际执行）");
        Ok(json!({"status": "simulated", "script": name, "params": params}))
    }
}
