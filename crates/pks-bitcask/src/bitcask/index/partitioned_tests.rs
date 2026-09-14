//! index/partitioned.rs 补测（基线 28%）
//! 分区索引：写入/读取 fan-out/remove/clear/key_shard_index。

mod partitioned_tests {
    use crate::bitcask::index::partitioned::PartitionedIndex;
    use crate::bitcask::index::hash_index::ReplaceResult;
    use std::sync::Arc;

    fn make_index() -> PartitionedIndex {
        PartitionedIndex::new(4)
    }

    #[test]
    fn insert_and_get_fanout() {
        let idx = make_index();
        assert_eq!(idx.num_shards(), 4);

        for i in 0..100 {
            let key = format!("k{}", i);
            let verifier = |o: u64| Some(o.to_le_bytes().to_vec());
            let _ = idx.replace(key.as_bytes(), 1000 + i, verifier);
        }
        for i in 0..100 {
            let key = format!("k{}", i);
            assert_eq!(idx.get(key.as_bytes()), Some(1000 + i));
        }
        assert!(idx.get(b"ghost").is_none());
    }

    /// remove 后 get None
    #[test]
    fn remove_then_get_none() {
        let idx = make_index();
        let verifier = |_o: u64| Some(b"v".to_vec());
        idx.replace(b"rm", 5, verifier);
        assert_eq!(idx.get(b"rm"), Some(5));
        // remove 的 verifier 为 bool 型（存活判定）
        assert_eq!(idx.remove(b"rm", |_o| true), Some(5));
        assert_eq!(idx.get(b"rm"), None);
    }

    /// replace 返回 Replaced（同 key 二次）
    #[test]
    fn replace_same_key_replaced() {
        let idx = make_index();
        // verifier 语义：给定 offset 返回该处存储的 key（"dup"）
        let verifier = |_o: u64| Some(b"dup".to_vec());
        let _ = idx.replace(b"dup", 11, verifier);
        assert!(
            matches!(idx.replace(b"dup", 22, verifier), ReplaceResult::Replaced(_)),
            "同 key 二次 replace 应报 Replaced"
        );
        assert_eq!(idx.get(b"dup"), Some(22));
    }

    /// collect_all_offsets 跨分区收集
    #[test]
    fn collect_all_offsets_spans_partitions() {
        let idx = make_index();
        let verifier = |_o: u64| Some(b"x".to_vec());
        for i in 0..40 {
            idx.replace(format!("key{}", i).as_bytes(), 100 + i as u64, verifier);
        }
        let offsets = idx.collect_all_offsets();
        assert_eq!(offsets.len(), 40);
    }

    /// clear 清空全部分区
    #[test]
    fn clear_empties_all() {
        let idx = make_index();
        let verifier = |_o: u64| Some(b"x".to_vec());
        for i in 0..20 {
            idx.replace(format!("c{}", i).as_bytes(), 1 + i as u64, verifier);
        }
        idx.clear();
        assert!(idx.collect_all_offsets().is_empty());
        assert_eq!(idx.get(b"c1"), None);
    }

    /// key_shard_index 路由确定性（内部 Index 的 64 分片下标，非分区数）
    #[test]
    fn key_shard_index_deterministic() {
        let idx = make_index();
        let s1 = idx.key_shard_index(b"routing-key");
        let s2 = idx.key_shard_index(b"routing-key");
        assert_eq!(s1, s2, "同 key 路由应确定");
        assert!(s1 < 64, "内部 Index 分片数应为 64");
    }

    /// Arc 共享（Arc<PartitionedIndex> 跨线程句柄编译验证）
    #[test]
    fn arc_shared_handle() {
        let idx = Arc::new(make_index());
        let idx2 = Arc::clone(&idx);
        let verifier = |_o: u64| Some(b"v".to_vec());
        let _ = idx2.replace(b"arc", 1, verifier);
        assert_eq!(idx.get(b"arc"), Some(1));
    }
}
