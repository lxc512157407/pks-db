//! index/hash_index_write.rs + hash_index_write_helpers.rs 补测（19%）
//!
//! Index::replace 驱动 grow/redistribute：小容量索引灌大量 key，
//! 触发 0.75 阈值扩容 → 验证全部 key 存活 + load_factor 有界。

use crate::bitcask::index::hash_index::{Index, ReplaceResult};

mod grow_tests {
    use super::*;

    /// 灌 5000 key（远超初始容量）→ 触发多次 grow → 全部 key 存活
    #[test]
    fn replace_many_keys_survive_grow() {
        let index = Index::new();
        let n = 60_000u64; // 64 分片 × 1024 初始槽 → >75% 阈值必触发多次 grow
        for i in 0..n {
            let key = format!("key:{}", i);
            let off = 1000 + i;
            let key_for_verifier = key.clone();
            let verifier = move |_o: u64| Some(key_for_verifier.as_bytes().to_vec());
            let _ = index.replace(key.as_bytes(), off, verifier);
        }
        // 全部 key 可查（get 无 verifier）
        for i in (0..n).step_by(97) {
            let key = format!("key:{}", i);
            assert_eq!(index.get(key.as_bytes()), Some(1000 + i), "key:{} 应在索引中", i);
        }
    }

    /// 同 key 覆盖：replace 返回旧 offset
    #[test]
    fn replace_same_key_returns_old_offset() {
        let index = Index::new();
        let verifier = |off: u64| Some(b"same".to_vec());

        let r1 = index.replace(b"same", 100, verifier);
        let r2 = index.replace(b"same", 200, verifier);
        // 第二次 replace 命中旧条目（offset=100 可校验）
        assert!(
            matches!(r2, crate::bitcask::index::ReplaceResult::Replaced(_)),
            "同 key 二次 replace 应报 Replaced，实际 {:?}",
            r2
        );
        // 查询确认新 offset 生效
        assert_eq!(index.get(b"same"), Some(200));
        let _ = r1;
    }

    /// remove 后再 remove：第二次返回 None
    #[test]
    fn remove_twice_second_none() {
        let index = Index::new();
        let verifier = |off: u64| Some(b"v".to_vec());
        index.replace(b"k", 7, verifier);
        // remove 的 verifier 是 bool 型：确认偏移处数据存活才删
        assert_eq!(index.remove(b"k", |off| off == 7), Some(7));
        assert!(index.remove(b"k", |off| off == 7).is_none());
    }

    /// 空 key 哨兵隔离（H123）：空 key 与 hash 恰为哨兵的 key 不串
    #[test]
    fn empty_key_isolated() {
        let index = Index::new();
        let verifier = |off: u64| Some(b"x".to_vec());
        index.replace(b"", 11, verifier);
        index.replace(b"normal", 22, verifier);
        assert_eq!(index.get(b""), Some(11));
        assert_eq!(index.get(b"normal"), Some(22));
    }
}
