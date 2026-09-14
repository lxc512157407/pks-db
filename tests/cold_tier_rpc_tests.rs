//! 冷层后端集成测试：RemoteBlockPersistence（存算分离 RPC 转发）
//!
//! 验证：计算节点侧 RemoteBlockPersistence.write_block → RPC → 存储节点侧
//! LocalFileBlockPersistence；read_block 反向取回。
//!
//! 用一个 TestRpc 同时实现 NodeRpcClient + 持有存储节点侧 BlockPersistence，
//! 模拟"计算节点 ↔ 存储节点"完整链路（无真实网络，但走完整 RPC trait 边界）。
#![cfg(feature = "distributed")]

use std::collections::HashMap;
use std::sync::Arc;

use pks_db::distributed::remote_backend::NodeRpcClient;
use pks_db::distributed::types::NodeId;
use pks_db::error::{PksError, PksResult};
use pks_db::storage::pks_backend::{CompactValue, Row};
use pks_db::distributed::tiered_rpc::RemoteBlockPersistence;
use pks_db::storage::tiered_store::backends::LocalFileBlockPersistence;
use pks_db::storage::tiered_store::{BlockPersistence, WarmBlock};
use tempfile::TempDir;

/// 测试用 RPC：把 remote_store_block/fetch_block 转发到存储节点侧的 BlockPersistence。
struct TestRpc {
    storage_node_backend: Arc<dyn BlockPersistence + Send + Sync>,
}

impl NodeRpcClient for TestRpc {
    fn remote_insert(
        &self,
        _t: NodeId,
        _table: &str,
        _key: i64,
        _v: &[CompactValue],
        _field_names: &[String],
    ) -> PksResult<()> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_update(
        &self,
        _t: NodeId,
        _table: &str,
        _key: i64,
        _v: &[CompactValue],
        _field_names: &[String],
    ) -> PksResult<()> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_get(&self, _t: NodeId, _table: &str, _key: i64) -> PksResult<Option<Arc<Row>>> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_scan(
        &self,
        _t: NodeId,
        _table: &str,
        _f: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_delete(&self, _t: NodeId, _table: &str, _key: i64) -> PksResult<()> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_prepare(
        &self,
        _t: NodeId,
        _txn: &str,
        _ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_commit(&self, _t: NodeId, _txn: &str) -> PksResult<()> {
        Err(PksError::Internal("not used".into()))
    }
    fn remote_rollback(&self, _t: NodeId, _txn: &str) -> PksResult<()> {
        Err(PksError::Internal("not used".into()))
    }

    fn remote_fetch_block(
        &self,
        _t: NodeId,
        table: &str,
        block_idx: usize,
        handle: &[u8],
    ) -> PksResult<Vec<u8>> {
        let handle_vec: Vec<u8> = handle.to_vec();
        pks_db::distributed::tiered_rpc::serve_fetch_block(
            self.storage_node_backend.as_ref(),
            table,
            block_idx,
            &handle_vec,
        )
    }

    fn remote_store_block(
        &self,
        _t: NodeId,
        table: &str,
        block_idx: usize,
        warm_bytes: &[u8],
    ) -> PksResult<Vec<u8>> {
        pks_db::distributed::tiered_rpc::serve_store_block(
            self.storage_node_backend.as_ref(),
            table,
            block_idx,
            warm_bytes,
        )
    }
}

fn sample_block(idx: usize) -> WarmBlock {
    WarmBlock {
        block_idx: idx,
        compressed_columns: vec![],
        raw_columns: vec![],
        keys: vec![idx as i64 * 10, idx as i64 * 10 + 1],
        deleted: vec![false, true],
        row_count: 2,
        original_size: 512,
        compressed_size: 128,
        last_access: Some(std::time::Instant::now()),
    }
}

#[test]
fn rpc_roundtrip_compute_to_storage() {
    // 存储节点侧：LocalFile（模拟存储节点本地盘）
    let tmp = TempDir::new().unwrap();
    let storage_backend: Arc<dyn BlockPersistence + Send + Sync> =
        Arc::new(LocalFileBlockPersistence::new(tmp.path()).unwrap());

    // 计算节点侧：Remote，经 TestRpc 转发到存储节点
    let rpc = Arc::new(TestRpc {
        storage_node_backend: storage_backend,
    });
    let compute = RemoteBlockPersistence::new(rpc, NodeId(1));

    // write 经 RPC 落到存储节点的 LocalFile
    let block = sample_block(42);
    let handle = compute.write_block("orders", 42, &block).unwrap();
    // read 经 RPC 取回
    let loaded = compute.read_block("orders", 42, &handle).unwrap().unwrap();
    assert_eq!(loaded.block_idx, 42);
    assert_eq!(loaded.keys, vec![420, 421]);
}

#[test]
fn rpc_read_missing_returns_none() {
    let tmp = TempDir::new().unwrap();
    let storage_backend: Arc<dyn BlockPersistence + Send + Sync> =
        Arc::new(LocalFileBlockPersistence::new(tmp.path()).unwrap());
    let rpc = Arc::new(TestRpc {
        storage_node_backend: storage_backend,
    });
    let compute = RemoteBlockPersistence::new(rpc, NodeId(1));

    let empty: Vec<u8> = Vec::new();
    // 不存在的块 → 存储节点 serve_fetch_block 返回空 Vec → 计算节点侧转 None
    assert!(compute.read_block("nope", 999, &empty).unwrap().is_none());
}

#[test]
fn rpc_table_isolation() {
    let tmp = TempDir::new().unwrap();
    let storage_backend: Arc<dyn BlockPersistence + Send + Sync> =
        Arc::new(LocalFileBlockPersistence::new(tmp.path()).unwrap());
    let rpc = Arc::new(TestRpc {
        storage_node_backend: storage_backend,
    });
    let compute = RemoteBlockPersistence::new(rpc, NodeId(1));

    let block = sample_block(5);
    let h_a = compute.write_block("table_a", 5, &block).unwrap();
    // 用 table_a 的 handle 读 table_b → 存储节点 serve_fetch_block 返回空
    assert!(compute.read_block("table_b", 5, &h_a).unwrap().is_none());
    assert_eq!(
        compute
            .read_block("table_a", 5, &h_a)
            .unwrap()
            .unwrap()
            .block_idx,
        5
    );
}
