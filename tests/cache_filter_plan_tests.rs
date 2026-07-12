/// 覆盖率驱动测试：src/cache/filter_plan.rs
///
/// 覆盖全部分支：
/// - compile_single_filter 6 分支（$gte+$lte→Range / $gte→Gt / $lte→Lt / $in→In / Object无操作符→Eq / 非Object→Eq）
/// - to_filters_map 5 match 分支（Eq/Range/Gt/Lt/In）+ 多 filter + 空 plan
/// - prepare_filter 缓存命中/未命中 + 指纹确定性 + 键序无关
/// - get_filter_plan 命中/未命中
/// - clear_filter_plan_cache 清空后 get 返回 None
/// - compute_filter_fingerprint 排序 + 前缀 + 多键拼接
use pks_db::cache::{CacheManager, FilterOp, FilterPlan};
use serde_json::{Value, json};
use serial_test::serial;
use std::collections::HashMap;

// F6: filter_plan 全局 free fn（prepare_filter/get_filter_plan/clear_filter_plan_cache）已移除，
// 生产迁移到实例级 CacheManager。本文件原测全局缓存语义，故用测试专用共享 CacheManager +
// 本地同名包装函数保持原语义（#[serial] 串行化排除跨测试并发）。
static FILTER_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(filters: &HashMap<String, Value>) -> String {
    FILTER_CM.prepare_filter(filters)
}
fn get_filter_plan(filter_id: &str) -> Option<FilterPlan> {
    FILTER_CM.get_filter_plan(filter_id)
}
fn clear_filter_plan_cache() {
    FILTER_CM.clear_filter_plans();
}

// =========================================================================
// 辅助
// =========================================================================

/// 构造单字段 HashMap
fn single_filter(field: &str, value: serde_json::Value) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert(field.into(), value);
    m
}

// =========================================================================
// compile_single_filter — 通过 prepare_filter + get_filter_plan 间接测试
// =========================================================================

