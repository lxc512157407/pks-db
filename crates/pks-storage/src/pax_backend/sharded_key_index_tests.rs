//! sharded_key_index.rs 补测（基线 24%）
//! 覆盖：分片路由、insert/get/remove、SeqFastPath 连续 key、collect_keys 谓词、reserve。

use crate::pax_backend::sharded_key_index::ShardedKeyIndex;

mod index_tests {
    use super::*;

    #[test]
    fn insert_get_remove_cycle() {
        let idx = ShardedKeyIndex::new();
        assert!(idx.is_empty());

        idx.insert(1, (0, 0));
        idx.insert(2, (0, 1));
        idx.insert(999_999, (3, 7));

        assert_eq!(idx.get(1), Some((0, 0)));
        assert_eq!(idx.get(2), Some((0, 1)));
        assert_eq!(idx.get(999_999), Some((3, 7)));
        assert_eq!(idx.get(3), None);
        assert_eq!(idx.len(), 3);

        idx.remove(2);
        assert_eq!(idx.get(2), None);
        assert_eq!(idx.len(), 2);

        // 重复 insert 覆盖
        idx.insert(1, (9, 9));
        assert_eq!(idx.get(1), Some((9, 9)));
        assert_eq!(idx.len(), 2);
    }

    /// 负 key 与跨分片分布
    #[test]
    fn negative_keys_and_distribution() {
        let idx = ShardedKeyIndex::new();
        for k in -50..50 {
            idx.insert(k, (0, (k + 50) as usize));
        }
        assert_eq!(idx.len(), 100);
        for k in -50..50 {
            assert_eq!(idx.get(k), Some((0, (k + 50) as usize)));
        }
    }

    /// insert_block_keys 批量：block_idx 固定，offset = 数组下标
    #[test]
    fn insert_block_keys_batch() {
        let idx = ShardedKeyIndex::new();
        idx.insert_block_keys(&[10, 20, 30], 2);
        assert_eq!(idx.get(10), Some((2, 0)));
        assert_eq!(idx.get(20), Some((2, 1)));
        assert_eq!(idx.get(30), Some((2, 2)));
    }

    /// SeqFastPath：连续递增 key 走 Vec 直索引
    #[test]
    fn sequential_keys_fast_path() {
        let idx = ShardedKeyIndex::new();
        let keys: Vec<i64> = (1000..1100).collect();
        idx.insert_block_keys(&keys, 1);
        for (off, k) in keys.iter().enumerate() {
            assert_eq!(idx.get(*k), Some((1, off)));
        }
    }

    /// reserve 预分配不改变语义
    #[test]
    fn reserve_keeps_semantics() {
        let idx = ShardedKeyIndex::new();
        idx.reserve(1000);
        idx.insert(7, (1, 1));
        assert_eq!(idx.get(7), Some((1, 1)));
    }

    /// collect_keys 按谓词收集
    #[test]
    fn collect_keys_with_predicate() {
        let idx = ShardedKeyIndex::new();
        for k in 0..20 {
            idx.insert(k, (0, k as usize));
        }
        let mut even = idx.collect_keys(|k| k % 2 == 0);
        even.sort_unstable();
        assert_eq!(even, vec![0, 2, 4, 6, 8, 10, 12, 14, 16, 18]);
    }
}
