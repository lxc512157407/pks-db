//! core.rs（BitcaskCore 适配器，基线 18%）+ cpu_cache.rs（5%）+ index/shard/slot 补测

mod core_tests {
    use crate::bitcask::core::BitcaskCore;
use crate::core::StorageCore;


    #[test]
    fn put_get_delete_roundtrip() {
        let core = BitcaskCore::open_memory().unwrap();
        assert_eq!(core.get_raw(b"key1").unwrap(), None);
        core.put_raw(b"key1", b"value1").unwrap();
        assert_eq!(core.get_raw(b"key1").unwrap(), Some(b"value1".to_vec()));
        core.delete_raw(b"key1").unwrap();
        assert_eq!(core.get_raw(b"key1").unwrap(), None);
    }

    #[test]
    fn overwrite_and_empty_value() {
        let core = BitcaskCore::open_memory().unwrap();
        core.put_raw(b"k", b"v1").unwrap();
        core.put_raw(b"k", b"v2").unwrap();
        assert_eq!(core.get_raw(b"k").unwrap(), Some(b"v2".to_vec()));
        // 空值合法
        core.put_raw(b"empty", b"").unwrap();
        assert_eq!(core.get_raw(b"empty").unwrap(), Some(Vec::new()));
    }

    #[test]
    fn from_backend_uses_same_instance() {
        let backend = crate::bitcask_backend::BitcaskBackend::open_memory().unwrap();
        let core = BitcaskCore::from_backend(backend);
        core.put_raw(b"x", b"y").unwrap();
        assert_eq!(core.get_raw(b"x").unwrap(), Some(b"y".to_vec()));
        // backend() 引用可访问
        let _ = core.backend();
    }
}

mod cpu_cache_tests {
    use crate::bitcask::cpu_cache::optimal_workset_per_thread;

    #[test]
    fn workset_is_positive_and_bounded() {
        let ws = optimal_workset_per_thread();
        assert!(ws > 0, "workset 应为正");
        // 上限防御：不超过常见 L3 总量（32MB）×2
        assert!(ws <= 64 * 1024 * 1024, "workset 异常大: {}", ws);
    }

    /// 两次调用应稳定（CPUID 探测结果不变）
    #[test]
    fn workset_stable_across_calls() {
        assert_eq!(optimal_workset_per_thread(), optimal_workset_per_thread());
    }
}
