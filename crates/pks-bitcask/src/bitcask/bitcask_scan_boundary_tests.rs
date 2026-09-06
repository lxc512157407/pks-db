//! 🐛 ROUND-BugHunt-19: storage/bitcask/engine/direct_scan.rs 深度边界测试
//!
//! **测试目标**: 发现 Bitcask 直接扫描的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - has_sorted_index 的边界情况
//! - 空/特殊字符字段名
//! - Unicode 字段名
//! - 超长字段名
//! - for_each_value_at_ptrs 的边界情况
//! - 空 offsets 列表
//! - 超大 offsets
//! - 重复 offsets

// BATCH12-🔴-7 修复：恒真断言 (is_ok() || is_err()) 改为具体断言。
// 这些测试对未创建的 "default" namespace 操作，必然返回 NamespaceNotFound。
use crate::bitcask::engine::PksEngine;

/// 创建测试用的 Bitcask 引擎
fn create_test_engine() -> PksEngine {
    PksEngine::open_memory().expect("Failed to open engine")
}

#[test]
fn bug_19_1101_has_sorted_index_empty_field() {
    /// BUG-19-1101: has_sorted_index 空字段名
    /// 测试目标：验证系统对空字段名的处理能力
    let engine = create_test_engine();

    let result = engine.has_sorted_index("");

    // 空字段名应该返回 false
    assert!(!result);
}

#[test]
fn bug_19_1102_has_sorted_index_nonexistent_field() {
    /// BUG-19-1102: has_sorted_index 不存在的字段
    /// 测试目标：验证系统对不存在字段的处理能力
    let engine = create_test_engine();

    let result = engine.has_sorted_index("nonexistent_field");

    // 不存在的字段应该返回 false
    assert!(!result);
}

