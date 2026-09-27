//! 迁移任务管理域（task.rs 目录化 1:1 下沉）。

use super::BoxRes;
use super::foreign::parse_query_params;
use super::upload::parse_body;
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::BodyExt;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

mod task_crud;
mod task_lifecycle;
mod task_progress;

pub use task_crud::*;
pub use task_lifecycle::*;
pub use task_progress::*;
