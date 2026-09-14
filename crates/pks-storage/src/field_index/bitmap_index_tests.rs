//! field_index/bitmap.rs + index.rs 补测（均 0%）

mod bitmap_tests {
    use crate::field_index::bitmap::Bitmap;

    #[test]
    fn set_get_count_roundtrip() {
        let mut bm = Bitmap::new();
        assert!(bm.is_empty());
        bm.set(0);
        bm.set(63);
        bm.set(64);
        bm.set(129);
        assert!(bm.get(0));
        assert!(bm.get(63));
        assert!(bm.get(64));
        assert!(bm.get(129));
        assert!(!bm.get(62));
        assert!(!bm.get(128));
        assert_eq!(bm.count(), 4);
        assert!(!bm.is_empty());
        assert_eq!(bm.word_count(), 3); // 0..=129 → 3 个 u64 word
    }

    /// 超容量上限静默拒绝（#33 FIX）
    #[test]
    fn set_beyond_max_is_noop() {
        let mut bm = Bitmap::new();
        bm.set(65_536); // 越界
        assert!(bm.is_empty());
        bm.set(65_535); // 恰好最大合法位
        assert!(bm.get(65_535));
    }

    #[test]
    fn and_or_not_logic() {
        let mut a = Bitmap::new();
        let mut b = Bitmap::new();
        a.set(1);
        a.set(2);
        b.set(2);
        b.set(3);

        let and = a.and(&b);
        assert!(and.get(2) && !and.get(1) && !and.get(3), "交集应仅含 2");

        let or = a.or(&b);
        assert!(or.get(1) && or.get(2) && or.get(3), "并集含 1,2,3");

        // not 在 max_bits=4 范围内取反 a：{1,2} → {0,3}
        let not_a = a.not(4);
        assert!(not_a.get(0) && not_a.get(3) && !not_a.get(1) && !not_a.get(2));
    }

    #[test]
    fn iter_set_returns_positions() {
        let mut bm = Bitmap::new();
        bm.set(5);
        bm.set(70);
        bm.set(130);
        let positions: Vec<u32> = bm.iter_set().collect();
        assert_eq!(positions, vec![5, 70, 130]);
    }
}

mod field_index_tests {
    use crate::field_index::index::FieldIndex;

    #[test]
    fn add_record_and_get_eq() {
        let mut idx = FieldIndex::new(1);
        idx.add_record("city", "beijing", 0);
        idx.add_record("city", "beijing", 2);
        idx.add_record("city", "shanghai", 1);

        let hits = idx.get_eq("city", "beijing").expect("应有 beijing 位图");
        assert!(hits.get(0) && hits.get(2) && !hits.get(1));
        assert!(idx.get_eq("city", "guangzhou").is_none());
    }

    /// 空字段名拒绝（BATCH10-🟠-3）
    #[test]
    fn empty_field_name_rejected() {
        let mut idx = FieldIndex::new(2);
        idx.add_record("", "v", 0);
        assert!(idx.get_eq("", "v").is_none(), "空字段名不应建索引");
    }

    /// region_id 保留
    #[test]
    fn region_id_preserved() {
        let idx = FieldIndex::new(42);
        assert_eq!(idx.region_id, 42);
    }
}
