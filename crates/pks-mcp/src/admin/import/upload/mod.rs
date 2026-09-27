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

// ===== 模块拆分（2026-09-26，自原 739 行单文件按 handler 族拆出）=====
// body 解析 + 上传
mod upload_parse;
// 预览
mod upload_preview;
// 执行导入
mod upload_execute;
// 外表复制
mod foreign_copy;

pub(crate) use foreign_copy::*;
pub(crate) use upload_execute::*;
pub(crate) use upload_preview::*;
pub(crate) use upload_parse::*;
