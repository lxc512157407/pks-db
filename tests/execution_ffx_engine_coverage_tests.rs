//! ffx_engine.rs 专项覆盖率测试
//!
//! 覆盖目标：Predicate 枚举（10 变体）、Bitmap（14 方法）、
//! batch_evaluate / batch_evaluate_hashmap（含 A-82-5 字段缺失修复、Object filter 跳过）。
//!
//! 与 execution_ffx_tests.rs 互补：后者仅覆盖 and/or 不同长度场景。

use std::collections::HashMap;

use pks_db::execution::ffx_engine::{batch_evaluate, batch_evaluate_hashmap};
use pks_db::execution::{Bitmap, Predicate};
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::pks_backend::Row;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// 测试辅助：构造 Row（绕过 smallvec 直接依赖）
// ---------------------------------------------------------------------------

/// 用 from_hashmap 构造 Row，避免测试 crate 直接依赖 smallvec。
fn make_row(key: i64, pairs: Vec<(&str, Value)>) -> Row {
    let mut map = HashMap::new();
    let mut field_names = Vec::new();
    for (f, v) in pairs {
        map.insert(f.to_string(), v);
        field_names.push(f.to_string());
    }
    Row::from_hashmap(key, map, &field_names)
}

// ===========================================================================
// Predicate 枚举：10 变体构造 + Clone + Debug
// ===========================================================================

/// 验证 Predicate 全部 10 个变体可正常构造、Clone、Debug 格式化。
/// 这些变体目前无运行时分支逻辑（只是数据载体），覆盖点在于确保
/// #[derive(Debug, Clone)] 在所有变体上生效，未来新增字段时不会破坏。
#[test]
fn predicate_all_variants_construct_clone_debug() {
    // Arrange — 构造 10 个变体
    let p_eq = Predicate::Eq("a".to_string(), ColumnValue::Int64(1));
    let p_neq = Predicate::Neq("b".to_string(), ColumnValue::String("x".to_string()));
    let p_gt = Predicate::Gt("c".to_string(), ColumnValue::Float64(1.5));
    let p_gte = Predicate::Gte("d".to_string(), ColumnValue::Bool(true));
    let p_lt = Predicate::Lt("e".to_string(), ColumnValue::Null);
    let p_lte = Predicate::Lte("f".to_string(), ColumnValue::Int64(-1));
    let p_and = Predicate::And(vec![p_eq.clone(), p_gt.clone()]);
    let p_or = Predicate::Or(vec![p_neq.clone(), p_lt.clone()]);
    let p_isnull = Predicate::IsNull("g".to_string());
    let p_isnotnull = Predicate::IsNotNull("h".to_string());

    // Act — Clone + Debug 格式化（验证 derive 不被破坏）
    let debugs: Vec<String> = vec![
        format!("{:?}", p_eq.clone()),
        format!("{:?}", p_neq.clone()),
        format!("{:?}", p_gt.clone()),
        format!("{:?}", p_gte.clone()),
        format!("{:?}", p_lt.clone()),
        format!("{:?}", p_lte.clone()),
        format!("{:?}", p_and.clone()),
        format!("{:?}", p_or.clone()),
        format!("{:?}", p_isnull.clone()),
        format!("{:?}", p_isnotnull.clone()),
    ];

    // Assert — 每个变体的 Debug 输出包含自身变体名
    assert!(debugs[0].contains("Eq"), "Eq Debug 应包含变体名");
    assert!(debugs[1].contains("Neq"));
    assert!(debugs[2].contains("Gt"));
    assert!(debugs[3].contains("Gte"));
    assert!(debugs[4].contains("Lt"));
    assert!(debugs[5].contains("Lte"));
    assert!(debugs[6].contains("And"));
    assert!(debugs[7].contains("Or"));
    assert!(debugs[8].contains("IsNull"));
    assert!(debugs[9].contains("IsNotNull"));
}

// ===========================================================================
// Bitmap 基础：new / new_false / len / is_empty / count
// ===========================================================================

