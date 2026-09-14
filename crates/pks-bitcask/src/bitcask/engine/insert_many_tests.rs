//! engine/insert.rs 补测（22.37%→）：批量写 + 覆盖语义 + DI 刷新

mod insert_many_tests {
    use crate::bitcask::engine::PksEngine;

    fn engine() -> PksEngine {
        let dir = tempfile::tempdir().unwrap();
        let e = PksEngine::open(&dir.path().join("pks")).unwrap();
        e.create_namespace("im").unwrap();
        e.enable_direct_index("im", 1024).unwrap();
        e
    }

    /// 批量插入：全部可见
    #[test]
    fn insert_many_all_visible() {
        let e = engine();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0i64..20)
            .map(|i| (i.to_le_bytes().to_vec(), format!("b{}", i).into_bytes()))
            .collect();
        let offsets = e.insert_many("im", &pairs).unwrap();
        assert_eq!(offsets.len(), 20);
        e.flush().unwrap();
        for i in 0..20i64 {
            assert_eq!(
                e.get("im", &i.to_le_bytes()).unwrap(),
                Some(format!("b{}", i).into_bytes())
            );
        }
    }

    /// 空批次：零 offset 零副作用
    #[test]
    fn insert_many_empty() {
        let e = engine();
        let out = e.insert_many("im", &[]).unwrap();
        assert!(out.is_empty());
        assert!(e.iter("im").unwrap().is_empty());
    }

    /// 批量内覆盖同 key：后写胜出
    #[test]
    fn insert_many_duplicate_key_lww() {
        let e = engine();
        let pairs = vec![
            (1i64.to_le_bytes().to_vec(), b"first".to_vec()),
            (1i64.to_le_bytes().to_vec(), b"second".to_vec()),
        ];
        e.insert_many("im", &pairs).unwrap();
        assert_eq!(
            e.get("im", &1i64.to_le_bytes()).unwrap(),
            Some(b"second".to_vec()),
            "批内重复 key 应取后值"
        );
        // 每物理 key 至多一行
        assert_eq!(e.iter("im").unwrap().len(), 1);
    }

    /// 批量插入与单条插入交错：一致性
    #[test]
    fn mixed_single_and_batch() {
        let e = engine();
        e.insert("im", &100i64.to_le_bytes(), b"solo").unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0i64..5)
            .map(|i| (i.to_le_bytes().to_vec(), format!("m{}", i).into_bytes()))
            .collect();
        e.insert_many("im", &pairs).unwrap();
        assert_eq!(
            e.get("im", &100i64.to_le_bytes()).unwrap(),
            Some(b"solo".to_vec())
        );
        assert_eq!(e.get("im", &3i64.to_le_bytes()).unwrap(), Some(b"m3".to_vec()));
        assert_eq!(e.iter("im").unwrap().len(), 6);
    }

    /// 不存在 ns → Err 且无副作用
    #[test]
    fn insert_many_missing_ns() {
        let e = engine();
        let pairs = vec![(1i64.to_le_bytes().to_vec(), b"x".to_vec())];
        assert!(e.insert_many("ghost", &pairs).is_err());
    }

    /// build_secondary_indexes：无字段索引 ns 调用安全
    #[test]
    fn build_secondary_indexes_safe() {
        let e = engine();
        for i in 0..3i64 {
            e.insert("im", &i.to_le_bytes(), format!("v{}", i).as_bytes())
                .unwrap();
        }
        e.flush().unwrap();
        let _ = e.build_secondary_indexes("im");
    }
}
