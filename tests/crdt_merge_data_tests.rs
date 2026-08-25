//! CRDT 测试（四）—— merge_data 递归 JSON 合并 + 墓碑 GC
//!
//! `merge_data` 按 DSQP data 字段的类型分派合并策略，每个分支是一个独立维度：
//!   - 整数：取较大值（G-Counter 语义），优先 u64 比较防精度丢失（B90）
//!   - 非整数数字：回退 f64 比较
//!   - 字符串：remote 覆盖（LWW 语义）
//!   - 对象：递归合并（带 32 层深度限制，防恶意嵌套栈溢出 H66）
//!   - 数组/Null/Bool：remote 覆盖
//!   - 非对象根：整体返回 remote
//!
//! 铁律 17/22：每个用例探测不同分支维度，方向性用 proptest 统一证明，禁止换值凑数。
//! 边界用例（u64 精度临界、深度限制、空）除外。

use pks_db::storage::crdt::{OrSet, merge_data};
use proptest::prelude::*;
use serde_json::{Value, json};

// =============================================================================
// merge_data —— 按类型分派的各分支维度
// =============================================================================

/// 整数字段取分量最大值；两个方向在同一用例覆盖（keep 保留大值、raise 抬升小值）。
#[test]
fn merge_data_integer_fields_take_componentwise_max() {
    let mut local = json!({"keep": 5, "raise": 2});
    let remote = json!({"keep": 3, "raise": 7});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["keep"].as_u64(), Some(5));
    assert_eq!(merged["raise"].as_u64(), Some(7));
}

/// 边界：2^53+1 区域的 u64 必须走整数比较路径，不得经 f64 丢精度（B90）。
#[test]
fn merge_data_preserves_u64_precision_beyond_f64_range() {
    let mut local = json!({"n": 9007199254740993u64});
    let remote = json!({"n": 9007199254740994u64});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["n"].as_u64(), Some(9007199254740994));
}

/// 非整数数字走 f64 回退比较路径（as_u64 失败分支）。
#[test]
fn merge_data_falls_back_to_f64_compare_for_non_integer_numbers() {
    let mut local = json!({"f": 1.5});
    let remote = json!({"f": 2.5});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["f"].as_f64(), Some(2.5));
}

/// 字符串字段：remote 覆盖本地（LWW 语义）。
#[test]
fn merge_data_string_field_takes_remote_last_write() {
    let mut local = json!({"name": "old"});
    let remote = json!({"name": "new"});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["name"], json!("new"));
}

/// 嵌套对象递归合并：内层各自取 max / 并集，不整体覆盖。
#[test]
fn merge_data_recurses_into_nested_objects() {
    let mut local = json!({"o": {"x": 1, "keep": 9}});
    let remote = json!({"o": {"x": 5, "y": 2}});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged, json!({"o": {"x": 5, "keep": 9, "y": 2}}));
}

/// 键并集维度：仅本地键保留、仅远端键新增、共有键取 max。
#[test]
fn merge_data_unions_local_and_remote_only_keys() {
    let mut local = json!({"only_local": 1, "shared": 2});
    let remote = json!({"only_remote": 3, "shared": 8});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["only_local"].as_u64(), Some(1));
    assert_eq!(merged["only_remote"].as_u64(), Some(3));
    assert_eq!(merged["shared"].as_u64(), Some(8));
}

/// 非对象根：local 不是 Object 时整体返回 remote（顶层的兜底分支）。
#[test]
fn merge_data_non_object_root_returns_remote_unchanged() {
    let mut local = json!(5);
    let remote = json!(42);

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged, json!(42));
}

/// 数组字段：递归落到 (Array, Array) 后被 remote 整体替换（非逐元素合并）。
#[test]
fn merge_data_array_field_is_replaced_by_remote_not_elementwise_merged() {
    let mut local = json!({"a": [1, 2, 3]});
    let remote = json!({"a": [9]});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["a"], json!([9]));
}

/// 标量维度：Null / Bool 字段被 remote 覆盖（Object 循环里的 `_` 兜底分支）。
#[test]
fn merge_data_overrides_null_and_bool_scalars_with_remote() {
    let mut local = json!({"from_null": null, "from_false": false});
    let remote = json!({"from_null": true, "from_false": true});

    let merged = merge_data(&mut local, &remote, "r");

    assert_eq!(merged["from_null"], json!(true));
    assert_eq!(merged["from_false"], json!(true));
}

/// 边界/安全：1000 层深嵌套不得触发栈溢出（H66 深度限制）。
#[test]
fn merge_data_deeply_nested_input_does_not_stack_overflow() {
    let mut local = nested_value(1000, 1);
    let remote = nested_value(1000, 2);

    let merged = merge_data(&mut local, &remote, "r");

    assert!(merged.is_object());
}

/// 构造 depth 层嵌套的 {"k": ...} JSON，叶节点为 leaf。
fn nested_value(depth: usize, leaf: i64) -> Value {
    let mut v = json!(leaf);
    for _ in 0..depth {
        v = json!({ "k": v });
    }
    v
}

proptest! {
    /// 维度证明：整数 max 合并满足交换律——任意 a,b 两方向结果都等于 max(a,b)。
    #[test]
    fn merge_data_integer_max_is_commutative(
        a in 0u64..1_000_000u64,
        b in 0u64..1_000_000u64,
    ) {
        let expected = a.max(b);

        let mut local = json!({"k": a});
        let ab = merge_data(&mut local, &json!({"k": b}), "r")["k"].as_u64().unwrap();

        let mut local2 = json!({"k": b});
        let ba = merge_data(&mut local2, &json!({"k": a}), "r")["k"].as_u64().unwrap();

        prop_assert_eq!(ab, expected);
        prop_assert_eq!(ba, expected);
    }
}

// =============================================================================
// OrSet —— TTL 配置 与 墓碑 GC 行为刻画
// =============================================================================

/// with_tombstone_ttl 设置过期窗口字段（链式构造器）。
#[test]
fn orset_with_tombstone_ttl_configures_expiry_window() {
    let set = OrSet::new().with_tombstone_ttl(3600);

    assert_eq!(set.tombstone_ttl_secs, 3600);
}

/// GC 必须保留真正的墓碑：被删除元素的 tag 虽不再被存活元素引用，但其墓碑必须保留，
/// 否则滞后副本 merge 会复活该元素（破坏 CRDT 收敛）。
#[test]
fn orset_gc_preserves_genuine_tombstone() {
    let mut set = OrSet::new();
    set.add("x", "t1");
    set.remove("x");

    assert_eq!(set.tombstone_count(), 1);
    set.gc_tombstones(4096);
    // 修复后：真墓碑被保留（不再被误清）
    assert_eq!(set.tombstone_count(), 1);
}