/// new(len) 初始化所有位为 true，count == len。
#[test]
fn bitmap_new_sets_all_bits() {
    // Arrange + Act
    let bm = Bitmap::new(10);

    // Assert
    assert_eq!(bm.len(), 10);
    assert!(!bm.is_empty());
    assert_eq!(bm.count(), 10);
    for i in 0..10 {
        assert!(bm.is_set(i), "位 {} 应被设置", i);
    }
}

/// new_false(len) 初始化所有位为 false，count == 0。
#[test]
fn bitmap_new_false_clears_all_bits() {
    // Arrange + Act
    let bm = Bitmap::new_false(10);

    // Assert
    assert_eq!(bm.len(), 10);
    assert_eq!(bm.count(), 0);
    for i in 0..10 {
        assert!(!bm.is_set(i), "位 {} 应为 false", i);
    }
}

/// new(0) 产生空 bitmap，words 为空，count_ones 走 checked_sub(1)=None 分支返回 0。
#[test]
fn bitmap_new_zero_len_is_empty() {
    // Arrange + Act
    let bm = Bitmap::new(0);

    // Assert
    assert_eq!(bm.len(), 0);
    assert!(bm.is_empty());
    assert_eq!(bm.count(), 0);
    assert_eq!(
        bm.count_ones(),
        0,
        "空 words 的 count_ones 应走 None 分支返回 0"
    );
}

// ===========================================================================
// Bitmap get/set：正常 + 越界保护（B33）
// ===========================================================================

/// B33：get 越界返回 false 而非 panic。
#[test]
fn bitmap_get_out_of_bounds_returns_false() {
    // Arrange
    let bm = Bitmap::new(5);

    // Act + Assert — 越界不 panic，返回 false
    assert!(!bm.get(5));
    assert!(!bm.get(100));
    assert!(!bm.get(usize::MAX));
}

/// B33：set 越界静默忽略，count 不变。
#[test]
fn bitmap_set_out_of_bounds_ignored() {
    // Arrange
    let mut bm = Bitmap::new_false(5);

    // Act — 越界设置
    bm.set(100, true);
    bm.set(usize::MAX, true);

    // Assert — count 仍为 0
    assert_eq!(bm.count(), 0, "越界设置应被忽略");
}

/// set(true) 递增 count，set 同值不变。
#[test]
fn bitmap_set_true_increments_count() {
    // Arrange
    let mut bm = Bitmap::new_false(4);

    // Act
    bm.set(0, true);
    bm.set(0, true); // 同值，count 不变
    bm.set(2, true);

    // Assert
    assert_eq!(bm.count(), 2);
    assert!(bm.is_set(0));
    assert!(!bm.is_set(1));
    assert!(bm.is_set(2));
}

/// set(false) 在已是 false 时不递减 count（同值无变化）。
#[test]
fn bitmap_set_false_on_false_no_change() {
    // Arrange — new_false 全 false
    let mut bm = Bitmap::new_false(4);

    // Act
    bm.set(0, false); // 已是 false

    // Assert
    assert_eq!(bm.count(), 0);
    assert!(!bm.is_set(0));
}

/// set(false) 在 true 时递减 count。
#[test]
fn bitmap_set_false_on_true_decrements_count() {
    // Arrange — new 全 true, count=4
    let mut bm = Bitmap::new(4);

    // Act
    bm.set(0, false);
    bm.set(3, false);

    // Assert
    assert_eq!(bm.count(), 2);
    assert!(!bm.is_set(0));
    assert!(!bm.is_set(3));
    assert!(bm.is_set(1));
    assert!(bm.is_set(2));
}

// ===========================================================================
// Bitmap count_ones：尾部掩码边界（关键覆盖点）
// ===========================================================================

/// len 恰好是 64 的倍数，tail_mask bits==0 → u64::MAX（最后一个 word 不被掩码截断）。
/// 这覆盖了 tail_mask(0) 分支返回 u64::MAX。
#[test]
fn bitmap_count_ones_exact_word_boundary() {
    // Arrange — len=64，恰好一个完整 word，无尾部
    let bm = Bitmap::new(64);

    // Act + Assert
    assert_eq!(bm.count_ones(), 64);
    assert_eq!(bm.count(), 64);
}

