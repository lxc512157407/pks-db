//! MCP (Model Context Protocol) Server —— Plan34 S5-批D 薄转发层。
//!
//! 本体已迁 [`pks_mcp`]（crates/pks-mcp：轻量自研 JSON-RPC 2.0 实现 + rmcp 引擎 +
//! HTTP admin 面），此处仅保留 root 时代 `crate::mcp::X` 路径兼容。
//!
//! 协议版本 2025-11-25；stdio / Streamable HTTP 双传输；
//! 暴露 PKS-DB 全部 DSQP 能力给 AI Agent。

pub use pks_mcp::*;
