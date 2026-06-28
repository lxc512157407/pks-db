//! range_scan 专项覆盖率驱动集成测试
//!
//! 覆盖目标：`src/storage/bitcask_backend/scan/range_scan.rs`
//!   - `scan_range_impl(table, start: i64, end: i64)` —— 公开入口 `StorageBackend::scan_range`
//!   - `find_range_sorted_impl(field, low: f64, high: f64)` —— 公开入口 `StorageBackend::find_range_sorted`
//!   - `count_impl(table)` —— 公开入口 `StorageBackend::count`
//!   - `list_tables_impl()` —— 公开入口 `StorageBackend::list_tables`
//!   - `clear_table_impl(table)` —— `#[allow(dead_code)]` 死代码，无 public API 暴露，
//!     经铁律 10 调查确认为真正死代码（无任何调用点），本测试不刻意暴露它。
//!
//! 维度：4 个公开入口 × 正常路径 + 边界值（空表/单表/多表/i64 极值）+ 默认未训练索引返回空 +
//! scan_range 半开区间 [start, end) + 负数 key + 排序后返回。
//! 对标铁律 1（二进制优先，i64 key 直接转 LE bytes）+ 铁律 16/17。

use std::collections::HashMap;

use pks_db::entity::EntityDef;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;

// ════════════════════════════════════════════════════════════════
// 公共 fixture
// ════════════════════════════════════════════════════════════════

fn make_backend_with_table(table: &str) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    backend
        .create_table(&EntityDef {
            table_name: table.into(),
            ..Default::default()
        })
        .expect("create_table 失败");
    backend
}

fn insert_items(backend: &BitcaskBackend, table: &str, keys: &[i64]) {
    for &key in keys {
        backend
            .insert(
                table,
                key,
                HashMap::from([("value".into(), json!(key))]),
            )
            .expect("insert 失败");
    }
}

// ════════════════════════════════════════════════════════════════
// count_impl —— 公开入口 count()
// ════════════════════════════════════════════════════════════════

/// count 对空表应返回 0
#[test]
fn count_returns_zero_for_empty_table() {
    let backend = make_backend_with_table("items");

    let n = backend.count("items").expect("count 失败");

    assert_eq!(n, 0, "空表 count 应为 0");
}

/// count 对已插入 N 行的表应返回 N
#[test]
fn count_returns_exact_inserted_rows() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[1, 2, 3, 4, 5]);

    let n = backend.count("items").expect("count 失败");

    assert_eq!(n, 5, "已插入 5 行 count 应为 5");
}

/// count 对删除后的表应反映剩余行数
#[test]
fn count_reflects_deletions() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[1, 2, 3, 4, 5]);
    backend.delete("items", 3).expect("delete 失败");

    let n = backend.count("items").expect("count 失败");

    assert_eq!(n, 4, "删除 1 行后 count 应为 4");
}

/// count 对不存在的表名应返回错误（iter 引擎应报错）
#[test]
fn count_nonexistent_table_returns_error() {
    let backend = make_backend_with_table("items");

    let result = backend.count("does_not_exist");

    assert!(
        result.is_err(),
        "count 不存在的表必须返回 Err（不应静默返回 0）"
    );
}

// ════════════════════════════════════════════════════════════════
// list_tables_impl —— 公开入口 list_tables()
// ════════════════════════════════════════════════════════════════

/// list_tables 对仅 1 张表的后端应返回该表名
#[test]
fn list_tables_returns_single_created_table() {
    let backend = make_backend_with_table("only_one");

    let tables = backend
        .list_tables()
        .expect("list_tables 失败");

    assert_eq!(tables, vec!["only_one"], "仅创建 1 张表应只返回该表名");
}

/// list_tables 对多张表的后端应返回全部表名（含顺序稳定性无关）
#[test]
fn list_tables_returns_all_created_tables() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    for name in ["alpha", "beta", "gamma"] {
        backend
            .create_table(&EntityDef {
                table_name: name.into(),
                ..Default::default()
            })
            .expect("create_table 失败");
    }

    let mut tables = backend
        .list_tables()
        .expect("list_tables 失败");
    tables.sort();

    assert_eq!(
        tables,
        vec!["alpha", "beta", "gamma"],
        "list_tables 应返回所有已创建表名"
    );
}

/// list_tables 对空后端应返回空 Vec
#[test]
fn list_tables_returns_empty_for_fresh_backend() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

    let tables = backend
        .list_tables()
        .expect("list_tables 失败");

    assert!(
        tables.is_empty(),
        "全新 in-memory 后端 list_tables 应为空，实际: {:?}",
        tables
    );
}

