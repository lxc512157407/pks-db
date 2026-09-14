//! alt_index/manager.rs + index/types.rs 补测

mod alt_manager_tests {
    use crate::alt_index::index::{AltIndexConfig, AltIndexStats};
    use crate::alt_index::manager::AltIndexManager;

    #[test]
    fn get_or_create_idempotent() {
        let mut m = AltIndexManager::new();
        {
            let ix = m.get_or_create("t1", AltIndexConfig::default());
            assert_eq!(ix.len(), 0);
        }
        // 再次获取同名 → 同一索引（非重复建）
        {
            let ix = m.get_or_create("t1", AltIndexConfig::default());
            ix.insert(1, 10);
        }
        assert!(m.get("t1").is_some());
        assert_eq!(m.get("t1").unwrap().len(), 1, "两次 get_or_create 应同一实例");
    }

    #[test]
    fn get_missing_none_and_list() {
        let mut m = AltIndexManager::new();
        assert!(m.get("ghost").is_none());
        assert!(m.list().is_empty());
        m.get_or_create("a", AltIndexConfig::default());
        m.get_or_create("b", AltIndexConfig::default());
        let mut names = m.list().to_vec();
        names.sort();
        assert_eq!(names, vec!["a", "b"]);
    }

    #[test]
    fn get_mut_write_path() {
        let mut m = AltIndexManager::new();
        m.get_or_create("t", AltIndexConfig::default());
        if let Some(ix) = m.get_mut("t") {
            ix.insert(5, 55);
        } else {
            panic!("get_mut 应返回 Some");
        }
        assert_eq!(m.get("t").unwrap().len(), 1);
    }

    /// Config Default：max_error=8、art 回退开
    #[test]
    fn config_default_values() {
        let c = AltIndexConfig::default();
        assert_eq!(c.max_error, 8);
        assert!(c.use_art_fallback);
        // serde 往返
        let json = serde_json::to_string(&c).unwrap();
        let back: AltIndexConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.max_error, 8);
    }

    /// Stats serde + Debug
    #[test]
    fn stats_serde_debug() {
        let s = AltIndexStats {
            num_segments: 3,
            num_keys: 100,
            learned_hits: 80,
            art_hits: 20,
            learned_ratio: 0.8,
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("num_segments"));
        let back: AltIndexStats = serde_json::from_str(&json).unwrap();
        assert_eq!(back.num_keys, 100);
        assert!(format!("{:?}", s).contains("AltIndexStats"));
    }
}
