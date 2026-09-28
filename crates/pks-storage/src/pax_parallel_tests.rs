//! pax_parallel.rs 补测（基线 18%）：并行/单线程路径等价 + 阈值行为 + 探针

mod pax_parallel_tests {
    use crate::pax_parallel::{
        adaptive_threshold, available_parallelism, parallel_scan_blocks,
        parallel_scan_filtered_blocks,
    };
    use pks_common::value::Row;
    use std::sync::Arc;

    fn row(key: i64) -> Row {
        Row {
            key,
            field_names: Arc::new(vec!["id".into()]),
            values: vec![pks_common::value::CompactValue::I64(key)].into(),
         system_values: std::collections::HashMap::new()}
    }

    /// 单线程路径（<4 块）：结果完整
    #[test]
    fn few_blocks_single_thread() {
        let out = parallel_scan_blocks(3, |i| vec![row(i as i64)]);
        assert_eq!(out.len(), 3);
    }

    /// 并行路径（≥4 块）：结果完整（key 集合一致——rayon 无序，比对集合）
    #[test]
    fn many_blocks_parallel_complete() {
        let out = parallel_scan_blocks(16, |i| vec![row(i as i64); 10]);
        assert_eq!(out.len(), 160, "并行结果条数应完整");
        let keys: std::collections::HashSet<i64> = out.iter().map(|r| r.key).collect();
        assert_eq!(keys.len(), 16, "16 个块的 key 各异");
    }

    /// 零块：空结果（单线程分支边界）
    #[test]
    fn zero_blocks() {
        let out = parallel_scan_blocks(0, |_| vec![]);
        assert!(out.is_empty());
    }

    /// 过滤扫描：候选索引子集扫描
    #[test]
    fn filtered_candidates() {
        let out = parallel_scan_filtered_blocks(&[2, 5, 9], |i| vec![row(i as i64)]);
        assert_eq!(out.len(), 3);
        let keys: Vec<i64> = out.iter().map(|r| r.key).collect();
        assert!(keys.contains(&2) && keys.contains(&5) && keys.contains(&9));
    }

    /// 空候选：零工作
    #[test]
    fn empty_candidates() {
        let out = parallel_scan_filtered_blocks(&[], |_| vec![row(1)]);
        assert!(out.is_empty());
    }

    /// 探针：available_parallelism ≥ 1；adaptive_threshold 分档语义
    /// （1-2 核 = usize::MAX 禁并行 / 3-4 核 = 4 / 8+ 核 = 2）
    #[test]
    fn probes_sane() {
        let cores = available_parallelism();
        assert!(cores >= 1);
        let t = adaptive_threshold();
        match cores {
            0..=2 => assert_eq!(t, usize::MAX, "1-2 核应禁并行"),
            3..=4 => assert_eq!(t, 4),
            _ => assert_eq!(t, 2),
        }
    }
}