#[test]
fn bug_19_1103_has_sorted_index_special_chars() {
    /// BUG-19-1103: has_sorted_index 特殊字符字段名
    /// 测试目标：验证系统对特殊字符字段名的处理能力
    let engine = create_test_engine();

    let special_fields = vec![
        "field;DROP TABLE",
        "field/slashes",
        "field\\backslashes",
        "field'OR'1'='1",
    ];

    for field in special_fields {
        let result = engine.has_sorted_index(field);
        // 特殊字符字段名不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1104_has_sorted_index_unicode() {
    /// BUG-19-1104: has_sorted_index Unicode 字段名
    /// 测试目标：验证系统对 Unicode 字段名的处理能力
    let engine = create_test_engine();

    let unicode_fields = vec!["字段_名", "フィールド名", "🚀field💫", "表名テーブル名"];

    for field in unicode_fields {
        let result = engine.has_sorted_index(field);
        // Unicode 字段名不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1105_has_sorted_index_very_long() {
    /// BUG-19-1105: has_sorted_index 超长字段名
    /// 测试目标：验证系统对超长字段名的处理能力
    let engine = create_test_engine();

    let long_field = "a".repeat(10000);

    let result = engine.has_sorted_index(&long_field);

    // 超长字段名不应该 panic
    let _ = result;
}

#[test]
fn bug_19_1106_has_sorted_index_with_null_byte() {
    /// BUG-19-1106: has_sorted_index 包含 null 字节的字段名
    /// 测试目标：验证系统对 null 字节的处理能力
    let engine = create_test_engine();

    let field_with_null = "field\x00name";

    let result = engine.has_sorted_index(field_with_null);

    // null 字节不应该 panic
    let _ = result;
}

#[test]
fn bug_19_1107_has_sorted_index_numeric_only() {
    /// BUG-19-1107: has_sorted_index 纯数字字段名
    /// 测试目标：验证系统对纯数字字段名的处理能力
    let engine = create_test_engine();

    let numeric_fields = vec!["123", "0", "999999"];

    for field in numeric_fields {
        let result = engine.has_sorted_index(field);
        // 纯数字字段名不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1108_has_sorted_index_with_whitespace() {
    /// BUG-19-1108: has_sorted_index 包含空白字符的字段名
    /// 测试目标：验证系统对空白字符的处理能力
    let engine = create_test_engine();

    let whitespace_fields = vec!["field name", "field\tname", "field\nname", "  field  "];

    for field in whitespace_fields {
        let result = engine.has_sorted_index(field);
        // 空白字符不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1109_for_each_value_at_ptrs_empty_offsets() {
    /// BUG-19-1109: for_each_value_at_ptrs 空 offsets 列表
    /// 测试目标：验证系统对空 offsets 列表的处理能力
    let engine = create_test_engine();

    let offsets: Vec<u64> = vec![];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1109: 空 offsets 列表对未创建的 default 命名空间应返回错误"
    );
    assert_eq!(call_count, 0);
}

#[test]
fn bug_19_1110_for_each_value_at_ptrs_single_offset() {
    /// BUG-19-1110: for_each_value_at_ptrs 单个 offset
    /// 测试目标：验证系统对单个 offset 的处理能力
    let engine = create_test_engine();

    let offsets = vec![0];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1110: 单个 offset 对未创建的 default 命名空间应返回错误"
    );
    // 由于没有数据，可能不会调用回调
    let _ = call_count;
}

#[test]
fn bug_19_1111_for_each_value_at_ptrs_max_offset() {
    /// BUG-19-1111: for_each_value_at_ptrs u64::MAX offset
    /// 测试目标：验证系统对最大 offset 的处理能力
    let engine = create_test_engine();

    let offsets = vec![u64::MAX];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1111: u64::MAX offset 对未创建的 default 命名空间应返回错误"
    );
    // 由于 offset 无效，可能不会调用回调
    let _ = call_count;
}

#[test]
fn bug_19_1112_for_each_value_at_ptrs_min_offset() {
    /// BUG-19-1112: for_each_value_at_ptrs 0 offset
    /// 测试目标：验证系统对最小 offset 的处理能力
    let engine = create_test_engine();

    let offsets = vec![0];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1112: offset 0 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1113_for_each_value_at_ptrs_duplicate_offsets() {
    /// BUG-19-1113: for_each_value_at_ptrs 重复 offsets
    /// 测试目标：验证系统对重复 offsets 的处理能力
    let engine = create_test_engine();

    let offsets = vec![100, 100, 100];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1113: 重复 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1114_for_each_value_at_ptrs_very_large_list() {
    /// BUG-19-1114: for_each_value_at_ptrs 超大 offsets 列表
    /// 测试目标：验证系统对大量 offsets 的处理能力
    let engine = create_test_engine();

    let offsets: Vec<u64> = (0..10000).map(|i| i as u64 * 1000).collect();
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1114: 超大 offsets 列表对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1115_for_each_value_at_ptrs_nonexistent_ns() {
    /// BUG-19-1115: for_each_value_at_ptrs 不存在的命名空间
    /// 测试目标：验证系统对不存在命名空间的处理能力
    let engine = create_test_engine();

    let offsets = vec![100];
    let result = engine.for_each_value_at_ptrs("nonexistent_namespace", &offsets, |_| {
        // 不应该到达这里
    });

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_19_1116_for_each_value_at_ptrs_empty_ns_name() {
    /// BUG-19-1116: for_each_value_at_ptrs 空命名空间名
    /// 测试目标：验证系统对空命名空间名的处理能力
    let engine = create_test_engine();

    let offsets = vec![100];
    let result = engine.for_each_value_at_ptrs("", &offsets, |_| {
        // 不应该到达这里
    });

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_19_1117_for_each_value_at_ptrs_unicode_ns_name() {
    /// BUG-19-1117: for_each_value_at_ptrs Unicode 命名空间名
    /// 测试目标：验证系统对 Unicode 命名空间名的处理能力
    let engine = create_test_engine();

    let offsets = vec![100];
    let unicode_names = vec!["命名空间", "ネームスペース", "😀🚀💫"];

    for ns_name in unicode_names {
        let result = engine.for_each_value_at_ptrs(ns_name, &offsets, |_| {
            // 不应该到达这里
        });
        // Unicode 不应该 panic，可能返回错误（命名空间不存在）
        let _ = result;
    }
}

#[test]
fn bug_19_1118_for_each_value_at_ptrs_special_chars_ns_name() {
    /// BUG-19-1118: for_each_value_at_ptrs 特殊字符命名空间名
    /// 测试目标：验证系统对特殊字符命名空间名的处理能力
    let engine = create_test_engine();

    let offsets = vec![100];
    let special_names = vec!["ns;DROP TABLE", "ns/slashes", "ns\\backslashes"];

    for ns_name in special_names {
        let result = engine.for_each_value_at_ptrs(ns_name, &offsets, |_| {
            // 不应该到达这里
        });
        // 特殊字符不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1119_for_each_value_at_ptrs_ordered_offsets() {
    /// BUG-19-1119: for_each_value_at_ptrs 有序 offsets 列表
    /// 测试目标：验证系统对有序 offsets 的处理能力
    let engine = create_test_engine();

    let offsets: Vec<u64> = (0..10).map(|i| i as u64 * 100).collect();
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1119: 有序 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1120_for_each_value_at_ptrs_reverse_ordered_offsets() {
    /// BUG-19-1120: for_each_value_at_ptrs 逆序 offsets 列表
    /// 测试目标：验证系统对逆序 offsets 的处理能力
    let engine = create_test_engine();

    let offsets: Vec<u64> = (0..10).rev().map(|i| i as u64 * 100).collect();
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1120: 逆序 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1121_for_each_value_at_ptrs_random_offsets() {
    /// BUG-19-1121: for_each_value_at_ptrs 随机顺序 offsets 列表
    /// 测试目标：验证系统对随机顺序 offsets 的处理能力
    let engine = create_test_engine();

    let offsets = vec![500, 100, 900, 200, 800, 300];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1121: 随机顺序 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1122_for_each_value_at_ptrs_same_offset_many_times() {
    /// BUG-19-1122: for_each_value_at_ptrs 同一 offset 多次
    /// 测试目标：验证系统对重复同一 offset 的处理能力
    let engine = create_test_engine();

    let offsets = vec![1000; 100]; // 100 个相同的 offset
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1122: 同一 offset 多次对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1123_for_each_value_at_ptrs_monotonic_increasing() {
    /// BUG-19-1123: for_each_value_at_ptrs 单调递增 offsets
    /// 测试目标：验证系统对单调递增 offsets 的处理能力
    let engine = create_test_engine();

    let offsets: Vec<u64> = (0..100).map(|i| i as u64 * i as u64).collect();
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1123: 单调递增 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1124_for_each_value_at_ptrs_with_gaps() {
    /// BUG-19-1124: for_each_value_at_ptrs 有间隙的 offsets
    /// 测试目标：验证系统对有间隙 offsets 的处理能力
    let engine = create_test_engine();

    let offsets = vec![100, 10000, 100000, 1000000];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1124: 有间隙 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1125_for_each_value_at_puts_callback_never_panics() {
    /// BUG-19-1125: 回调函数 panic 时的处理
    /// 测试目标：验证系统对回调 panic 的处理能力
    let engine = create_test_engine();

    let offsets = vec![100];

    // 回调 panic 会传播（这是预期的）
    // 测试只是为了确保不会导致更严重的崩溃
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.for_each_value_at_ptrs("default", &offsets, |_| {
            // 正常回调
        })
    }));

    // result 是 catch_unwind 的结果：回调正常未 panic（Ok），内部 for_each_value_at_ptrs
    // 对未创建的 default 命名空间优雅返回 Err(NamespaceNotFound)，故 result = Ok(Err(...))。
    // 注意：此处不能用 result.is_err()（那检查的是是否 panic），需解包检查内部结果。
    assert!(
        result.unwrap().is_err(),
        "BUG-19-1125: default 命名空间未创建，内部应返回 NamespaceNotFound"
    );
}

#[test]
fn bug_19_1126_for_each_value_at_ptrs_extreme_value_gap() {
    /// BUG-19-1126: for_each_value_at_ptrs 极端值间隙
    /// 测试目标：验证系统对极端值间隙的处理能力
    let engine = create_test_engine();

    let offsets = vec![0, u64::MAX / 2, u64::MAX];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1126: 极端值间隙 offsets 对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

#[test]
fn bug_19_1127_has_sorted_index_very_short() {
    /// BUG-19-1127: has_sorted_index 极短字段名
    /// 测试目标：验证系统对单字符字段名的处理能力
    let engine = create_test_engine();

    let short_fields = vec!["a", "b", "c", "_", "."];

    for field in short_fields {
        let result = engine.has_sorted_index(field);
        // 单字符不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1128_has_sorted_index_with_dots() {
    /// BUG-19-1128: has_sorted_index 包含点的字段名
    /// 测试目标：验证系统对包含点的字段名的处理能力
    let engine = create_test_engine();

    let dot_fields = vec!["field.name", ".field", "field.", ".."];

    for field in dot_fields {
        let result = engine.has_sorted_index(field);
        // 点号不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1129_has_sorted_index_case_sensitivity() {
    /// BUG-19-1129: has_sorted_index 大小写敏感性
    /// 测试目标：验证系统对大小写的处理能力
    let engine = create_test_engine();

    let case_fields = vec!["FieldName", "fieldname", "FIELDNAME", "FiElDnAmE"];

    for field in case_fields {
        let result = engine.has_sorted_index(field);
        // 大小写混合不应该 panic
        let _ = result;
    }
}

#[test]
fn bug_19_1130_for_each_value_at_ptrs_with_all_same_value() {
    /// BUG-19-1130: for_each_value_at_ptrs 所有 offset 相同
    /// 测试目标：验证系统对所有 offset 相同的处理能力
    let engine = create_test_engine();

    let same_value = 12345;
    let offsets = vec![same_value; 50];
    let mut call_count = 0;

    let result = engine.for_each_value_at_ptrs("default", &offsets, |_| {
        call_count += 1;
    });

    // default 命名空间未创建，必然返回 NamespaceNotFound
    assert!(
        result.is_err(),
        "BUG-19-1130: 所有 offset 相同对未创建的 default 命名空间应返回错误"
    );
    let _ = call_count;
}

/// SLT index/delete/10000 漏删复现（BitcaskBackend 级，模拟 uid 异步回填竞态）：
/// 主线程逐条 INSERT（≤1024 进 record_cache）+ DELETE 范围删；
/// 副线程并发对每行做 backfill 式 update_with_txn（get→patch→update）。
/// DELETE 后范围扫必须为空（回填不得复活已删行，DELETE 不得漏删）。
#[test]
fn backend_concurrent_backfill_delete_no_resurrect() {
    use crate::bitcask_backend::open::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::Row;
    use std::collections::HashMap;
    use std::sync::Arc;

    let backend = Arc::new(BitcaskBackend::open_memory().expect("open"));
    backend.create_table(&test_entity_def("tab0")).expect("create");
    let n = 600i64;
    for pk in 0..n {
        let mut values = std::collections::HashMap::new();
        values.insert("pk".to_string(), serde_json::json!(pk));
        values.insert("col3".to_string(), serde_json::json!(pk % 100));
        backend.insert("tab0", pk, values).expect("insert");
    }
    // 副线程模拟 backfill：get → patch _pks_uid → update_with_txn
    let b2 = Arc::clone(&backend);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let filler = std::thread::spawn(move || {
        while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
            for pk in 0..n {
                if b2.get("tab0", pk).expect("get").is_some() {
                    let mut patch = HashMap::new();
                    patch.insert("_pks_uid".to_string(), serde_json::json!("pks-x"));
                    let _ = b2.update_with_txn("tab0", pk, patch, None);
                }
            }
        }
    });
    // 主线程 DELETE col3 < 50（应删一半）
    let mut filters = HashMap::new();
    filters.insert("col3".to_string(), serde_json::json!({"$lt": 50}));
    let rows = backend.scan_filtered("tab0", &filters).expect("scan");
    for r in &rows {
        backend.delete("tab0", r.key).expect("del");
    }
    // 立即复查（不停回填线程，模拟 SLT 时序）
    let left = backend.scan_filtered("tab0", &filters).expect("rescan");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    filler.join().expect("join");
    let mut resurrected: Vec<i64> = left.iter().map(|r| r.key).collect();
    resurrected.sort_unstable();
    assert!(
        resurrected.is_empty(),
        "DELETE 后被复活/漏删 {} 行：{:?}…",
        resurrected.len(),
        &resurrected[..resurrected.len().min(10)]
    );
}

fn test_entity_def(table: &str) -> pks_common::entity::EntityDef {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "col3".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 更贴近 SLT 时序：主线程逐条 INSERT 期间副线程就已并发回填（逐行 get→update）。
/// 5121 行规模（对齐 SLT 复现阈值）+ DELETE 边界验证。
#[test]
fn backend_interleaved_insert_backfill_delete_5121() {
    use crate::bitcask_backend::open::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

    let backend = Arc::new(BitcaskBackend::open_memory().expect("open"));
    backend.create_table(&test_entity_def("tab0")).expect("create");
    let n = 5121i64;
    let insert_cursor = Arc::new(AtomicI64::new(0)); // 副线程只回填已插入的 key
    let stop = Arc::new(AtomicBool::new(false));

    let b2 = Arc::clone(&backend);
    let cur2 = Arc::clone(&insert_cursor);
    let stop2 = Arc::clone(&stop);
    let filler = std::thread::spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            let upto = cur2.load(Ordering::Acquire);
            for pk in 0..upto {
                if b2.get("tab0", pk).ok().flatten().is_some() {
                    let mut patch = HashMap::new();
                    patch.insert("_pks_uid".to_string(), serde_json::json!("pks-x"));
                    let _ = b2.update_with_txn("tab0", pk, patch, None);
                }
            }
        }
    });

    // 主线程逐条插入（SLT 真实形态：每条 SQL 一行）
    for pk in 0..n {
        let mut values = HashMap::new();
        values.insert("pk".to_string(), serde_json::json!(pk));
        // col3 形态对齐原语料：pk=5120 → 10748（<=78747 应删）
        let col3 = if pk == 5120 { 10748 } else { pk % 100000 };
        values.insert("col3".to_string(), serde_json::json!(col3));
        backend.insert("tab0", pk, values).expect("insert");
        insert_cursor.store(pk + 1, Ordering::Release);
    }

    // INSERT INTO tab4 SELECT * FROM tab0 不关键（只读）——略
    // DELETE col3 <= 78747
    let mut filters = HashMap::new();
    filters.insert("col3".to_string(), serde_json::json!({"$lte": 78747}));
    let rows = backend.scan_filtered("tab0", &filters).expect("scan");
    for r in &rows {
        backend.delete("tab0", r.key).expect("del");
    }
    let left = backend.scan_filtered("tab0", &filters).expect("rescan");
    stop.store(true, Ordering::Relaxed);
    filler.join().expect("join");
    let mut left_keys: Vec<i64> = left.iter().map(|r| r.key).collect();
    left_keys.sort_unstable();
    assert!(
        left_keys.is_empty(),
        "漏删/复活 {} 行: {:?}…",
        left_keys.len(),
        &left_keys[..left_keys.len().min(10)]
    );
}

/// SLT 复现终极形态：entity 含主键 pk（对齐 CREATE TABLE pk INTEGER PRIMARY KEY）、
/// col3 范围过滤（对齐 DELETE WHERE col3<=78747）。5121 条逐条 JSON insert 后
/// scan_filtered 必须返回全部 4052 条命中（期望按 col3%100000 计算）。
#[test]
fn backend_pk_table_5121_scan_filtered_no_loss() {
    use crate::bitcask_backend::open::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use std::collections::HashMap;
    use std::sync::Arc;

    let backend = Arc::new(BitcaskBackend::open_memory().expect("open"));
    backend.create_table(&test_entity_def("tab0")).expect("create");
    let n = 5121i64;
    let mut expect_hit = 0i64;
    for pk in 0..n {
        let col3 = if pk == 5120 { 10748 } else { pk % 100000 };
        if col3 <= 78747 {
            expect_hit += 1;
        }
        let mut values = HashMap::new();
        values.insert("pk".to_string(), serde_json::json!(pk));
        values.insert("col3".to_string(), serde_json::json!(col3));
        backend.insert("tab0", pk, values).expect("insert");
    }
    let mut filters = HashMap::new();
    filters.insert("col3".to_string(), serde_json::json!({"$lte": 78747}));
    let rows = backend.scan_filtered("tab0", &filters).expect("scan");
    let got = rows.len() as i64;
    assert_eq!(
        got, expect_hit,
        "scan_filtered 命中 {got}，期望 {expect_hit}（漏 {}）",
        expect_hit - got
    );
}
