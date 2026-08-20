//! MCP Server — JSON-RPC 2.0 over stdin/stdout
//!
//! 实现 MCP 协议核心方法：
//!   - initialize / initialized（握手）
//!   - tools/list（列出所有工具）
//!   - tools/call（调用工具 → DSQP 操作）
//!   - resources/list + resources/read（表 schema / 统计信息）
//!   - prompts/list + prompts/get（预设查询模板）
//!
//! 传输层：stdio（stdin 逐行读 JSON，stdout 逐行写 JSON）
//! 零额外依赖，只用 serde_json + tokio。

mod handlers;
mod handlers_helpers;
#[doc(hidden)]
pub mod jsonrpc;
#[doc(hidden)]
pub mod registry;
mod tools;
mod tools_admin;
#[doc(hidden)]
pub mod tools_route;
mod tools_transact;
#[doc(hidden)]
pub mod tools_translate;

// Plan 24 P0：rmcp 双轨骨架（spike 验证前不启用，仅预留编译门控）。
// 验证通过后：
//   1. 现有 handlers/jsonrpc/registry/tools 整体搬入 legacy_engine
//   2. rmcp_engine 实现 rmcp server handler trait
//   3. serve() 顶层改为 #[cfg] 双轨分发
#[cfg(feature = "mcp-sdk")]
pub mod rmcp_engine;

use crate::engine::PksDb;
use serde_json::json;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

pub use jsonrpc::{JsonRpcError, JsonRpcRequest, JsonRpcResponse};

/// MCP Server 主结构
pub struct McpServer {
    pub(crate) db: Arc<PksDb>,
}

impl McpServer {
    /// 创建 MCP Server 实例
    pub fn new(db: PksDb) -> Self {
        Self { db: Arc::new(db) }
    }

    /// 启动 MCP Server（stdio 模式，阻塞运行）
    pub fn serve(&self) {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let mut line = String::new();

        // 安全修复：限制单行请求大小。read_line 无上限增长内存，
        // 一个持续推送无换行数据的客户端可让 line 无限膨胀直到 OOM。
        // 32MB 与 HTTP body 上限（MAX_BODY_SIZE）对齐。
        const MAX_STDIO_LINE: usize = 32 * 1024 * 1024;

        loop {
            line.clear();
            let bytes = stdin.lock().read_line(&mut line);
            match bytes {
                Ok(0) => break, // EOF
                Ok(_) => {
                    // 行大小守卫：超限直接拒绝并清空，不喂给 simd_json 解析
                    if line.len() > MAX_STDIO_LINE {
                        tracing::warn!(
                            len = line.len(),
                            max = MAX_STDIO_LINE,
                            "stdio 请求行过大，拒绝"
                        );
                        line.clear();
                        let _ = writeln!(
                            stdout,
                            "{{\"jsonrpc\":\"2.0\",\"error\":{{\"code\":-32608,\"message\":\"request too large\"}},\"id\":null}}"
                        );
                        let _ = stdout.flush();
                        continue;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let response = self.handle_raw(trimmed);
                    // B51: 序列化失败回退而非 panic（铁律 9），防止主循环崩溃
                    let json_str = serde_json::to_string(&response).unwrap_or_else(|e| {
                        tracing::error!(error = %e, "MCP 响应序列化失败，回退为 internal error");
                        "{\"jsonrpc\":\"2.0\",\"error\":{\"code\":-32603,\"message\":\"internal error\"},\"id\":null}".to_string()
                    });
                    let _ = writeln!(stdout, "{}", json_str);
                    let _ = stdout.flush();
                }
                Err(_) => break,
            }
        }
    }

    /// 处理单条 JSON-RPC 请求，返回响应（pub 供 HTTP transport 调用）
    pub fn handle_raw(&self, raw: &str) -> JsonRpcResponse {
        let mut buf = raw.as_bytes().to_vec();
        let req: jsonrpc::JsonRpcRequest = match simd_json::serde::from_slice(&mut buf) {
            Ok(r) => r,
            Err(e) => return jsonrpc::error(None, -32700, &format!("Parse error: {}", e)),
        };

        // notifications（无 id）不需要响应
        if req.id.is_none() && req.method == "notifications/initialized" {
            return jsonrpc::success(None, json!(null));
        }

        match req.method.as_str() {
            "initialize" => self.handle_initialize(req),
            "initialized" => jsonrpc::success(req.id, json!(null)),
            "tools/list" => self.handle_tools_list(req),
            "tools/call" => self.handle_tools_call(req),
            "resources/list" => self.handle_resources_list(req),
            "resources/read" => self.handle_resources_read(req),
            "prompts/list" => self.handle_prompts_list(req),
            "prompts/get" => self.handle_prompts_get(req),
            _ => jsonrpc::error(req.id, -32601, &format!("Method not found: {}", req.method)),
        }
    }
}
