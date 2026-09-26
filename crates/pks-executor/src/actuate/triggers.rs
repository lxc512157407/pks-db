//! 触发器 / 通知 / 脚本执行面（自 actuate.rs 1:1 下沉）。

use super::super::DsqpExecutor;
use super::super::actuate_helpers::now_secs;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::{ACTUATE_WHITELIST_RUNTIME, ActionType};

impl DsqpExecutor {
    /// 执行内部触发器 — 查找已注册触发器并标记触发（写入 trigger_log 表）
    pub(crate) fn execute_trigger(&self, name: &str, payload: &Value) -> PksResult<Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("trigger name must not be empty".into()));
        }
        self.ensure_actuate_log_table(
            "trigger_log",
            &["trigger_name", "payload"],
            &["fired", "registered"],
            &["fired_at"],
        )?;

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
    pub(crate) fn execute_notify(&self, channel: &str, payload: &Value) -> PksResult<Value> {
        // "notification" 是 spec §2.9 的 target 轴值（MCP 层 target 直传到此），
        // 与具体渠道（email/sms/push/slack）并列放行，落 log 后由外部消费者投递
        let valid = ["email", "sms", "push", "slack", "notification"];
        if !valid.contains(&channel) {
            return Err(PksError::ValidationError(format!(
                "unsupported notification channel: {}",
                channel
            )));
        }

        // 内部表 notification_log 懒建（仿 __agent_memory 模式）——
        // 此前直接 storage.insert，新库首条通知报 TABLE_NOT_FOUND
        const NOTIFY_TABLE: &str = "notification_log";
        if self.entity_graph.get(NOTIFY_TABLE).is_none()
            && !self
                .storage
                .list_tables()?
                .contains(&NOTIFY_TABLE.to_string())
        {
            let entity = crate::entity::EntityDef {
                table_name: NOTIFY_TABLE.into(),
                fields: vec![
                    crate::entity::FieldDef {
                        name: "id".into(),
                        field_type: crate::entity::FieldType::I64,
                        primary_key: true,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "channel".into(),
                        field_type: crate::entity::FieldType::String,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "recipient".into(),
                        field_type: crate::entity::FieldType::String,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "message".into(),
                        field_type: crate::entity::FieldType::String,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "status".into(),
                        field_type: crate::entity::FieldType::String,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "created_at".into(),
                        field_type: crate::entity::FieldType::I64,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            };
            self.storage.create_table(&entity)?;
            self.entity_graph
                .insert(entity.table_name.clone(), entity);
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
    pub(crate) fn execute_script(&self, name: &str, params: &Value) -> PksResult<Value> {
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
        self.ensure_actuate_log_table(
            "script_log",
            &["script_name", "params", "status"],
            &[],
            &["executed_at"],
        )?;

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
