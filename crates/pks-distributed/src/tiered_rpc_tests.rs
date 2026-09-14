//! tiered_rpc.rs 补测：RemoteBlockPersistence 转发语义（存算分离冷层）
//! Fake 只覆写 remote_store_block/remote_fetch_block（其余 24 个方法吃 trait 默认实现）。

mod remote_block_persistence_tests {
    use crate::distributed::remote_backend::NodeRpcClient;
    use crate::distributed::tiered_rpc::RemoteBlockPersistence;
    use crate::distributed::types::NodeId;
    use crate::error::PksError;
    use crate::storage::tiered_store::{BlockPersistence, WarmBlock};
    use pks_common::column_value::ColumnValue;
    use pks_common::value::{CompactValue, Row};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    type StoreLog = Mutex<Vec<(String, usize, Vec<u8>)>>;

    fn unimp<T>() -> Result<T, PksError> {
        Err(PksError::ConfigError("fake: 不支持".into()))
    }

    /// Fake RPC：store 记录并返回 token；fetch 按 (table, idx) 预设返回
    /// Ok(bytes) / Err(TableNotFound) / 缺失=空 Vec。其余方法用 trait 默认实现。
    struct FakeTierRpc {
        store_calls: StoreLog,
        fetch_map: HashMap<(String, usize), FetchOutcome>,
    }

    enum FetchOutcome {
        Bytes(Vec<u8>),
        NotFound,
    }

    impl NodeRpcClient for FakeTierRpc {
        fn remote_insert(&self, _t: NodeId, _tb: &str, _k: i64, _v: &[CompactValue], _f: &[String]) -> Result<(), PksError> {
            unimp()
        }
        fn remote_update(&self, _t: NodeId, _tb: &str, _k: i64, _v: &[CompactValue], _f: &[String]) -> Result<(), PksError> {
            unimp()
        }
        fn remote_get(&self, _t: NodeId, _tb: &str, _k: i64) -> Result<Option<Arc<Row>>, PksError> {
            unimp()
        }
        fn remote_scan(&self, _t: NodeId, _tb: &str, _f: &HashMap<String, serde_json::Value>) -> Result<Vec<Row>, PksError> {
            unimp()
        }
        fn remote_delete(&self, _t: NodeId, _tb: &str, _k: i64) -> Result<(), PksError> {
            unimp()
        }
        fn remote_prepare(&self, _t: NodeId, _tx: &str, _k: &[(String, i64, Vec<u8>)]) -> Result<bool, PksError> {
            unimp()
        }
        fn remote_commit(&self, _t: NodeId, _tx: &str) -> Result<(), PksError> {
            unimp()
        }
        fn remote_rollback(&self, _t: NodeId, _tx: &str) -> Result<(), PksError> {
            unimp()
        }
        fn remote_fetch_block(
            &self,
            _t: NodeId,
            table: &str,
            idx: usize,
            _h: &[u8],
        ) -> Result<Vec<u8>, PksError> {
            match self.fetch_map.get(&(table.to_string(), idx)) {
                Some(FetchOutcome::Bytes(b)) => Ok(b.clone()),
                Some(FetchOutcome::NotFound) => {
                    Err(PksError::TableNotFound("evicted".into()))
                }
                None => Ok(vec![]),
            }
        }
        fn remote_store_block(
            &self,
            _t: NodeId,
            table: &str,
            idx: usize,
            warm_bytes: &[u8],
        ) -> Result<Vec<u8>, PksError> {
            self.store_calls
                .lock()
                .unwrap()
                .push((table.to_string(), idx, warm_bytes.to_vec()));
            Ok(vec![0xAA])
        }
    }

    fn make_warm(idx: usize) -> WarmBlock {
        WarmBlock {
            block_idx: idx,
            compressed_columns: vec![],
            raw_columns: vec![Some(vec![ColumnValue::I64(1), ColumnValue::I64(2)])],
            keys: vec![1, 2],
            deleted: vec![false, false],
            row_count: 2,
            compressed_size: 0,
            original_size: 0,
            last_access: None,
        }
    }

    fn persistence(
        fetch: HashMap<(String, usize), FetchOutcome>,
    ) -> (RemoteBlockPersistence, Arc<FakeTierRpc>) {
        let rpc = Arc::new(FakeTierRpc {
            store_calls: Mutex::new(vec![]),
            fetch_map: fetch,
        });
        let p = RemoteBlockPersistence::new(rpc.clone() as Arc<dyn NodeRpcClient>, NodeId::new(7));
        (p, rpc)
    }

    /// write_block：bytes 转发到存储节点，handle 透传 token
    #[test]
    fn write_forwards_and_returns_token() {
        let (p, rpc) = persistence(HashMap::new());
        let handle = p.write_block("t", 3, &make_warm(3)).expect("转发应成功");
        assert_eq!(handle, vec![0xAA]);
        let stored = rpc.store_calls.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!((stored[0].0.as_str(), stored[0].1), ("t", 3));
        assert!(!stored[0].2.is_empty(), "warm_bytes 应非空");
    }

    /// read_block：postcard bytes → WarmBlock（last_access 刷新）
    #[test]
    fn read_deserializes_warm_block() {
        let warm = make_warm(5);
        let bytes = postcard::to_allocvec(&warm).unwrap();
        let mut fetch = HashMap::new();
        fetch.insert(("t".to_string(), 5), FetchOutcome::Bytes(bytes));
        let (p, _) = persistence(fetch);
        let back = p.read_block("t", 5, &vec![]).unwrap().expect("应有块");
        assert_eq!(back.block_idx, 5);
        assert_eq!(back.keys, vec![1, 2]);
        assert!(back.last_access.is_some(), "读取后 last_access 应刷新");
    }

    /// read_block：NotFound → None（块被 evict/truncate 语义）
    #[test]
    fn read_not_found_is_none() {
        let mut fetch = HashMap::new();
        fetch.insert(("t".to_string(), 9), FetchOutcome::NotFound);
        let (p, _) = persistence(fetch);
        assert!(p.read_block("t", 9, &vec![]).unwrap().is_none());
    }

    /// read_block：空 bytes → None
    #[test]
    fn read_empty_bytes_is_none() {
        let (p, _) = persistence(HashMap::new());
        assert!(p.read_block("t", 1, &vec![]).unwrap().is_none());
    }

    /// read_block：损坏 bytes → Err（deserialize 失败响亮报错）
    #[test]
    fn read_corrupted_bytes_err() {
        let mut fetch = HashMap::new();
        fetch.insert(
            ("t".to_string(), 2),
            FetchOutcome::Bytes(vec![0xFF, 0xFE, 0xFD]),
        );
        let (p, _) = persistence(fetch);
        assert!(p.read_block("t", 2, &vec![]).is_err());
    }

    /// delete_block：设计内 no-op（存储节点 WAL truncate 回收）
    #[test]
    fn delete_is_noop_ok() {
        let (p, _) = persistence(HashMap::new());
        assert!(p.delete_block("t", 1, &vec![]).is_ok());
    }
}
