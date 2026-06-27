/// secondary_index/global.rs 覆盖率测试
///
/// 覆盖：GlobalSecondaryIndex 全公开方法 — new/default/
/// is_table_initialized/mark_table_initialized/build_from_records/
/// remove_ptr/remove_region/total_entries/memory_usage
use pks_db::storage::GlobalSecondaryIndex;

// RecordPtr = u64
type RecordPtr = u64;

fn ptr(id: u64) -> RecordPtr {
    id
}

// ─── new / Default ─────────────────────────────────────────────

/// new() 创建空索引，无初始化表
#[test]
fn global_index_new_is_empty() {
    let idx = GlobalSecondaryIndex::new();
    assert_eq!(idx.total_entries(), 0);
    assert!(!idx.is_table_initialized("any"));
}

/// Default 等同于 new()
#[test]
fn global_index_default_equals_new() {
    let a = GlobalSecondaryIndex::new();
    let b = GlobalSecondaryIndex::default();
    assert_eq!(a.total_entries(), b.total_entries());
}

// ─── is_table_initialized / mark_table_initialized ─────────────

/// 未标记的表返回 false
#[test]
fn is_table_initialized_unknown_table_returns_false() {
    let idx = GlobalSecondaryIndex::new();
    assert!(!idx.is_table_initialized("users"));
    assert!(!idx.is_table_initialized(""));
}

/// 标记后返回 true
#[test]
fn mark_table_initialized_then_is_true() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.mark_table_initialized("users");
    assert!(idx.is_table_initialized("users"));
    // 其他表不受影响
    assert!(!idx.is_table_initialized("orders"));
}

/// 多次标记同一表，仍返回 true（幂等）
#[test]
fn mark_table_initialized_idempotent() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.mark_table_initialized("t");
    idx.mark_table_initialized("t");
    assert!(idx.is_table_initialized("t"));
}

/// 标记多表
#[test]
fn mark_multiple_tables() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.mark_table_initialized("a");
    idx.mark_table_initialized("b");
    assert!(idx.is_table_initialized("a"));
    assert!(idx.is_table_initialized("b"));
    assert!(!idx.is_table_initialized("c"));
}

// ─── build_from_records ────────────────────────────────────────

/// 空记录 → 不插入任何条目
#[test]
fn build_from_empty_records_does_nothing() {
    let mut idx = GlobalSecondaryIndex::new();
    let records: Vec<(String, String, Option<f64>, RecordPtr)> = vec![];
    idx.build_from_records(records);
    assert_eq!(idx.total_entries(), 0);
}

/// 等值 + 范围混合记录
#[test]
fn build_from_records_equality_and_range() {
    let mut idx = GlobalSecondaryIndex::new();
    let records = vec![
        ("name".into(), "alice".into(), Some(25.0), ptr(1)),
        ("name".into(), "bob".into(), Some(30.0), ptr(2)),
    ];
    idx.build_from_records(records);
    // 2 equality + 2 range = 4
    assert_eq!(idx.total_entries(), 4);
}

/// 仅等值（无数值字段 → 不建范围索引）
#[test]
fn build_from_records_equality_only() {
    let mut idx = GlobalSecondaryIndex::new();
    let records = vec![
        ("status".into(), "active".into(), None, ptr(10)),
        ("status".into(), "inactive".into(), None, ptr(20)),
    ];
    idx.build_from_records(records);
    // 仅 equality: 2 entries
    assert_eq!(idx.total_entries(), 2);
}

/// 同一 field 多个值
#[test]
fn build_from_records_same_field_multiple_values() {
    let mut idx = GlobalSecondaryIndex::new();
    let records = vec![
        ("tag".into(), "rust".into(), None, ptr(1)),
        ("tag".into(), "rust".into(), None, ptr(2)),
        ("tag".into(), "go".into(), None, ptr(3)),
    ];
    idx.build_from_records(records);
    // 3 equality entries (3 insert calls)
    assert_eq!(idx.total_entries(), 3);
}

/// 多 field 记录
#[test]
fn build_from_records_multiple_fields() {
    let mut idx = GlobalSecondaryIndex::new();
    let records = vec![
        ("name".into(), "x".into(), Some(1.0), ptr(100)),
        ("age".into(), "y".into(), Some(2.0), ptr(200)),
    ];
    idx.build_from_records(records);
    // 2 equality + 2 range = 4
    assert_eq!(idx.total_entries(), 4);
}

// ─── remove_ptr ────────────────────────────────────────────────

/// 删除存在的记录指针
#[test]
fn remove_ptr_removes_entries() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![
        ("f".into(), "a".into(), Some(1.0), ptr(1)),
        ("f".into(), "b".into(), Some(2.0), ptr(2)),
    ]);
    // 2 eq + 2 range = 4
    assert_eq!(idx.total_entries(), 4);
    idx.remove_ptr(ptr(1));
    // 只剩 ptr(2) 的 2 条
    assert_eq!(idx.total_entries(), 2);
    idx.remove_ptr(ptr(2));
    assert_eq!(idx.total_entries(), 0);
}

/// 删除不存在的指针 → 不 panic
#[test]
fn remove_ptr_nonexistent_no_panic() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![
        ("f".into(), "v".into(), Some(1.0), ptr(42)),
    ]);
    idx.remove_ptr(ptr(999)); // no-op
    assert_eq!(idx.total_entries(), 2); // 1 eq + 1 range still there
}

// ─── remove_region ─────────────────────────────────────────────

/// 删除指定 region 的所有条目
#[test]
fn remove_region_clears_entries() {
    let mut idx = GlobalSecondaryIndex::new();
    // RecordPtr 高 16 位是 region_id: (0 << 48) | 100 = region 0, offset 100
    let r0 = 100u64; // region 0, offset 100
    let r1 = (1u64 << 48) | 200;
    idx.build_from_records(vec![
        ("f".into(), "a".into(), Some(1.0), r0),
        ("f".into(), "b".into(), Some(2.0), r1),
    ]);
    idx.remove_region(0);
    // 只剩 region1 的条目 (1 eq + 1 range = 2)
    assert_eq!(idx.total_entries(), 2);
}

/// 删除空 region → 不 panic
#[test]
fn remove_region_empty_no_panic() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.remove_region(0); // no-op
    assert_eq!(idx.total_entries(), 0);
}

// ─── total_entries / memory_usage ──────────────────────────────

/// 空索引 total_entries = 0
#[test]
fn total_entries_empty_returns_zero() {
    let idx = GlobalSecondaryIndex::new();
    assert_eq!(idx.total_entries(), 0);
}

/// 空索引 memory_usage 返回估算值
#[test]
fn memory_usage_empty_returns_zero() {
    let idx = GlobalSecondaryIndex::new();
    assert_eq!(idx.memory_usage(), 0);
}

/// memory_usage 与 total_entries 成比例
#[test]
fn memory_usage_proportional_to_entries() {
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![
        ("f".into(), "v".into(), Some(1.0), ptr(1)),
    ]);
    let entries = idx.total_entries();
    let mem = idx.memory_usage();
    // memory_usage = total_entries * (8 + 32)
    assert_eq!(mem, entries * 40);
}