/// 跨多个 word（len=130 = 2*64 + 2），验证 count_ones 遍历多 word。
#[test]
fn bitmap_count_ones_across_multiple_words() {
    // Arrange
    let bm = Bitmap::new(130);

    // Act + Assert
    assert_eq!(bm.count_ones(), 130);
}

/// new_false(64) 的 count_ones 也应正确（全 0 word）。
#[test]
fn bitmap_count_ones_all_zero_word() {
    // Arrange
    let bm = Bitmap::new_false(64);

    // Act + Assert
    assert_eq!(bm.count_ones(), 0);
}

// ===========================================================================
// Bitmap and/or：同长度场景（与 execution_ffx_tests.rs 的不同长度互补）
// ===========================================================================

/// 同长度 AND：逐 word 重叠，不触发 [min_word_len, self.words.len()) 清零分支。
#[test]
fn bitmap_and_same_length() {
    // Arrange
    let mut left = Bitmap::new(4);
    let mut right = Bitmap::new(4);
    right.set(1, false);
    right.set(3, false);

    // Act
    left.and(&right);

    // Assert
    assert_eq!(left.count(), 2);
    assert!(left.is_set(0));
    assert!(!left.is_set(1));
    assert!(left.is_set(2));
    assert!(!left.is_set(3));
}

/// 同长度 OR：不触发 words.resize 扩展分支。
#[test]
fn bitmap_or_same_length() {
    // Arrange
    let mut left = Bitmap::new_false(4);
    left.set(0, true);
    let mut right = Bitmap::new_false(4);
    right.set(2, true);

    // Act
    left.or(&right);

    // Assert
    assert_eq!(left.count(), 2);
    assert!(left.is_set(0));
    assert!(left.is_set(2));
}

/// OR 扩展分支：self.len < other.len 时触发 words.resize + self.len = max_len（L150-151）。
#[test]
fn bitmap_or_self_expands_to_longer_other() {
    // Arrange — left 短，right 长，触发 self 扩展
    let mut left = Bitmap::new_false(2);
    left.set(0, true);
    let mut right = Bitmap::new_false(5);
    right.set(3, true);

    // Act
    left.or(&right);

    // Assert — 扩展后 len=5，并集结果正确
    assert_eq!(left.len(), 5);
    assert_eq!(left.count(), 2);
    assert!(left.is_set(0));
    assert!(!left.is_set(1));
    assert!(!left.is_set(2));
    assert!(left.is_set(3));
    assert!(!left.is_set(4));
}

/// OR 中 other.words 数组比 self 短时，跳过越界 word（覆盖 L155 false 分支）。
/// self=130 (3 words) OR other=64 (1 word)：self 不扩展，循环到 i=1,2 时跳过。
#[test]
fn bitmap_or_other_has_fewer_words() {
    // Arrange — self 已是多 word，other 只有 1 word
    let mut left = Bitmap::new(130); // 全 true, 3 words
    let right = Bitmap::new_false(64); // 1 word, 全 false

    // Act
    left.or(&right);

    // Assert — other 全 false，OR 后 left 不变，仍全 true
    assert_eq!(left.len(), 130);
    assert_eq!(left.count(), 130);
}

/// AND 中 other.words.len() < min_word_len 的边界（other words 数组较短）。
/// 覆盖 `if i < other.words.len()` 的 false 分支。
#[test]
fn bitmap_and_other_has_fewer_words() {
    // Arrange — self.len=130 (3 words), other.len=64 (1 word)
    let mut left = Bitmap::new(130);
    let right = Bitmap::new(64);

    // Act
    left.and(&right);

    // Assert — [64, 130) 范围被清零，只保留 [0, 64)
    assert_eq!(left.count(), 64);
    for i in 0..64 {
        assert!(left.is_set(i), "位 {} 应保留", i);
    }
    for i in 64..130 {
        assert!(!left.is_set(i), "位 {} 应被清零", i);
    }
}

