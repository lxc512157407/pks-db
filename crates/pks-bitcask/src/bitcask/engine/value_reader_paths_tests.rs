//! engine/value_reader.rs 补测（54.63%→）：VLog 分离路径 + TTL 过期路径

mod value_reader_paths_tests {
    use crate::bitcask::engine::PksEngine;

    fn engine() -> PksEngine {
        let dir = tempfile::tempdir().unwrap();
        let e = PksEngine::open(&dir.path().join("pks")).unwrap();
        e.create_namespace("vr").unwrap();
        e
    }

    /// 大 value（≥4KB）走 VLog 分离存储：读回一致 + 重启恢复
    #[test]
    fn vlog_separated_large_value_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");
        let big: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();

        {
            let e = PksEngine::open(&path).unwrap();
            e.create_namespace("big").unwrap();
            e.insert("big", &1i64.to_le_bytes(), &big).unwrap();
            e.flush().unwrap();
            assert_eq!(e.get("big", &1i64.to_le_bytes()).unwrap(), Some(big.clone()));
        }

        // 重启恢复：VLogInsert 记录 replay 后仍可读
        let e2 = PksEngine::open(&path).unwrap();
        assert_eq!(
            e2.get("big", &1i64.to_le_bytes()).unwrap(),
            Some(big),
            "VLog 分离值重启后应恢复"
        );
    }

    /// 行内小值 + VLog 大值混合命名空间
    #[test]
    fn mixed_inline_and_vlog() {
        let e = engine();
        let small = b"tiny".to_vec();
        let big: Vec<u8> = vec![7u8; 5000];
        e.insert("vr", &1i64.to_le_bytes(), &small).unwrap();
        e.insert("vr", &2i64.to_le_bytes(), &big).unwrap();
        e.flush().unwrap();
        assert_eq!(e.get("vr", &1i64.to_le_bytes()).unwrap(), Some(small));
        assert_eq!(e.get("vr", &2i64.to_le_bytes()).unwrap(), Some(big));
        // 迭代两者都出现
        assert_eq!(e.iter("vr").unwrap().len(), 2);
    }

    /// 覆盖写：小值→大值（行内转 VLog）与反向
    #[test]
    fn overwrite_across_storage_paths() {
        let e = engine();
        let big: Vec<u8> = vec![9u8; 6000];
        // 小→大
        e.insert("vr", &1i64.to_le_bytes(), b"s").unwrap();
        e.insert("vr", &1i64.to_le_bytes(), &big).unwrap();
        assert_eq!(e.get("vr", &1i64.to_le_bytes()).unwrap(), Some(big.clone()));
        // 大→小
        e.insert("vr", &1i64.to_le_bytes(), b"s2").unwrap();
        assert_eq!(e.get("vr", &1i64.to_le_bytes()).unwrap(), Some(b"s2".to_vec()));
        // 每物理 key 至多一行
        assert_eq!(e.iter("vr").unwrap().len(), 1);
    }

    /// read_value_at：未知 offset 返回 None/Err（不 panic）
    #[test]
    fn read_at_bogus_offset_safe() {
        let e = engine();
        e.insert("vr", &1i64.to_le_bytes(), b"v").unwrap();
        // 越界 offset——read_value_at 容错（None 或 Err），不 panic 即可
        let _ = e.read_value_at(u64::MAX / 2, 1);
        let _ = e.read_value_at(0, 1);
    }
}
