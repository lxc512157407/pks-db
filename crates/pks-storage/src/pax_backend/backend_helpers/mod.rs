//! PaxBackend 辅助函数和部分方法实现
//!
//! 从 backend_impl.rs 拆分以满足单文件不超过 300 行的架构约束。
//! 包含：锁辅助函数、事务快照、扫描方法，回滚逻辑、原子更新。

use super::*;
use crate::columnar_store::ColumnValue;
use pks_common::value::{CompactValue, Row};
use pks_common::storage_backend::{StorageBackend};
use smallvec::SmallVec;
use std::collections::HashMap;
pub(super) use super::PaxTable;
pub(super) use super::pax_blocks;

// ===== 模块拆分（2026-09-26，自原 1176 行单文件按层拆出）=====
// 自由函数族（row_snapshot/compact_values/atomic update）
mod row_utils;
// PaxBackend 方法族（扫描/rotate/重聚簇/事务）
mod recluster;
mod rotate;
mod scans;
mod txn;

pub(crate) use recluster::*;
pub(crate) use rotate::*;
pub(crate) use scans::*;
pub(crate) use txn::*;
pub(crate) use row_utils::*;

#[cfg(test)]
mod backend_helpers_atomic_tests;