// ===========================================================================
// Bitmap materialize：rows / hashmap_rows
// ===========================================================================

/// materialize_rows 按位图过滤行集，只保留被 set 的行。
#[test]
fn bitmap_materialize_rows_filters_by_bitmap() {
    // Arrange
    let mut bm = Bitmap::new_false(3);
    bm.set(0, true);
    bm.set(2, true);
    let rows = vec![
        make_row(1, vec![("id", json!(1))]),
        make_row(2, vec![("id", json!(2))]),
        make_row(3, vec![("id", json!(3))]),
    ];

    // Act
    let result = bm.materialize_rows(rows);

    // Assert
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].key, 1);
    assert_eq!(result[1].key, 3);
}

/// materialize_rows 空位图返回空 Vec。
#[test]
fn bitmap_materialize_rows_empty_bitmap() {
    // Arrange
    let bm = Bitmap::new_false(2);
    let rows = vec![
        make_row(1, vec![("id", json!(1))]),
        make_row(2, vec![("id", json!(2))]),
    ];

    // Act
    let result = bm.materialize_rows(rows);

    // Assert
    assert!(result.is_empty());
}

/// materialize_hashmap_rows 按 HashMap 行集过滤。
#[test]
fn bitmap_materialize_hashmap_rows_filters_by_bitmap() {
    // Arrange
    let mut bm = Bitmap::new_false(3);
    bm.set(1, true);
    let rows: Vec<HashMap<String, Value>> = vec![
        HashMap::from([("a".to_string(), json!(1))]),
        HashMap::from([("a".to_string(), json!(2))]),
        HashMap::from([("a".to_string(), json!(3))]),
    ];

    // Act
    let result = bm.materialize_hashmap_rows(&rows);

    // Assert
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].get("a"), Some(&json!(2)));
}

// ===========================================================================
// batch_evaluate：Row 版本
// ===========================================================================

/// 空行集 + 空 filter → 空位图，count=0。
#[test]
fn batch_evaluate_empty_rows_returns_empty_bitmap() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let bm = batch_evaluate(&[], &filters);

    // Assert
    assert_eq!(bm.len(), 0);
    assert_eq!(bm.count(), 0);
}

