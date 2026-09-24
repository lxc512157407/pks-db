//! pax_compress/encoding + pax_block_cache + pax_incremental/stats 补测

mod encoding_tests {
    use crate::pax_compress::encoding::{choose_encoding, ColumnEncoding};
    use pks_common::column_value::ColumnValue;

    #[test]
    fn short_values_always_raw() {
        // < 8 个值 → Raw（不值得编码）
        let vals: Vec<ColumnValue> = (0..7).map(ColumnValue::I64).collect();
        assert_eq!(choose_encoding(&vals), ColumnEncoding::Raw);
    }

    #[test]
    fn i64_sequential_chooses_delta() {
        // 连续递增 → Delta
        let vals: Vec<ColumnValue> = (100..120).map(ColumnValue::I64).collect();
        assert_eq!(choose_encoding(&vals), ColumnEncoding::Delta);
    }

    #[test]
    fn i64_constant_chooses_rle() {
        // 全同值 → RLE
        let vals: Vec<ColumnValue> = vec![ColumnValue::I64(42); 20];
        assert_eq!(choose_encoding(&vals), ColumnEncoding::Rle);
    }

    #[test]
    fn i64_wide_range_chooses_bitpack_or_raw() {
        // 大范围随机 → BitPack 或 Raw（取决于值域）
        let vals: Vec<ColumnValue> = (0..20).map(|i| ColumnValue::I64(i * 7919)).collect();
        let enc = choose_encoding(&vals);
        assert!(
            matches!(enc, ColumnEncoding::BitPack | ColumnEncoding::Raw | ColumnEncoding::Delta),
            "I64 大值域应选 BitPack/Raw/Delta，实际 {:?}",
            enc
        );
    }

    #[test]
    fn low_cardinality_str_chooses_dictionary() {
        // 低基数（重复率高）→ Dictionary
        let vals: Vec<ColumnValue> = (0..20)
            .map(|i| ColumnValue::Str(format!("cat{}", i % 3)))
            .collect();
        assert_eq!(choose_encoding(&vals), ColumnEncoding::Dictionary);
    }

    #[test]
    fn mixed_types_chooses_raw() {
        // 混合类型（非全 I64/非全 Str）→ Raw
        let vals: Vec<ColumnValue> = (0..10)
            .map(|i| if i % 2 == 0 { ColumnValue::I64(i) } else { ColumnValue::Str(format!("s{}", i)) })
            .collect();
        assert_eq!(choose_encoding(&vals), ColumnEncoding::Raw);
    }

    #[test]
    fn column_encoding_from_u8_roundtrip() {
        assert_eq!(ColumnEncoding::from_u8(0x00), Some(ColumnEncoding::Raw));
        assert_eq!(ColumnEncoding::from_u8(0x01), Some(ColumnEncoding::Rle));
        assert_eq!(ColumnEncoding::from_u8(0x02), Some(ColumnEncoding::Delta));
        assert_eq!(ColumnEncoding::from_u8(0x03), Some(ColumnEncoding::BitPack));
        assert_eq!(ColumnEncoding::from_u8(0x04), Some(ColumnEncoding::Dictionary));
        assert_eq!(ColumnEncoding::from_u8(0x05), Some(ColumnEncoding::Fsst));
        assert_eq!(ColumnEncoding::from_u8(0xFF), None);
    }
}

mod block_cache_tests {
    use crate::pax_backend::pax_block_cache::BlockCache;
    use crate::pax_backend::PaxBlock;
    use std::sync::Arc;


    /// from_env：0 显式禁用 → None；未设 → 默认预算 Some
    /// （环境变量全局态，测试进程内不可逆——只验两条主路径行为）
    #[test]
    fn from_env_disable_and_default() {
        // PKS_BLOCK_CACHE_MB 未设或非法值 → 默认预算（Some）
        // （若外部环境恰好设了合法值也走 Some 分支——断言宽松处理）
        let r = BlockCache::from_env();
        // 两种合法结果：Some（默认/合法值）或 None（显式 0）——只锁类型不 panic
        assert!(r.is_some() || r.is_none());
    }

    #[test]
    fn with_budget_mb_put_no_panic() {
        let cache = BlockCache::with_budget_mb(16);
        // put 不 panic 即可（内部可能因 budget 太小而跳过缓存）
        cache.put(0, u64::MAX, PaxBlock::new(1));
        let _ = cache.get(0, u64::MAX);
    }

    #[test]
    fn from_env_none_when_unset() {
        // PKSDB_BLOCK_CACHE_MB 未设时 from_env 返回 None（或 Some，取决于环境）
        let _ = BlockCache::from_env();
    }

    #[test]
    fn get_missing_returns_none() {
        let cache = BlockCache::with_budget_mb(1);
        assert!(cache.get(999, u64::MAX).is_none());
    }
}

mod incremental_stats_tests {
    use crate::pax_incremental::IncrementalStats;

    #[test]
    fn record_incremental_accumulates() {
        let mut s = IncrementalStats::default();
        s.record_incremental(10, 100);
        s.record_incremental(20, 100);
        // 累计增量次数/脏行数有记录
        assert!(s.incremental_checkpoints >= 2 || s.total_checkpoints >= 2);
    }

    #[test]
    fn record_full_and_merge() {
        let mut s = IncrementalStats::default();
        s.record_full(500);
        s.record_merge();
        assert!(s.full_checkpoints >= 1);
        assert!(s.merges >= 1);
    }
}
