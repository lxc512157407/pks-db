//! 数据导出域（export.rs 目录化 1:1 下沉）。

//! 数据导出 API — Dashboard 数据导出端点
//!
//! 端点：
//!  - GET /api/export/table?table=xxx&format=csv|xlsx|parquet|json&limit=N
//!  - POST /api/export/query  { "sql": "...", "format": "csv" }
//!
//! 依赖 feature `datafusion-integration`。

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::HeaderValue;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::datafusion::quote_ident;
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use sqlparser::ast::Statement;

use super::{err, ok};

mod formats;
mod handlers;

pub use handlers::*;
#[cfg(feature = "datafusion-integration")]
pub use handlers::{handle_export_table, handle_export_query};
pub(crate) use formats::*;
