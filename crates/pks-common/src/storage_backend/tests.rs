mod null_mask_tests {
    use super::super::{ChunkColumn, NullMask};
    use crate::value::CompactValue;
    use std::sync::Arc;

    /// 计数与逐值扫描对拍（plan43 E1a-1 验收：懒计数 == 原始 O(n) 语义）。
    fn naive_count(bits: &[bool]) -> usize {
        bits.iter().filter(|b| **b).count()
    }

    #[test]
    fn null_mask_boundary_patterns() {
        let cases: Vec<Vec<bool>> = vec![
            vec![],
            vec![false],
            vec![true],
            vec![false, true, false],
            vec![true, false, true, false, true],
            vec![false; 1025],
        ];
        for bits in cases {
            let m = NullMask::new(bits.clone());
            assert_eq!(m.null_count(), naive_count(&bits), "bits={bits:?}");
            assert_eq!(m.null_count(), naive_count(&bits));
            assert_eq!(m.len(), bits.len());
        }
    }

    #[test]
    fn null_mask_clone_preserves_count() {
        let m = NullMask::new(vec![false, true, false, true]);
        assert_eq!(m.null_count(), 2);
        let c = m.clone();
        assert_eq!(c.null_count(), 2);
        let m2 = NullMask::new(vec![true, false, false]);
        let c2 = m2.clone();
        assert_eq!(c2.null_count(), 1);
    }

    #[test]
    fn null_mask_extend_invalidates_cache() {
        let mut m = NullMask::new(vec![false, true, false]);
        assert_eq!(m.null_count(), 1);
        m.extend_from_slice(&[true, true]);
        assert_eq!(m.null_count(), 3, "extend 后缓存必须失效重算");
        let mut m2 = NullMask::new(vec![false]);
        m2.extend_from_slice(&[true, false]);
        assert_eq!(m2.null_count(), 1);
    }

    #[test]
    fn chunk_column_owned_and_shared_agree() {
        let bits = vec![false, true, true, false, true];
        let owned = ChunkColumn::I64 {
            values: vec![1, 0, 0, 4, 0],
            nulls: NullMask::new(bits.clone()),
        };
        let shared = ChunkColumn::SharedI64 {
            values: Arc::new(vec![1, 0, 0, 4, 0]),
            nulls: Arc::new(NullMask::new(bits.clone())),
        };
        let expect = naive_count(&bits);
        assert_eq!(owned.null_count(), expect);
        assert_eq!(shared.null_count(), expect);
        let nm = Arc::new(NullMask::new(bits));
        let a = ChunkColumn::SharedF64 {
            values: Arc::new(vec![0.0; 5]),
            nulls: Arc::clone(&nm),
        };
        let b = ChunkColumn::SharedBool {
            values: Arc::new(vec![false; 5]),
            nulls: Arc::clone(&nm),
        };
        assert_eq!(a.null_count(), b.null_count());
        assert_eq!(b.null_count(), expect);
    }

    #[test]
    fn chunk_column_compact_counts_null_units() {
        let col = ChunkColumn::Compact(vec![
            CompactValue::I64(1),
            CompactValue::Null,
            CompactValue::F64(2.0),
            CompactValue::Null,
        ]);
        assert_eq!(col.null_count(), 2);
        let dense = ChunkColumn::Compact(vec![CompactValue::I64(1); 3]);
        assert_eq!(dense.null_count(), 0);
    }

    #[test]
    fn null_mask_concurrent_init() {
        let bits: Vec<bool> = (0..4096).map(|i| i % 3 == 0).collect();
        let expect = naive_count(&bits);
        let m = Arc::new(NullMask::new(bits));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let m = Arc::clone(&m);
            handles.push(std::thread::spawn(move || {
                for _ in 0..100 {
                    assert_eq!(m.null_count(), expect);
                }
            }));
        }
        for h in handles {
            h.join().expect("no panic under concurrent init");
        }
    }
}