// ════════════════════════════════════════════════════════════════
// find_range_sorted_impl —— 公开入口 find_range_sorted()
// ════════════════════════════════════════════════════════════════

/// find_range_sorted 在未训练学习索引时应返回空 Vec（安全默认行为）
#[test]
fn find_range_sorted_returns_empty_without_trained_index() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[10, 20, 30]);

    let ptrs = backend.find_range_sorted("value", 15.0, 25.0);

    // 默认未训练学习索引：返回空候选集，不 panic
    assert!(
        ptrs.is_empty(),
        "未训练学习索引时 find_range_sorted 应返回空，实际: {:?}",
        ptrs
    );
}

/// find_range_sorted 范围覆盖全部值时也应返回空（无索引）
#[test]
fn find_range_sorted_wide_range_still_empty_without_index() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[-100, 0, 100]);

    let ptrs = backend.find_range_sorted("value", f64::MIN, f64::MAX);

    assert!(
        ptrs.is_empty(),
        "无索引时极宽范围仍应返回空，实际: {:?}",
        ptrs
    );
}

// ════════════════════════════════════════════════════════════════
// scan_range_impl —— 公开入口 scan_range()，补充 scan_range.rs 未覆盖的边界
// ════════════════════════════════════════════════════════════════

/// scan_range 半开区间 [start, end)：start == end 时返回空
#[test]
fn scan_range_empty_interval_returns_nothing() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[1, 2, 3]);

    let rows = backend.scan_range("items", 2, 2).expect("scan_range 失败");

    assert!(
        rows.is_empty(),
        "半开区间 [2,2) 应为空，实际: {:?}",
        rows
    );
}

/// scan_range 起点大于终点时返回空（数学上无效区间）
#[test]
fn scan_range_start_greater_than_end_returns_empty() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[1, 2, 3]);

    let rows = backend.scan_range("items", 10, 1).expect("scan_range 失败");

    assert!(rows.is_empty(), "start > end 应返回空");
}

/// scan_range 覆盖 i64 极值边界：MIN..MAX 排除上界
#[test]
fn scan_range_i64_extremes_returns_all_below_max() {
    // i64::MAX 作为 end 不可能被包含（key < end 严格小于）
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[i64::MIN, -1, 0, 1, i64::MAX - 1]);

    let rows = backend
        .scan_range("items", i64::MIN, i64::MAX)
        .expect("scan_range 失败");

    assert_eq!(rows.len(), 5, "[MIN, MAX) 应返回 MAX-1 及以下全部 5 行");
    // 验证按 key 升序排序（sort_unstable_by_key）
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(
        keys,
        vec![i64::MIN, -1, 0, 1, i64::MAX - 1],
        "应按 key 升序"
    );
}

/// scan_range 对负数 key 区间应正确过滤
#[test]
fn scan_range_negative_keys_properly_filtered() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[-100, -50, -10, 0, 10, 50, 100]);

    let rows = backend
        .scan_range("items", -50, 10)
        .expect("scan_range 失败");
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

    // [-50, 10)：包含 -50, -10, 0（不含 10）
    assert_eq!(keys, vec![-50, -10, 0]);
}

/// scan_range 结果按 key 升序排序（验证 sort_unstable_by_key 路径）
#[test]
fn scan_range_returns_sorted_ascending() {
    let backend = make_backend_with_table("items");
    // 故意乱序插入
    insert_items(&backend, "items", &[5, 1, 9, 3, 7]);

    let rows = backend
        .scan_range("items", i64::MIN, i64::MAX)
        .expect("scan_range 失败");
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

    assert_eq!(keys, vec![1, 3, 5, 7, 9], "结果必须按 key 升序排序");
}

/// scan_range 对仅含 1 行匹配的区间应返回单行
#[test]
fn scan_range_single_match_preserves_value() {
    let backend = make_backend_with_table("items");
    insert_items(&backend, "items", &[10, 20, 30]);

    let rows = backend.scan_range("items", 20, 21).expect("scan_range 失败");

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, 20);
    // 验证字段值被正确反序列化（通过 field_names 找索引，匹配 CompactValue::I64 变体）
    let idx = rows[0]
        .field_names
        .iter()
        .position(|name| name == "value")
        .expect("应有 value 字段");
    match rows[0].values.get(idx) {
        Some(pks_db::storage::pks_backend::CompactValue::I64(v)) => {
            assert_eq!(*v, 20, "字段值应被正确还原为 I64(20)");
        }
        other => panic!("字段值应为 CompactValue::I64(20)，实际: {:?}", other),
    }
}
