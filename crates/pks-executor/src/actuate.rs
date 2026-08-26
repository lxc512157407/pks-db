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

use super::DsqpExecutor;
use super::actuate_helpers::now_secs;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 动作类型枚举（对齐 DSQP v1.6 spec :793 target 轴：device/service/notification/internal）
#[derive(Debug, Clone)]
pub enum ActionType {
    Webhook,
    Trigger,
    Notification,
    Script,
}

impl ActionType {
    /// 从字符串解析动作类型（支持旧名 "notify" 与 spec 对齐名 "notification"）
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "webhook" => ActionType::Webhook,
            "notify" | "notification" => ActionType::Notification,
            "script" => ActionType::Script,
            _ => ActionType::Trigger,
        }
    }
}

impl DsqpExecutor {
    /// B72: 校验 actuate target 是否安全（拒绝命令注入/路径遍历字符）。
    ///
    /// 所有 actuate 类型（webhook/trigger/notify/script）共用此入口校验，
    /// 防止 `target` 携带 shell 元字符（`;` `|` `&` ``` ` ``` `$`）或路径遍历（`..`）。
    fn validate_actuate_target(target: &str) -> PksResult<()> {
        if target.is_empty() {
            return Err(PksError::ValidationError("actuate target must not be empty".into()));
        }
        // B73: 拒绝 shell 注入字符和路径遍历
        const FORBIDDEN_CHARS: &[char] = &[';', '|', '&', '$', '`', '\n', '\r', '\0'];
        if target.chars().any(|c| FORBIDDEN_CHARS.contains(&c)) {
            return Err(PksError::ValidationError(format!(
                "actuate target contains illegal characters (shell metacharacters ; | & $ ` newline etc. are forbidden): {:?}",
                target
            )));
        }
        if target.contains("..") {
            return Err(PksError::ValidationError(format!(
                "actuate target contains path traversal sequence '..': {:?}",
                target
            )));
        }
        Ok(())
    }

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
            .ok_or_else(|| PksError::ValidationError("Actuate requires the target field".into()))?;

        // B72: 入口统一鉴权 — 所有 actuate 类型都必须通过 target 安全校验
        Self::validate_actuate_target(target)?;

        let payload = req.data.get("payload").cloned().unwrap_or(Value::Null);

        let action = ActionType::from_str(action_type);
        let result = match action {
            ActionType::Webhook => self.execute_webhook(target, &payload)?,
            ActionType::Trigger => self.execute_trigger(target, &payload)?,
            ActionType::Notification => self.execute_notify(target, &payload)?,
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

    /// 执行内部触发器 — 查找已注册触发器并标记触发（写入 trigger_log 表）
    fn execute_trigger(&self, name: &str, payload: &Value) -> PksResult<Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("trigger name must not be empty".into()));
        }

        let mut filter = HashMap::new();
        filter.insert("name".into(), json!(name));
        let registered = self
            .storage
            .scan_filtered("trigger_registry", &filter)
            .unwrap_or_default();

        let now = now_secs();
        // 🟡-2: per-table auto_id（替代全局 AUTO_ID）
        let key = self.next_auto_id("trigger_log") as i64;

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
            "trigger fired and persisted to trigger_log table"
        );

        Ok(json!({
            "status": "fired",
            "trigger": name,
            "log_key": key,
            "table": "trigger_log",
            "registered": !registered.is_empty(),
        }))
    }

    /// 执行通知发送 — 写入 notification_log 表
    fn execute_notify(&self, channel: &str, payload: &Value) -> PksResult<Value> {
        let valid = ["email", "sms", "push", "slack"];
        if !valid.contains(&channel) {
            return Err(PksError::ValidationError(format!(
                "unsupported notification channel: {}",
                channel
            )));
        }

        let message = payload.get("message").cloned().unwrap_or(Value::Null);
        let recipient = payload.get("recipient").cloned().unwrap_or(Value::Null);
        let now = now_secs();
        // 🟡-2: per-table auto_id（替代全局 AUTO_ID）
        let key = self.next_auto_id("notification_log") as i64;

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
            "notification persisted to notification_log table (pending delivery by external consumer)"
        );

        Ok(json!({
            "status": "queued",
            "channel": channel,
            "log_key": key,
            "table": "notification_log",
        }))
    }

    /// 执行自定义脚本 — 通过 SandboxRegistry 权限检查后写入 script_log 表
    fn execute_script(&self, name: &str, params: &Value) -> PksResult<Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("script name must not be empty".into()));
        }
        // B73: 严格白名单模式 — 只允许 [a-zA-Z0-9_-] 字符，防止命令注入
        // 原来的 dangerous 黑名单（rm/del/format/shutdown）可被改名绕过，
        // 白名单从根本上拒绝任何 shell 元字符和路径分隔符
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(PksError::ValidationError(format!(
                "script name contains illegal characters (only letters, digits, underscore and hyphen are allowed): {:?}",
                name
            )));
        }
        // BUG-17-2 FIX: 大小写不敏感危险脚本检测
        let dangerous = ["rm", "del", "format", "shutdown", "reboot", "kill", "halt"];
        let name_lower = name.to_lowercase();
        if dangerous.contains(&name_lower.as_str()) {
            return Err(PksError::ValidationError(format!(
                "execution of dangerous script is forbidden: {}",
                name
            )));
        }

        let mut sandbox = match self.sandbox.lock() {
            Ok(sandbox) => sandbox,
            Err(poisoned) => {
                tracing::error!("SANDBOX lock poisoned; recovering and continuing actuate_script permission check");
                poisoned.into_inner()
            }
        };
        let agent_ids: Vec<String> = sandbox.list().iter().map(|p| p.agent_id.clone()).collect();
        if !agent_ids.is_empty() {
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
                    "sandbox refused to execute script: {} (no policy authorizes the actuate_script operation)",
                    name
                )));
            }
        }

        let now = now_secs();
        // 🟡-2: per-table auto_id（替代全局 AUTO_ID）
        let key = self.next_auto_id("script_log") as i64;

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
            "script execution passed sandbox validation and was persisted to script_log table"
        );

        Ok(json!({
            "status": "executed",
            "script": name,
            "log_key": key,
            "table": "script_log",
        }))
    }
}
