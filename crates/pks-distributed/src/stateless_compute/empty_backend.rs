//! 无状态节点的空存储后端（自 stateless_compute.rs 1:1 下沉）：所有写拒绝、读返回空。

use std::sync::Arc;
use super::super::scaler::ClusterScaler;
use super::super::shared_wal::SharedWal;
use super::super::types::{ClusterConfig, NodeId, ReplicationConfig};
use crate::distributed::remote_backend::{NodeRpcClient, RemoteShardBackend};
use crate::distributed::shard_router::ShardRouter;
use crate::error::PksResult;
use crate::storage::pks_backend::StorageBackend;

/// 空存储后端（所有操作返回空 / Ok，无持久化）
///
/// 用于 StatelessComputeNode 在无本地缓存时作为 RemoteShardBackend 的 local 后端占位。
#[derive(Debug, Clone, Default)]
pub struct EmptyStorageBackend;

impl crate::storage::pks_backend::StorageBackend for EmptyStorageBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _: &std::path::Path) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _: &crate::entity::EntityDef) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn insert_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn insert_many_binary(
        &self,
        _: &str,
        _: &[(i64, &[crate::storage::pks_backend::CompactValue])],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn replace_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn get_raw(&self, _: &str, _: i64) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(
        &self,
        _: &str,
        _: i64,
    ) -> crate::error::PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {
        Ok(None)
    }
    fn update_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn update(
        &self,
        _: &str,
        _: i64,
        _: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _: &str,
        _: i64,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, _: &str, _: i64) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, _: &str) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_projected(
        &self,
        _: &str,
        _: &[String],
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_filtered(
        &self,
        _: &str,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_range(
        &self,
        _: &str,
        _: i64,
        _: i64,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn count(&self, _: &str) -> crate::error::PksResult<u64> {
        Ok(0)
    }
    fn flush(&self) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn begin(&self, _: &str) -> crate::error::PksResult<crate::storage::pks_backend::Transaction> {
        Ok(crate::storage::pks_backend::Transaction {
            txn_id: String::new(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
            // plan61 P1.1 补全（无状态计算面空事务）：与同事同批
            // integration_tests/wal_hook/failpoint_tests 写法一致，
            // default = ReadCommitted——stateless 面无并发写冲突面。
            isolation_level: pks_common::backend_utils::IsolationLevel::default(),
        })
    }
    fn commit(&self, _: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// StatelessComputeNode — 无状态计算节点
// ────────────────────────────────────────────────────────────────────────────────