#[test]
#[serial]
fn compile_range_gte_and_lte() {
    let filters = single_filter("price", json!({"$gte": 100, "$lte": 200}));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    assert_eq!(plan.filters.len(), 1);
    let (field, op) = &plan.filters[0];
    assert_eq!(field, "price");
    match op {
        FilterOp::Range(lo, hi) => {
            assert_eq!(lo, &json!(100));
            assert_eq!(hi, &json!(200));
        }
        other => panic!("期望 Range，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_gte_only() {
    let filters = single_filter("age", json!({"$gte": 18}));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Gt(val) => assert_eq!(val, &json!(18)),
        other => panic!("期望 Gt，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_lte_only() {
    let filters = single_filter("score", json!({"$lte": 95}));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Lt(val) => assert_eq!(val, &json!(95)),
        other => panic!("期望 Lt，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_in_list() {
    let filters = single_filter("status", json!({"$in": ["active", "pending", "review"]}));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::In(items) => {
            assert_eq!(items.len(), 3);
            assert_eq!(items[0], json!("active"));
            assert_eq!(items[1], json!("pending"));
            assert_eq!(items[2], json!("review"));
        }
        other => panic!("期望 In，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_object_without_operators_falls_back_to_eq() {
    // Object 但没有 $gte/$lte/$in → 默认 Eq（整个 Object 作为等值）
    let filters = single_filter("meta", json!({"key": "value"}));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Eq(val) => assert_eq!(val, &json!({"key": "value"})),
        other => panic!("期望 Eq，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_scalar_value_eq() {
    let filters = single_filter("name", json!("alice"));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Eq(val) => assert_eq!(val, &json!("alice")),
        other => panic!("期望 Eq，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_integer_value_eq() {
    let filters = single_filter("count", json!(42));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Eq(val) => assert_eq!(val, &json!(42)),
        other => panic!("期望 Eq，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_null_value_eq() {
    let filters = single_filter("deleted", json!(null));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Eq(val) => assert_eq!(*val, json!(null)),
        other => panic!("期望 Eq，实际: {other:?}"),
    }
}

#[test]
#[serial]
fn compile_array_without_in_operator_falls_back_to_eq() {
    // Array 不是 Object，直接 Eq
    let filters = single_filter("tags", json!(["a", "b"]));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");

    let (_, op) = &plan.filters[0];
    match op {
        FilterOp::Eq(val) => assert_eq!(val, &json!(["a", "b"])),
        other => panic!("期望 Eq，实际: {other:?}"),
    }
}

// =========================================================================
// to_filters_map — 5 match 分支
// =========================================================================

#[test]
#[serial]
fn to_filters_map_eq() {
    let plan = FilterPlan {
        filters: vec![("name".into(), FilterOp::Eq(json!("alice")))],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    assert_eq!(map.get("name"), Some(&json!("alice")));
}

#[test]
#[serial]
fn to_filters_map_range() {
    let plan = FilterPlan {
        filters: vec![("price".into(), FilterOp::Range(json!(100), json!(200)))],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    let val = &map["price"];
    assert_eq!(val.get("$gte"), Some(&json!(100)));
    assert_eq!(val.get("$lte"), Some(&json!(200)));
}

#[test]
#[serial]
fn to_filters_map_gt() {
    let plan = FilterPlan {
        filters: vec![("age".into(), FilterOp::Gt(json!(18)))],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    let val = &map["age"];
    assert_eq!(val.get("$gte"), Some(&json!(18)));
    assert!(val.get("$lte").is_none());
}

#[test]
#[serial]
fn to_filters_map_lt() {
    let plan = FilterPlan {
        filters: vec![("score".into(), FilterOp::Lt(json!(95)))],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    let val = &map["score"];
    assert_eq!(val.get("$lte"), Some(&json!(95)));
    assert!(val.get("$gte").is_none());
}

#[test]
#[serial]
fn to_filters_map_in() {
    let plan = FilterPlan {
        filters: vec![("status".into(), FilterOp::In(vec![json!("a"), json!("b")]))],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    let val = &map["status"];
    assert_eq!(val.as_array().unwrap().len(), 2);
    assert_eq!(val.as_array().unwrap()[0], json!("a"));
    assert_eq!(val.as_array().unwrap()[1], json!("b"));
}

#[test]
#[serial]
fn to_filters_map_multiple_filters() {
    let plan = FilterPlan {
        filters: vec![
            ("name".into(), FilterOp::Eq(json!("alice"))),
            ("age".into(), FilterOp::Gt(json!(18))),
            ("score".into(), FilterOp::Lt(json!(100))),
        ],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    assert_eq!(map.len(), 3);
    assert!(map.contains_key("name"));
    assert!(map.contains_key("age"));
    assert!(map.contains_key("score"));
}

#[test]
#[serial]
fn to_filters_map_empty_plan() {
    let plan = FilterPlan {
        filters: vec![],
        fingerprint: "test".into(),
    };
    let map = plan.to_filters_map();
    assert!(map.is_empty());
}

// =========================================================================
// prepare_filter — 缓存命中/未命中 + 指纹确定性
// =========================================================================

#[test]
#[serial]
fn prepare_filter_same_input_returns_same_id() {
    let f1 = single_filter("name", json!("alice"));
    let f2 = single_filter("name", json!("alice"));
    let id1 = prepare_filter(&f1);
    let id2 = prepare_filter(&f2);
    assert_eq!(id1, id2, "相同过滤条件应返回相同 filter_id");
}

#[test]
#[serial]
fn prepare_filter_different_input_returns_different_id() {
    let f1 = single_filter("name", json!("alice"));
    let f2 = single_filter("name", json!("bob"));
    let id1 = prepare_filter(&f1);
    let id2 = prepare_filter(&f2);
    assert_ne!(id1, id2, "不同过滤条件应返回不同 filter_id");
}

#[test]
#[serial]
fn prepare_filter_key_order_independent() {
    // 键插入顺序不同但内容相同 → 相同指纹（因 compute_filter_fingerprint 排序）
    let mut f1 = HashMap::new();
    f1.insert("a".into(), json!(1));
    f1.insert("b".into(), json!(2));

    let mut f2 = HashMap::new();
    f2.insert("b".into(), json!(2));
    f2.insert("a".into(), json!(1));

    let id1 = prepare_filter(&f1);
    let id2 = prepare_filter(&f2);
    assert_eq!(id1, id2, "键序不同但内容相同应返回相同 filter_id");
}

#[test]
#[serial]
fn prepare_filter_id_has_prefix() {
    let filters = single_filter("x", json!(1));
    let fid = prepare_filter(&filters);
    assert!(
        fid.starts_with("filter:"),
        "filter_id 应以 'filter:' 开头，实际: {fid}"
    );
}

#[test]
#[serial]
fn prepare_filter_multi_key_fingerprint_format() {
    let mut filters = HashMap::new();
    filters.insert("alpha".into(), json!(1));
    filters.insert("beta".into(), json!(2));
    let fid = prepare_filter(&filters);
    // 排序后应为 filter:alpha=1|beta=2
    assert!(fid.contains("alpha=1"), "指纹应含 alpha=1，实际: {fid}");
    assert!(fid.contains("beta=2"), "指纹应含 beta=2，实际: {fid}");
    assert!(fid.contains('|'), "多键指纹应以 | 分隔，实际: {fid}");
}

#[test]
#[serial]
fn prepare_filter_cached_then_get_returns_plan() {
    let filters = single_filter("cached_field", json!("cached_value"));
    let fid = prepare_filter(&filters);
    // 再次调用（命中缓存）
    let fid2 = prepare_filter(&filters);
    assert_eq!(fid, fid2);
    // 能取到 plan
    let plan = get_filter_plan(&fid);
    assert!(plan.is_some(), "缓存命中应返回 Some(plan)");
}

// =========================================================================
// get_filter_plan — 命中/未命中
// =========================================================================

#[test]
#[serial]
fn get_filter_plan_miss_returns_none() {
    let result = get_filter_plan("filter:nonexistent_key_12345");
    assert!(result.is_none(), "未缓存的 filter_id 应返回 None");
}

#[test]
#[serial]
fn get_filter_plan_empty_string_returns_none() {
    let result = get_filter_plan("");
    assert!(result.is_none(), "空字符串 filter_id 应返回 None");
}

// =========================================================================
// clear_filter_plan_cache
// =========================================================================

#[test]
#[serial]
fn clear_cache_then_get_returns_none() {
    let filters = single_filter("clear_test", json!(42));
    let fid = prepare_filter(&filters);
    assert!(get_filter_plan(&fid).is_some(), "清除前应能取到");

    clear_filter_plan_cache();
    assert!(get_filter_plan(&fid).is_none(), "清除后应返回 None");
}

#[test]
#[serial]
fn clear_cache_is_idempotent() {
    clear_filter_plan_cache();
    clear_filter_plan_cache(); // 不应 panic
}

// =========================================================================
// FilterPlan fingerprint 一致性
// =========================================================================

#[test]
#[serial]
fn plan_fingerprint_matches_returned_id() {
    let filters = single_filter("fp_test", json!(99));
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).expect("应命中缓存");
    assert_eq!(
        plan.fingerprint, fid,
        "plan 内部 fingerprint 应与 prepare_filter 返回的 id 一致"
    );
}

// =========================================================================
// proptest 不变量
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：相同 HashMap 内容（不同插入顺序）总产生相同 filter_id。
    #[test]
    #[serial]
    fn prop_fingerprint_order_independent(
        v1 in any::<i64>(),
        v2 in any::<i64>(),
    ) {
        let mut f1 = HashMap::new();
        f1.insert("a".into(), json!(v1));
        f1.insert("b".into(), json!(v2));

        let mut f2 = HashMap::new();
        f2.insert("b".into(), json!(v2));
        f2.insert("a".into(), json!(v1));

        let id1 = prepare_filter(&f1);
        let id2 = prepare_filter(&f2);
        prop_assert_eq!(id1, id2);
    }

    /// 不变量：prepare_filter 后 get_filter_plan 必返回 Some。
    #[test]
    #[serial]
    fn prop_prepare_then_get_always_some(
        val in any::<i64>(),
    ) {
        let filters = single_filter("prop_field", json!(val));
        let fid = prepare_filter(&filters);
        prop_assert!(get_filter_plan(&fid).is_some());
    }

    /// 不变量：to_filters_map 对 Eq 的往返——值原样保留。
    #[test]
    #[serial]
    fn prop_to_filters_map_eq_preserves_value(
        val in any::<i64>(),
    ) {
        let plan = FilterPlan {
            filters: vec![("k".into(), FilterOp::Eq(json!(val)))],
            fingerprint: "prop".into(),
        };
        let map = plan.to_filters_map();
        prop_assert_eq!(map.get("k"), Some(&json!(val)));
    }

    /// 不变量：不同值产生不同指纹（极大概率）。
    #[test]
    #[serial]
    fn prop_different_values_different_ids(
        v1 in 0u32..10000,
        v2 in 10001u32..20000,
    ) {
        let f1 = single_filter("dv", json!(v1));
        let f2 = single_filter("dv", json!(v2));
        let id1 = prepare_filter(&f1);
        let id2 = prepare_filter(&f2);
        prop_assert_ne!(id1, id2);
    }
}

// ==================== 从 cache_filter_plan_coverage_tests.rs 合并的测试 ====================

/// 空 filters map 经 prepare_filter 后指纹应为 `"filter:"`（无 parts）。
///
/// 这覆盖 `compute_filter_fingerprint` 的 `parts.join("|")` 在空 Vec 时返回空字符串，
/// 以及 `format!("filter:{}", "")` = `"filter:"`。
#[test]
fn prepare_filter_with_empty_map_produces_bare_prefix_fingerprint() {
    // Arrange — 空filters map
    let filters: HashMap<String, Value> = HashMap::new();

    // Act
    let id = prepare_filter(&filters);

    // Assert — 指纹仅 "filter:" 前缀，无任何 key=value
    assert_eq!(
        id, "filter:",
        "空 filters map 应产生纯 'filter:' 指纹, 实际: {id}

/// 空 filters map 重复 prepare 返回同一 id（确定性 + 缓存命中）。
#[test]
fn prepare_filter_empty_map_twice_returns_same_id() {
    // Arrange
    let filters: HashMap<String, Value> = HashMap::new();

    // Act
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);

    // Assert
    assert_eq!(id1, id2, "空 map 重复 prepare 应返回相同 id");
}

/// `$in` 字段为非 Array（标量）时，`as_array()` 返回 None，
/// 程序应落入 fallthrough 路径返回 `Eq(整个对象)`。
#[test]
fn compile_in_with_scalar_value_falls_back_to_eq() {
    // Arrange — $in 为标量字符串而非数组
    let filters = single_field("fp_in_scalar", json!({"$in": "not_an_array"}

/// `$in` 字段为 Object（非 Array）时同样落入 Eq。
#[test]
fn compile_in_with_object_value_falls_back_to_eq() {
    // Arrange
    let filters = single_field("fp_in_obj", json!({"$in": {"a": 1}

/// `$in` 为空数组 → 编译为 `In(vec![])`。
#[test]
fn compile_in_empty_array_becomes_in_empty_vec() {
    // Arrange
    let filters = single_field("fp_in_empty", json!({"$in": []}

/// 对象含 `$in`（数组）和无关 key（如 `$ne`）时，`$in` 仍生效（因 gte/lte 均为 None）。
#[test]
fn compile_in_with_unrelated_key_still_uses_in() {
    // Arrange — $in 数组 + 无关 $ne 字段
    let filters = single_field("fp_in_and_ne", json!({"$in": [1, 2], "$ne": 3}

/// 字段名/值含 `=` 或 `|` 字符时指纹仍可生成（不影响程序运行）。
/// 这同时覆盖 `format!("{}={}", k, v)` 中 Value Display 对包含特殊字符字符串的处理。
#[test]
fn fingerprint_handles_special_chars_in_keys_and_values() {
    // Arrange — 键值都含 `=` 和 `|`
    let mut filters = HashMap::new();
    filters.insert("a=b|c".into(), json!("x=y|z"));

    // Act
    let id = prepare_filter(&filters);

    // Assert — 指纹可正常生成且唯一标识该 filter（含特殊字符）
    assert!(
        id.starts_with("filter:") && id.contains("a=b|c"),
        "指纹应保留键的特殊字符, 实际: {id}

/// `to_filters_map` 对 `In(vec![])` 输出空数组 `Value::Array(vec![])`。
#[test]
fn to_filters_map_in_empty_vec_emits_empty_array() {
    // Arrange
    let plan = FilterPlan {
        filters: vec![("role".into(), FilterOp::In(vec![]))],
        fingerprint: "fp_empty_in".into(),
    }

