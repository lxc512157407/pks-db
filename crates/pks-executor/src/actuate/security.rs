//! 动作安全判定面（自 actuate.rs 1:1 下沉）：目标校验 / 白名单 / 破坏性标记。

use super::super::DsqpExecutor;
use super::super::actuate_helpers::now_secs;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::{ACTUATE_WHITELIST_RUNTIME, ActionType};

impl DsqpExecutor {
    pub(crate) fn validate_actuate_target(target: &str) -> PksResult<()> {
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
    pub(crate) fn actuate_whitelist_allows(action: &str) -> bool {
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
}
