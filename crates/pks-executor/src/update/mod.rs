//! UPDATE 域（update.rs 目录化 1:1 下沉）。

//! 更新模块 - 负责处理 Update 操作
//!
//! 职责：
//! 1. 根据过滤条件查找目标记录
//! 2. 执行更新操作（支持原子操作符）
//! 3. 处理 TTL 过期数据

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::Row;
use serde_json::Value;
use std::collections::HashMap;

mod update_main;
mod update_write;

pub use update_main::*;

#[cfg(test)]
mod update_deep_tests;
#[cfg(test)]
mod update_operator_matrix_tests;
