use super::BoxRes;
use super::helpers::{audit_import, batches_to_json_rows};
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

/// 读取请求 body 并解析 JSON。
pub(super) async fn parse_body<B>(req: Request<B>) -> Result<Value, Response<Full<Bytes>>>
// ===== 模块拆分（2026-09-26，自原 739 行单文件按 handler 族拆出）=====
// body 解析 + 上传
mod upload_parse;
// 预览
mod upload_preview;
// 执行导入
mod upload_execute;
// 外表复制
mod foreign_copy;

pub use foreign_copy::*;
pub use upload_execute::*;
pub use upload_preview::*;
pub(super) use upload_parse::*;
