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

mod exec;
mod security;
mod triggers;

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

