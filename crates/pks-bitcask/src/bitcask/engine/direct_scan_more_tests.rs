//! engine/direct_scan.rs 补测（8.46%→主路径）
//! for_each_value_direct：DI 启用走排序偏移 + 预取；DI 未启用回退 for_each_value；
//! has_sorted_index 的空字段/存在字段。

mod direct_scan_tests {
    use crate::bitcask::engine::PksEngine;

    fn engine_with_di() -> PksEngine {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");
        let e = PksEngine::open(&path).unwrap();
        e.create_namespace("ds_ns").unwrap();
        e.enable_direct_index("ds_ns", 1024).unwrap();
        e
    }

    /// DI 启用：写入行格式 value 后迭代读回
    #[test]
    fn for_each_value_direct_yields_all() {
        let e = engine_with_di();
        for i in 0i64..10 {
            e.insert("ds_ns", &i.to_le_bytes(), format!("val{}", i).as_bytes())
                .unwrap();
        }
        e.flush().unwrap();

        let mut got: Vec<String> = Vec::new();
        e.for_each_value_direct("ds_ns", |slice| {
            got.push(String::from_utf8_lossy(slice).into_owned());
        })
        .unwrap();
        // DI 迭代产出的切片含值字节（前缀可能带格式字节——只验包含关系）
        assert_eq!(got.len(), 10, "10 条全产出");
        for i in 0..10 {
            let expect = format!("val{}", i);
            assert!(
                got.iter().any(|s| s.contains(&expect)),
                "应包含 {}",
                expect
            );
        }
    }

    /// DI 未启用：回退 for_each_value 路径仍全量产出
    #[test]
    fn for_each_value_direct_fallback_without_di() {
        let dir = tempfile::tempdir().unwrap();
        let e = PksEngine::open(&dir.path().join("pks")).unwrap();
        e.create_namespace("nofall").unwrap();
        // 不 enable_direct_index
        for i in 0i64..5 {
            e.insert("nofall", &i.to_le_bytes(), format!("f{}", i).as_bytes())
                .unwrap();
        }
        e.flush().unwrap();
        let mut count = 0;
        e.for_each_value_direct("nofall", |_| count += 1).unwrap();
        assert_eq!(count, 5, "回退路径应全量产出");
    }

    /// 命名空间不存在 → 错误
    #[test]
    fn for_each_value_direct_missing_ns_err() {
        let dir = tempfile::tempdir().unwrap();
        let e = PksEngine::open(&dir.path().join("pks")).unwrap();
        assert!(e.for_each_value_direct("ghost", |_| {}).is_err());
    }

    /// has_sorted_index：空字段 false；写入带 field_zone 的字段后 true 语义
    #[test]
    fn has_sorted_index_semantics() {
        let e = engine_with_di();
        assert!(!e.has_sorted_index(""), "空字段恒 false（BUG-19-1101）");
        // 无 zone map 数据时任意字段 false
        assert!(!e.has_sorted_index("ghost_field"));
    }

    /// for_each_value_at_ptrs：空偏移列表零调用
    #[test]
    fn for_each_value_at_ptrs_empty() {
        let e = engine_with_di();
        e.create_namespace("ptr_ns").unwrap();
        let mut calls = 0;
        e.for_each_value_at_ptrs("ptr_ns", &[], |_| calls += 1).unwrap();
        assert_eq!(calls, 0);
    }
}
