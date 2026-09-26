use super::RemoteShardBackend;
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::wal::{TxnId, WalLsn};
use std::collections::HashMap;
use std::sync::Arc;

// ===== 模块拆分（2026-09-26，自原 953 行单文件按层拆出）=====
// StorageBackend trait 实现（Raft 复制通道）
mod trait_impl;
// RemoteShardBackend 固有方法（expand_named/insert_many_with_txn）
mod native_impl;

pub(crate) use native_impl::*;
pub(crate) use trait_impl::*;

#[cfg(test)]
mod coverage_tests;
