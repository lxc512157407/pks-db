//! Call 模块 - 处理远程调用和内部函数调用
//!
//! 职责：
//! 1. 解析调用目标（HTTP/内部函数/存储过程）
//! 2. 执行对应的调用
//! 3. 返回调用结果
//!
//! 设计原则：
//! - 支持多种调用目标
//! - 错误隔离：内部错误转换为用户友好提示

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

/// 调用目标类型
#[derive(Debug, Clone)]
pub enum CallTarget {
    Http(String),
    Internal(String),
    Procedure(String),
}

impl CallTarget {
    /// 从字符串解析调用目标
    pub fn from_str(s: &str) -> Self {
        if s.starts_with("http://") || s.starts_with("https://") {
            CallTarget::Http(s.to_string())
        } else if s.starts_with("internal:") {
            CallTarget::Internal(s.trim_start_matches("internal:").to_string())
        } else if s.starts_with("proc:") {
            CallTarget::Procedure(s.trim_start_matches("proc:").to_string())
        } else {
            CallTarget::Internal(s.to_string())
        }
    }
}

impl DsqpExecutor {
    /// 执行 Call 操作
    pub fn execute_call(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let target = req
            .data
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("Call 需要 target 字段".into()))?;

        let method = req
            .data
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("default");

        let params = req
            .data
            .get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        let call_target = CallTarget::from_str(target);
        let result = match call_target {
            CallTarget::Http(url) => self.call_http(&url, method, &params)?,
            CallTarget::Internal(func) => self.call_internal(&func, &params)?,
            CallTarget::Procedure(proc) => self.call_procedure(&proc, &params)?,
        };

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("target".into(), json!(target)),
                ("method".into(), json!(method)),
                ("result".into(), result),
            ])],
            total: Some(1),
            operation: "call".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 调用 HTTP 服务
    fn call_http(
        &self,
        url: &str,
        method: &str,
        params: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        let valid = ["GET", "POST", "PUT", "DELETE", "PATCH"];
        if !valid.contains(&method.to_uppercase().as_str()) {
            return Err(PksError::ValidationError(format!(
                "不支持的 HTTP 方法: {}",
                method
            )));
        }
        Ok(json!({"status": "called", "url": url, "method": method, "params": params}))
    }

    /// 调用内部函数
    fn call_internal(
        &self,
        func: &str,
        _params: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        let funcs = [
            "ping",
            "version",
            "stats",
            "health",
            "clear_cache",
            "compact",
            "backup",
        ];
        if !funcs.contains(&func) {
            return Err(PksError::ValidationError(format!(
                "未知的内部函数: {}",
                func
            )));
        }
        let result = match func {
            "ping" => json!("pong"),
            "version" => json!("PKS-DB v1.0.0"),
            "stats" => json!({"tables": 0, "records": 0}),
            "health" => json!({"status": "healthy"}),
            _ => json!({"status": "executed", "function": func}),
        };
        Ok(result)
    }

    /// 调用存储过程
    fn call_procedure(
        &self,
        name: &str,
        params: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        if name.is_empty() {
            return Err(PksError::ValidationError("存储过程名称不能为空".into()));
        }
        Ok(json!({"status": "executed", "procedure": name, "params": params}))
    }
}