/// 全行匹配 filter → count == rows.len()。
#[test]
fn batch_evaluate_all_rows_match() {
    // Arrange
    let rows = vec![
        make_row(1, vec![("age", json!(30))]),
        make_row(2, vec![("age", json!(30))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 2);
    assert!(bm.is_set(0));
    assert!(bm.is_set(1));
}

/// 部分行匹配 → 位图正确标记匹配位。
#[test]
fn batch_evaluate_partial_match() {
    // Arrange
    let rows = vec![
        make_row(1, vec![("age", json!(30))]),
        make_row(2, vec![("age", json!(25))]),
        make_row(3, vec![("age", json!(30))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 2);
    assert!(bm.is_set(0));
    assert!(!bm.is_set(1));
    assert!(bm.is_set(2));
}

/// Object 类型 filter 被跳过（视为匹配），覆盖 `if expected.is_object() { return true; }`。
#[test]
fn batch_evaluate_object_filter_treated_as_match() {
    // Arrange — filter 值为 JSON Object {"$gt": 20}
    let rows = vec![make_row(1, vec![("age", json!(30))])];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 20}));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — Object filter 跳过，行视为匹配
    assert_eq!(bm.count(), 1, "Object filter 应被跳过视为匹配");
    assert!(bm.is_set(0));
}

/// A-82-5 修复：字段缺失时返回 false（原 unwrap_or(true) 是 bug）。
#[test]
fn batch_evaluate_missing_field_returns_false_a_82_5() {
    // Arrange — 行只有 name 字段，filter 查 age
    let rows = vec![make_row(1, vec![("name", json!("alice"))])];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — 字段缺失返回 false（A-82-5）
    assert_eq!(bm.count(), 0, "字段缺失应返回 false（A-82-5）");
    assert!(!bm.is_set(0));
}

/// 多个 filter 全部满足才匹配（AND 语义）。
#[test]
fn batch_evaluate_multiple_filters_all_must_match() {
    // Arrange
    let rows = vec![
        make_row(1, vec![("age", json!(30)), ("name", json!("alice"))]),
        make_row(2, vec![("age", json!(30)), ("name", json!("bob"))]),
        make_row(3, vec![("age", json!(25)), ("name", json!("alice"))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));
    filters.insert("name".to_string(), json!("alice"));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — 只有第 0 行同时满足两个条件
    assert_eq!(bm.count(), 1);
    assert!(bm.is_set(0));
    assert!(!bm.is_set(1));
    assert!(!bm.is_set(2));
}

// ===========================================================================
// batch_evaluate_hashmap：HashMap<String, Value> 版本
// ===========================================================================

/// 空行集 → 空位图。
#[test]
fn batch_evaluate_hashmap_empty_rows() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let bm = batch_evaluate_hashmap(&[], &filters);

    // Assert
    assert_eq!(bm.len(), 0);
    assert_eq!(bm.count(), 0);
}

/// 全行匹配 → count == rows.len()。
#[test]
fn batch_evaluate_hashmap_all_match() {
    // Arrange
    let rows: Vec<HashMap<String, Value>> = vec![
        HashMap::from([("age".to_string(), json!(30))]),
        HashMap::from([("age".to_string(), json!(30))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate_hashmap(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 2);
}

/// 部分匹配 → 位图正确标记。
#[test]
fn batch_evaluate_hashmap_partial_match() {
    // Arrange
    let rows: Vec<HashMap<String, Value>> = vec![
        HashMap::from([("age".to_string(), json!(30))]),
        HashMap::from([("age".to_string(), json!(25))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate_hashmap(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 1);
    assert!(bm.is_set(0));
    assert!(!bm.is_set(1));
}

/// Object filter 被跳过（视为匹配）。
#[test]
fn batch_evaluate_hashmap_object_filter_skipped() {
    // Arrange
    let rows: Vec<HashMap<String, Value>> = vec![HashMap::from([("age".to_string(), json!(30))])];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 20}));

    // Act
    let bm = batch_evaluate_hashmap(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 1, "Object filter 应被跳过视为匹配");
}

/// A-82-5：字段缺失返回 false。
#[test]
fn batch_evaluate_hashmap_missing_field_returns_false() {
    // Arrange — 行只有 name，filter 查 age
    let rows: Vec<HashMap<String, Value>> =
        vec![HashMap::from([("name".to_string(), json!("alice"))])];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate_hashmap(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 0, "字段缺失应返回 false（A-82-5）");
    assert!(!bm.is_set(0));
}

// ===========================================================================
// 补充：CompactValue/Row 类型交互（确保 to_json_value 路径被覆盖）
// ===========================================================================

/// 验证 batch_evaluate 通过 Row.get + to_json_value 路径正确比较不同 CompactValue 类型。
/// 覆盖 CompactValue::I64/String/Bool/Null 的 to_json_value 转换在过滤路径中的使用。
#[test]
fn batch_evaluate_compares_various_compact_value_types() {
    // Arrange
    let rows = vec![
        make_row(
            1,
            vec![("n", json!(42)), ("s", json!("hi")), ("b", json!(true))],
        ),
        make_row(
            2,
            vec![("n", json!(42)), ("s", json!("bye")), ("b", json!(false))],
        ),
    ];
    let mut filters = HashMap::new();
    filters.insert("n".to_string(), json!(42));
    filters.insert("s".to_string(), json!("hi"));
    filters.insert("b".to_string(), json!(true));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — 只有第 0 行三字段全匹配
    assert_eq!(bm.count(), 1);
    assert!(bm.is_set(0));
    assert!(!bm.is_set(1));
}
