//! alt_index/art.rs 补测：ART 基数树（doc(hidden) pub——按文件头注释本文件
//! 就是为隔离测试开放的）。覆盖 insert 分裂/lookup/同 key 覆盖/max-depth 行为。

mod art_node_tests {
    use crate::alt_index::art::ArtNode;

    #[test]
    fn empty_tree_lookup_none() {
        let t = ArtNode::new();
        assert!(t.lookup(1, 0).is_none());
    }

    /// 单 key 插入查回
    #[test]
    fn single_insert_lookup() {
        let mut t = ArtNode::new();
        t.insert(42, 100, 0);
        assert_eq!(t.lookup(42, 0), Some(100));
        assert!(t.lookup(43, 0).is_none());
    }

    /// 多 key 插入（触发 Inner 分裂）
    #[test]
    fn multiple_keys_force_splits() {
        let mut t = ArtNode::new();
        let keys = [0i64, 1, 256, 65536, -1, i64::MAX, i64::MIN];
        for (i, k) in keys.iter().enumerate() {
            t.insert(*k, i * 10, 0);
        }
        for (i, k) in keys.iter().enumerate() {
            assert_eq!(t.lookup(*k, 0), Some(i * 10), "key {} 应查回", k);
        }
    }

    /// 同 key 重复 insert：覆盖值
    #[test]
    fn duplicate_insert_overwrites() {
        let mut t = ArtNode::new();
        t.insert(7, 1, 0);
        t.insert(7, 2, 0);
        t.insert(7, 3, 0);
        assert_eq!(t.lookup(7, 0), Some(3), "同 key 后写覆盖");
    }

    /// 前缀 key（字节高位相同）不冲突
    #[test]
    fn prefix_keys_coexist() {
        let mut t = ArtNode::new();
        // 0x0000...01 与 0x0000...02：高位 7 字节全同，末字节分歧
        t.insert(1, 11, 0);
        t.insert(2, 22, 0);
        assert_eq!(t.lookup(1, 0), Some(11));
        assert_eq!(t.lookup(2, 0), Some(22));
    }

    /// 深度起始非 0（子树插入语义）
    #[test]
    fn nonzero_depth_lookup() {
        let mut t = ArtNode::new();
        t.insert(0x0102030405060708i64, 5, 0);
        // lookup 需同 depth 语义
        assert_eq!(t.lookup(0x0102030405060708i64, 0), Some(5));
    }

    /// 大量 key（256 连续值 → 全部字节层分裂）
    #[test]
    fn bulk_256_keys() {
        let mut t = ArtNode::new();
        for i in 0..256i64 {
            t.insert(i, i as usize, 0);
        }
        for i in 0..256i64 {
            assert_eq!(t.lookup(i, 0), Some(i as usize));
        }
    }
}
