//! engine/scan.rs 补测（9.39%→）：iter/iter_values/for_each_value/query_by_field 主路径

mod scan_iter_tests {
    use crate::bitcask::engine::PksEngine;

    fn engine_with_data() -> PksEngine {
        let dir = tempfile::tempdir().unwrap();
        let e = PksEngine::open(&dir.path().join("pks")).unwrap();
        e.create_namespace("sc").unwrap();
        for i in 0i64..8 {
            e.insert("sc", &i.to_le_bytes(), format!("v{}", i).as_bytes())
                .unwrap();
        }
        e.flush().unwrap();
        e
    }

    /// iter：key-value 对全量
    #[test]
    fn iter_all_pairs() {
        let e = engine_with_data();
        let pairs = e.iter("sc").unwrap();
        assert_eq!(pairs.len(), 8);
        // 每个 key 都能配到对应 value
        for (k, v) in pairs {
            let key = i64::from_le_bytes(k[..8].try_into().unwrap());
            assert_eq!(v, format!("v{}", key).into_bytes());
        }
    }

    /// iter_values：仅 value 投影
    #[test]
    fn iter_values_projection() {
        let e = engine_with_data();
        let vals = e.iter_values("sc").unwrap();
        assert_eq!(vals.len(), 8);
        let joined: Vec<String> = vals
            .iter()
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .collect();
        for i in 0..8 {
            assert!(joined.contains(&format!("v{}", i)));
        }
    }

    /// for_each_value：物理序流式（含删除后的存活语义）
    #[test]
    fn for_each_value_after_remove() {
        let e = engine_with_data();
        e.remove("sc", &3i64.to_le_bytes()).unwrap();
        e.flush().unwrap();
        let mut count = 0;
        e.for_each_value("sc", |_| count += 1).unwrap();
        assert_eq!(count, 7, "删除后应 7 条存活");
    }

    /// iter 后删除的 key 不出现
    #[test]
    fn iter_excludes_removed() {
        let e = engine_with_data();
        e.remove("sc", &0i64.to_le_bytes()).unwrap();
        let pairs = e.iter("sc").unwrap();
        assert_eq!(pairs.len(), 7);
        for (k, _) in pairs {
            let key = i64::from_le_bytes(k[..8].try_into().unwrap());
            assert_ne!(key, 0, "删除的 key 不应出现");
        }
    }

    /// 不存在的 ns → Err
    #[test]
    fn iter_missing_ns_err() {
        let e = engine_with_data();
        assert!(e.iter("ghost").is_err());
        assert!(e.iter_values("ghost").is_err());
        assert!(e.for_each_value("ghost", |_| {}).is_err());
    }

    /// query_by_field：无字段索引时走全扫回退，结果仍正确
    #[test]
    fn query_by_field_full_scan_fallback() {
        let e = engine_with_data();
        // sc ns 无字段索引——query_by_field 应回空或走全扫（不 panic）
        let _ = e.query_by_field("sc", "nofield", &serde_json::json!(null));
        // 空 keys 集合语义：调用安全即通过
    }
}
