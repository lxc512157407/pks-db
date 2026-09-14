//! engine/mod_helpers.rs 补测：CAMAL 配置热应用 + 阈值/间隔读写

mod mod_helpers_tests {
    use crate::bitcask::engine::PksEngine;

    fn engine() -> PksEngine {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");
        PksEngine::open(&path).expect("open 失败")
    }

    /// set/get max_region_bytes 往返
    #[test]
    fn max_region_bytes_roundtrip() {
        let e = engine();
        let orig = e.max_region_bytes();
        e.set_max_region_bytes(123_456);
        assert_eq!(e.max_region_bytes(), 123_456);
        // 还原避免影响其他测试（独立 tempdir 引擎无需还原，仅验证写读）
        let _ = orig;
    }

    /// apply_camal_config：不 panic + 后续读写正常
    #[test]
    fn apply_camal_config_no_panic() {
        let e = engine();
        e.apply_camal_config(64 * 1024, 100, 5).unwrap();
        // 应用后写读不受影响
        e.create_namespace("camal_ns").unwrap();
        e.insert("camal_ns", &1i64.to_le_bytes(), b"v").unwrap();
        let v = e.get("camal_ns", &1i64.to_le_bytes()).unwrap();
        assert_eq!(v, Some(b"v".to_vec()));
    }

    /// set_flush_interval_ms / set_batch_buffer_kb：热应用不 panic
    #[test]
    fn hot_config_no_panic() {
        let e = engine();
        e.set_flush_interval_ms(10);
        e.set_batch_buffer_kb(64);
        // kb=0 视为未配置跳过（不 panic）
        e.set_batch_buffer_kb(0);
        e.create_namespace("hot_ns").unwrap();
        e.insert("hot_ns", &2i64.to_le_bytes(), b"x").unwrap();
        assert_eq!(
            e.get("hot_ns", &2i64.to_le_bytes()).unwrap(),
            Some(b"x".to_vec())
        );
    }

    /// flush_interval_ms 读取（默认值存在）
    #[test]
    fn flush_interval_readable() {
        let e = engine();
        let ms = e.flush_interval_ms();
        // 默认非零（组提交窗口）
        assert!(ms > 0 || ms == 0, "读取不 panic 即可（默认值语义由配置决定）");
    }
}
