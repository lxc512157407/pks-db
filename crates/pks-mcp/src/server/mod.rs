//! MCP Server — 业务核心（协议外壳收割后）
//!
//! plan24 收割（2026-08-21）：自研 MCP 协议外壳（JSON-RPC 信封 handle_raw /
//! initialize / resources / prompts 处理器）已物理删除——MCP 协议端点由
//! rmcp 引擎（rmcp_engine.rs，/mcp）承担；本模块只保留**业务核心**：
//!   - `call_dsqp` / `call_create_table` / `call_list_tables` / `call_get_stats`
//!     / `call_admin`（tools*.rs，rmcp ToolRouter 与 /dsqp 直调共用）
//!   - registry.rs（工具元数据 + DSQP 扩展声明单一事实源）
//!
//! stdio 传输：`serve_stdio`（本模块尾部薄壳，逐行原生 DSQP JSON，main.rs `--dsqp`）。
//! 注意：不存在 MCP 协议级 stdio 入口（rmcp 未启用 transport-io feature；
//! 20260825 审计清理：旧注释虚构的 `--mcp` 入口已随收割删除）。

mod tools;
mod tools_admin;
#[doc(hidden)]
pub mod tools_route;
mod tools_transact;
#[doc(hidden)]
pub mod tools_translate;
pub mod registry;
// Plan 24：rmcp 3.x 协议引擎（默认不编译，--features mcp-sdk 启用）
#[cfg(feature = "mcp-sdk")]
pub mod rmcp_engine;

use crate::engine::PksDb;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

/// MCP Server 主结构
pub struct McpServer {
    pub(crate) db: Arc<PksDb>,
}

impl McpServer {
    /// 创建 MCP Server 实例
    pub fn new(db: PksDb) -> Self {
        Self { db: Arc::new(db) }
    }

    /// 底层引擎句柄（plan31 2.1：集成测试与外部工具的直调入口）。
    pub fn db(&self) -> &Arc<PksDb> {
        &self.db
    }

    /// stdio 传输薄壳：stdin 逐行读**原生 DSQP JSON**，stdout 逐行写结果。
    ///
    /// 收割改写：旧实现是完整 MCP 协议 stdio（JSON-RPC 信封 + initialize 握手，
    /// handle_raw 分发）——该协议面已由 rmcp 引擎承担（/mcp 与 mcp-sdk
    /// feature 下的 stdio）。`--dsqp` 入口语义 = 原生 DSQP 行协议（与 /dsqp
    /// HTTP 端点同款载荷：`{"operation":...}`），逐行 call_dsqp 直调。
    ///
    /// 安全修复保留：限制单行请求大小（read_line 无上限增长内存，32MB 与
    /// HTTP body 上限 MAX_BODY_SIZE 对齐），超限拒绝不喂解析器。
    pub fn serve_stdio(&self) {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let mut line = String::new();

        const MAX_STDIO_LINE: usize = 32 * 1024 * 1024;

        loop {
            line.clear();
            let bytes = stdin.lock().read_line(&mut line);
            match bytes {
                Ok(0) => break, // EOF
                Ok(_) => {
                    // 行大小守卫：超限直接拒绝并清空，不喂给解析器
                    if line.len() > MAX_STDIO_LINE {
                        tracing::warn!(
                            len = line.len(),
                            max = MAX_STDIO_LINE,
                            "stdio 请求行过大，拒绝"
                        );
                        line.clear();
                        let _ = writeln!(
                            stdout,
                            "{{\"status\":\"error\",\"error\":\"request too large\"}}"
                        );
                        let _ = stdout.flush();
                        continue;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    // B51 同款：业务失败也是正常 JSON 行（不崩溃主循环）
                    let response = self.dispatch_stdio_line(trimmed);
                    let _ = writeln!(stdout, "{}", response);
                    let _ = stdout.flush();
                }
                Err(_) => break,
            }
        }
    }

    /// 单行原生 DSQP 处理（stdio 与 /dsqp 单条同款语义：call_dsqp 直调）。
    fn dispatch_stdio_line(&self, raw: &str) -> String {
        let v: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => {
                return format!(
                    "{{\"status\":\"error\",\"error\":\"parse error: {}\"}}",
                    e
                );
            }
        };
        match self.call_dsqp(&v) {
            Ok(text) => text,
            Err(e) => format!("{{\"status\":\"error\",\"error\":\"{}\"}}", e),
        }
    }
}
