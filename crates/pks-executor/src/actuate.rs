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

/// [security].actuate_whitelist 运行时注入点（2026-09-05 死旋钮接线）。
/// None = 未配置（回落 env / 全开放语义）。启动期由引擎注入；热切换保持
/// C 类拒绝（安全边界不做静默热变更）。
static ACTUATE_WHITELIST_RUNTIME: parking_lot::RwLock<Option<String>> =
    parking_lot::RwLock::new(None);

/// 引擎启动路径注入 [security].actuate_whitelist（逗号分隔 action 列表）。
/// 空串 = 清除（回落 env / 全开放）。由 pks-engine engine_config 调用。
pub fn set_actuate_whitelist(list: String) {
    *ACTUATE_WHITELIST_RUNTIME.write() = (!list.trim().is_empty()).then_some(list);
}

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
    /// spec §10.3.2 第一层白名单。来源优先级 = [security].actuate_whitelist
    /// 配置（2026-09-05 接线，启动期注入）> `PKS_ACTUATE_WHITELIST` 环境变量
    /// （既有部署路径保留为回落）> 未设置 = 默认全开放保持兼容。白名单非空
    /// 即 deny-by-default：名单外 action 拒 PermissionDenied。
    fn actuate_whitelist_allows(action: &str) -> bool {
        let configured = ACTUATE_WHITELIST_RUNTIME.read().clone();
        let list = configured.or_else(|| std::env::var("PKS_ACTUATE_WHITELIST").ok());
        match list {
            Some(list) if !list.trim().is_empty() => list
                .split(',')
                .map(|s| s.trim())
                .any(|allowed| allowed == action),
            _ => true,
        }
    }

    /// spec §10.3.16：actuate 毁灭性判定由部署白名单条目的 destructive
    /// 标记位决定--`PKS_ACTUATE_DESTRUCTIVE`（逗号分隔 action 集，如
    /// "shutdown,format"）。名单内 action 视同无条件危险集入意图闸门。
    pub fn actuate_is_destructive(action: &str) -> bool {
        match std::env::var("PKS_ACTUATE_DESTRUCTIVE") {
            Ok(list) if !list.trim().is_empty() => list
                .split(',')
                .map(|s| s.trim())
                .any(|marked| marked == action),
            _ => false,
        }
    }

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

        // §10.3.2 第一层：action 白名单（部署配置 PKS_ACTUATE_WHITELIST；
        // 未配置默认全开放）。白名单按 spec 的 action 轴（MCP 面 action 字段
        // 映射 action_type：send→notify、http_request→webhook 等），target
        // 轴的字符注入校验已在上方完成。
        let wire_action = req
            .data
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or(action_type);
        if !Self::actuate_whitelist_allows(wire_action) {
            return Err(PksError::PermissionDenied(format!(
                "action '{}' is not in the actuate whitelist (PKS_ACTUATE_WHITELIST)",
                wire_action
            )));
        }

        let payload = req.data.get("payload").cloned().unwrap_or(Value::Null);

        // spec §10.3.2：actuate params 的 JSON 不超过 10KB（防超大参数 DoS）
        const MAX_ACTUATE_PARAMS_BYTES: usize = 10 * 1024;
        if serde_json::to_vec(&payload).map(|v| v.len()).unwrap_or(0) > MAX_ACTUATE_PARAMS_BYTES
        {
            return Err(PksError::ValidationError(format!(
                "actuate params exceed 10KB limit ({} bytes); reduce payload size",
                serde_json::to_vec(&payload).map(|v| v.len()).unwrap_or(0)
            )));
        }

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

    /// actuate 内部日志表懒建（仿 __agent_memory 模式）：三类落表动作
    /// （notification_log / trigger_log / script_log）在新库首用即建——
    /// 此前直接 storage.insert，冷库首条 actuate 报 TABLE_NOT_FOUND。
    /// `string_cols` 为字符串列名（id PK i64 自动加，fired 布尔列可空传）。
    pub(crate) fn ensure_actuate_log_table(
        &self,
        table: &str,
        string_cols: &[&str],
        bool_cols: &[&str],
        i64_cols: &[&str],
    ) -> PksResult<()> {
        if self.entity_graph.get(table).is_none()
            && !self.storage.list_tables()?.contains(&table.to_string())
        {
            let mut fields = vec![crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            }];
            for c in string_cols {
                fields.push(crate::entity::FieldDef {
                    name: (*c).into(),
                    field_type: crate::entity::FieldType::String,
                    ..Default::default()
                });
            }
            for c in bool_cols {
                fields.push(crate::entity::FieldDef {
                    name: (*c).into(),
                    field_type: crate::entity::FieldType::Bool,
                    ..Default::default()
                });
            }
            for c in i64_cols {
                fields.push(crate::entity::FieldDef {
                    name: (*c).into(),
                    field_type: crate::entity::FieldType::I64,
                    ..Default::default()
                });
            }
            let entity = crate::entity::EntityDef {
                table_name: table.into(),
                fields,
                ..Default::default()
            };
            self.storage.create_table(&entity)?;
            self.entity_graph.insert(entity.table_name.clone(), entity);
        }
        Ok(())
    }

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
    fn execute_notify(&self, channel: &str, payload: &Value) -> PksResult<Value> {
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

#[cfg(test)]
mod actuate_security_tests {
    use super::*;

    // === ActionType::from_str 解析矩阵 ===

    #[test]
    fn action_type_parses_legacy_and_spec_names() {
        assert!(matches!(ActionType::from_str("webhook"), ActionType::Webhook));
        assert!(matches!(ActionType::from_str("notify"), ActionType::Notification), "旧名保留");
        assert!(matches!(ActionType::from_str("notification"), ActionType::Notification));
        assert!(matches!(ActionType::from_str("script"), ActionType::Script));
        // 大小写不敏感
        assert!(matches!(ActionType::from_str("WEBHOOK"), ActionType::Webhook));
        // 未知值默认 Trigger（fail-safe：trigger 是内部动作类）
        assert!(matches!(ActionType::from_str("whatever"), ActionType::Trigger));
    }

    // === validate_actuate_target（B72/B73 安全校验，安全关键）===

    #[test]
    fn target_empty_rejected() {
        assert!(DsqpExecutor::validate_actuate_target("").is_err());
    }

    #[test]
    fn target_shell_metacharacters_rejected() {
        // B73：shell 注入字符全拒
        for bad in ["http://x.com/hook;rm -rf", "a|b", "a&b", "$HOME", "`cmd`", "line
break"] {
            assert!(
                DsqpExecutor::validate_actuate_target(bad).is_err(),
                "含非法字符的 target 应拒：{bad}"
            );
        }
    }

    #[test]
    fn target_path_traversal_rejected() {
        assert!(DsqpExecutor::validate_actuate_target("../etc/passwd").is_err());
        assert!(DsqpExecutor::validate_actuate_target("safe/../../escape").is_err());
    }

    #[test]
    fn target_clean_values_pass() {
        assert!(DsqpExecutor::validate_actuate_target("https://hooks.example.com/abc").is_ok());
        assert!(DsqpExecutor::validate_actuate_target("lamp/living-room/on").is_ok());
        assert!(DsqpExecutor::validate_actuate_target("notify-queue-1").is_ok());
    }

    // === 白名单（deny-by-default 语义）===

    struct WhitelistGuard;
    impl WhitelistGuard {
        fn set(list: &str) -> Self {
            set_actuate_whitelist(list.to_string());
            WhitelistGuard
        }
    }
    impl Drop for WhitelistGuard {
        fn drop(&mut self) {
            set_actuate_whitelist(String::new()); // 清除 → 回落 env/全开放
        }
    }

    #[test]
    fn whitelist_nonempty_is_deny_by_default() {
        let _g = WhitelistGuard::set("webhook, notification");
        assert!(DsqpExecutor::actuate_whitelist_allows("webhook"));
        assert!(DsqpExecutor::actuate_whitelist_allows("notification"));
        // 名单外拒绝（deny-by-default）
        assert!(!DsqpExecutor::actuate_whitelist_allows("script"));
        assert!(!DsqpExecutor::actuate_whitelist_allows("trigger"));
    }

    #[test]
    fn whitelist_empty_or_unset_allows_all() {
        // 空串 = 清除（回落 env/全开放）
        let _g = WhitelistGuard::set("");
        assert!(DsqpExecutor::actuate_whitelist_allows("anything"), "未配置默认全开放");
    }

    // === 毁灭性判定（env 驱动）===

    #[test]
    fn destructive_markers_from_env() {
        // 环境变量未设置（CI 环境）→ 恒 false
        // 若 CI 恰好设置了该 env，跳过而非误报
        if std::env::var("PKS_ACTUATE_DESTRUCTIVE").is_err() {
            assert!(!DsqpExecutor::actuate_is_destructive("shutdown"));
            assert!(!DsqpExecutor::actuate_is_destructive("anything"));
        }
    }
}

#[cfg(test)]
mod actuate_path_tests {
    use super::*;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    fn actuate_req(action_type: &str, target: &str) -> DsqpRequest {
        DsqpRequest {
            operation: crate::protocol::operation::DsqpOperation::Actuate,
            table: String::new(),
            via: HashMap::new(),
            data: serde_json::json!({
                "action_type": action_type,
                "target": target,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn actuate_missing_target_rejected() {
        let e = executor();
        let mut req = actuate_req("trigger", "ok");
        req.data = serde_json::json!({"action_type": "trigger"});
        let err = e.execute_actuate(&req);
        assert!(err.is_err(), "缺 target 必拒");
    }

    #[test]
    fn actuate_payload_over_10kb_rejected() {
        let e = executor();
        let mut req = actuate_req("trigger", "trg");
        req.data = serde_json::json!({
            "action_type": "trigger",
            "target": "trg",
            "payload": "x".repeat(11 * 1024),
        });
        let err = e.execute_actuate(&req).unwrap_err();
        assert!(err.to_string().contains("10KB"), "{err}");
    }

    #[test]
    fn actuate_notify_invalid_channel_rejected() {
        let e = executor();
        let req = actuate_req("notification", "fax");
        let err = e.execute_actuate(&req).unwrap_err();
        assert!(
            err.to_string().contains("unsupported notification channel"),
            "{err}"
        );
    }

    #[test]
    fn actuate_notify_valid_channel_persists_log() {
        let e = executor();
        let req = actuate_req("notification", "email");
        let resp = e.execute_actuate(&req);
        assert!(resp.is_ok(), "email 渠道应放行: {:?}", resp.err());
        let resp = resp.unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.operation, "actuate");
        // 内部日志表懒建
        let tables = e.storage.list_tables().unwrap();
        assert!(tables.contains(&"notification_log".to_string()), "{tables:?}");
    }

    #[test]
    fn actuate_script_dangerous_name_rejected() {
        let e = executor();
        // BUG-17-2：大小写不敏感危险脚本
        for bad in ["rm", "RM", "Shutdown", "kill"] {
            let req = actuate_req("script", bad);
            let err = e.execute_actuate(&req);
            assert!(err.is_err(), "危险脚本 {bad} 必拒");
        }
    }

    #[test]
    fn actuate_script_illegal_chars_rejected() {
        let e = executor();
        for bad in ["rm -rf", "../etc", "a;b", "a|b"] {
            // 注：; 与 | 已被 target 级校验先拒；路径遍历 .. 同理——断言任一层拒绝
            let req = actuate_req("script", bad);
            assert!(e.execute_actuate(&req).is_err(), "非法 script 名 {bad:?} 必拒");
        }
    }

    #[test]
    fn actuate_notify_legacy_alias_routes_same() {
        let e = executor();
        // 旧名 notify 与新名 notification 走同一处理
        let r1 = actuate_req("notify", "push");
        let r2 = actuate_req("notification", "push");
        assert!(e.execute_actuate(&r1).is_ok());
        assert!(e.execute_actuate(&r2).is_ok());
    }
}

// plan41.1 P0 批次I：trigger/script 执行与懒建表面
#[cfg(test)]
#[path = "actuate_cov_tests.rs"]
mod actuate_cov_tests;
