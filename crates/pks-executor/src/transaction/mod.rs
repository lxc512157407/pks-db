//! 事务模块 - 负责处理 Begin, Commit, Rollback 操作
//!
//! 职责：
//! 1. 管理事务生命周期
//! 2. 保证数据一致性（ACID）
//!
//! 事务模式：
//! - 简单事务：begin → 操作 → commit/rollback
//! - 批量事务：通过 DSQP 协议的 transaction 字段

use super::DsqpExecutor;
use super::TXN_TTL_SECS;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

// ===== 模块拆分（2026-09-26，自原 877 行单文件按阶段拆出）=====
// 事务生命周期（begin/commit/rollback + TTL + 失败清理）
mod txn_lifecycle;
// workspace 闸门/OCC 校验/落盘
mod txn_workspace;
// 写持久化与索引重建
mod txn_persist;
// B-8：子事务保存点（SAVEPOINT / ROLLBACK TO / RELEASE）
mod txn_savepoint;

pub(crate) use txn_lifecycle::*;
pub(crate) use txn_persist::*;
pub(crate) use txn_savepoint::*;
pub(crate) use txn_workspace::*;

#[cfg(test)]
#[path = "tests_711.rs"]
mod transaction_isolation_tests;
#[cfg(test)]
#[path = "transaction_txn_writes_tests.rs"]
mod transaction_txn_writes_tests;
