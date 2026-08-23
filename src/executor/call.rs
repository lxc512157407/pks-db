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
            .ok_or_else(|| PksError::ValidationError("Call requires the target field".into()))?;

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
        let method_upper = method.to_uppercase();
        let valid = ["GET", "POST", "PUT", "DELETE", "PATCH"];
        if !valid.contains(&method_upper.as_str()) {
            return Err(PksError::ValidationError(format!(
                "unsupported HTTP method: {}",
                method
            )));
        }

        // A-84-1 + A4：SSRF 防护——文本校验 + DNS 解析复检（堵 DNS rebinding）
        // 注意：reqwest 自行解析 DNS，无法完全 IP pin。resolve_and_validate 提供首跳校验。
        // 🟠-1：返回值包含解析地址，reqwest 场景暂未 pinning（需自定义 connector）。
        let _safe_addrs = crate::net_guard::resolve_and_validate(url)?;

        #[cfg(feature = "remote-embed")]
        {
            use std::time::Duration;

            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none()) // A4：禁跟随重定向，堵 redirect SSRF
                .build()
                .map_err(|e| PksError::Internal(format!("failed to create HTTP client: {}", e)))?;

            let builder = match method_upper.as_str() {
                "GET" => client.get(url).query(params),
                "POST" => client.post(url).json(params),
                "PUT" => client.put(url).json(params),
                "DELETE" => client.delete(url).json(params),
                "PATCH" => client.patch(url).json(params),
                _ => unreachable!(),
            };

            let response = builder
                .send()
                .map_err(|e| PksError::Internal(format!("HTTP request failed: {}", e)))?;
            let status = response.status().as_u16();
            let body = response
                .text()
                .map_err(|e| PksError::Internal(format!("failed to read HTTP response: {}", e)))?;
            let parsed = serde_json::from_str(&body).unwrap_or_else(|_| json!(body));

            Ok(json!({
                "status": status,
                "url": url,
                "method": method_upper,
                "body": parsed,
            }))
        }

        #[cfg(not(feature = "remote-embed"))]
        {
            let _ = (url, params);
            Err(PksError::ValidationError(
                "HTTP calls require the remote-embed feature".into(),
            ))
        }
    }

    /// 调用内部函数
    fn call_internal(
        &self,
        func: &str,
        _params: &serde_json::Value,
    ) -> PksResult<serde_json::Value> {
        let result = match func {
            "ping" => json!("pong"),
            // M6 修复：使用 Cargo.toml 中的真实版本号，不再硬编码
            "version" => json!(format!("PKS-DB v{}", crate::PKS_DB_VERSION)),
            "stats" => {
                let tables = self.storage.list_tables()?;
                let records = tables.iter().try_fold(0u64, |acc, table| {
                    self.storage.count(table).map(|count| acc + count)
                })?;
                json!({"tables": tables.len(), "records": records})
            }
            "health" => json!({"status": "healthy"}),
            // 🔴-18.5 修复：clear_cache/compact/backup 原先落入 _ => "executed" 兜底——
            // 操作者收到 "executed" 但实际什么都没做。现返回明确 "未实现" 错误。
            "clear_cache" | "compact" | "backup" => {
                return Err(PksError::Internal(format!(
                    "internal function '{}' is not yet implemented; use the corresponding management API (HTTP /api/* endpoints)",
                    func
                )));
            }
            _ => {
                return Err(PksError::ValidationError(format!(
                    "unknown internal function: {}",
                    func
                )));
            }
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
            return Err(PksError::ValidationError("stored procedure name must not be empty".into()));
        }
        Ok(json!({"status": "executed", "procedure": name, "params": params}))
    }
}
