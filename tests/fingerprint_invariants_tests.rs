//! fingerprint 不变量与分支覆盖测试
//!
//! 补 `src/cache/fingerprint.rs` 的覆盖率盲区：`strip_values_to_hash` 的 `Value::Array`
//! 分支（行 99-104）与 `String`/`Bool`/`Null` 标量分支（行 106/108/109）——这些仅当
//! `$` 算子递归到对应类型时才命中，既有用例均未覆盖。另加 proptest 不变量：
//! 确定性 / 插入顺序无关 / 模式稳定（同结构异值）/ 数组长度敏感。对标铁律 16/17。

use pks_db::cache::fingerprint::{fingerprint, pattern_fingerprint};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

/// 单键 filter 构造助手。
fn one_filter(key: &str, val: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(key.to_string(), val);
    m
}

// ── strip_values_to_hash 分支覆盖（$ 算子递归到 Array/String/Bool/Null）──────

/// `$in` 数组值命中 Value::Array 分支；同结构（同算子+同长度）、异元素值 → 同模式。
#[test]
fn pattern_fingerprint_array_value_stable() {
    // Arrange
    let f1 = one_filter("tags", json!({"$in": ["a", "b"]}));
    let f2 = one_filter("tags", json!({"$in": ["x", "y"]}));

    // Act + Assert — 去值后模式相同
    assert_eq!(
        pattern_fingerprint("select", "t", &f1, &HashMap::new()),
        pattern_fingerprint("select", "t", &f2, &HashMap::new())
    );
}

/// `$in` 数组长度不同 → 模式不同（`$array` 哈希了 len，行 101）。
#[test]
fn pattern_fingerprint_array_length_sensitive() {
    // Arrange
    let f1 = one_filter("tags", json!({"$in": [1, 2]}));
    let f2 = one_filter("tags", json!({"$in": [1, 2, 3]}));

    // Act + Assert — 长度是结构的一部分，长度不同 → 模式不同
    assert_ne!(
        pattern_fingerprint("select", "t", &f1, &HashMap::new()),
        pattern_fingerprint("select", "t", &f2, &HashMap::new())
    );
}

/// `$like` 字符串值命中 Value::String 分支；同结构异值 → 同模式。
#[test]
fn pattern_fingerprint_string_value_stable() {
    // Arrange
    let f1 = one_filter("name", json!({"$like": "%alice%"}));
    let f2 = one_filter("name", json!({"$like": "%bob%"}));

    // Act + Assert
    assert_eq!(
        pattern_fingerprint("select", "t", &f1, &HashMap::new()),
        pattern_fingerprint("select", "t", &f2, &HashMap::new())
    );
}

/// `$is_null` 布尔值命中 Value::Bool 分支；同结构异值 → 同模式。
#[test]
fn pattern_fingerprint_bool_value_stable() {
    // Arrange
    let f1 = one_filter("x", json!({"$is_null": true}));
    let f2 = one_filter("x", json!({"$is_null": false}));

    // Act + Assert
    assert_eq!(
        pattern_fingerprint("select", "t", &f1, &HashMap::new()),
        pattern_fingerprint("select", "t", &f2, &HashMap::new())
    );
}

/// `$ne` null 值命中 Value::Null 分支；模式指纹确定且为 64 位 hex。
#[test]
fn pattern_fingerprint_null_value_deterministic() {
    // Arrange
    let f = one_filter("x", json!({"$ne": null}));

    // Act
    let fp = pattern_fingerprint("select", "t", &f, &HashMap::new());

    // Assert
    assert_eq!(fp.len(), 64);
    assert_eq!(fp, pattern_fingerprint("select", "t", &f, &HashMap::new()));
}

// ── proptest 不变量 ─────────────────────────────────────────────

/// 值类型枚举：用于「同结构异值」合成，遍历 strip_values_to_hash 全部分支。
#[derive(Clone, Copy, Debug)]
enum ValKind {
    Num,
    Str,
    Bool,
    Null,
    Arr,
}

/// 按 (类型, 变体) 合成一个具体 JSON 值；变体 0/1 给出同类型的不同值。
/// Arr 的两个变体刻意保持相同长度（2），以维持「同结构」前提（长度属于结构）。
fn val_of(kind: ValKind, variant: u8) -> Value {
    match kind {
        ValKind::Num => json!(if variant == 0 { 1 } else { 2 }),
        ValKind::Str => json!(if variant == 0 { "a" } else { "b" }),
        ValKind::Bool => json!(variant != 0),
        ValKind::Null => json!(null),
        ValKind::Arr => {
            if variant == 0 {
                json!([1, 2])
            } else {
                json!([3, 4])
            }
        }
    }
}

/// ValKind 的均匀策略。
fn val_kind_strategy() -> impl Strategy<Value = ValKind> {
    prop_oneof![
        Just(ValKind::Num),
        Just(ValKind::Str),
        Just(ValKind::Bool),
        Just(ValKind::Null),
        Just(ValKind::Arr),
    ]
}

proptest! {
    /// 不变量：相同结构（键集合 + 每键 `$gt` 算子 + 值类型）、不同具体值 → 相同模式指纹。
    /// 这是 pattern_fingerprint 的核心契约（去值保结构）。proptest 在 5 种值类型上遍历，
    /// 覆盖 strip_values_to_hash 的 Num/String/Bool/Null/Array 全部分支。
    #[test]
    fn prop_pattern_stable_across_values(
        kinds in proptest::collection::vec(val_kind_strategy(), 0..8)
    ) {
        // Arrange — 两个 filter：同键、同 $gt、同值类型，仅具体值不同（变体 0 vs 1）
        let mut fa = HashMap::new();
        let mut fb = HashMap::new();
        for (i, k) in kinds.iter().enumerate() {
            let key = format!("k{}", i);
            fa.insert(key.clone(), json!({"$gt": val_of(*k, 0)}));
            fb.insert(key, json!({"$gt": val_of(*k, 1)}));
        }

        // Act
        let pa = pattern_fingerprint("select", "t", &fa, &HashMap::new());
        let pb = pattern_fingerprint("select", "t", &fb, &HashMap::new());

        // Assert
        prop_assert_eq!(pa, pb);
    }

    /// 不变量：值精确指纹与 filter 插入顺序无关（内部按键排序，行 31）。
    /// 正序与逆序插入同一组 (键, 值) → 相同 fingerprint。
    #[test]
    fn prop_fingerprint_order_independent(
        pairs in proptest::collection::vec((val_kind_strategy(), 0u8..2), 0..8)
    ) {
        // Arrange — 正序插入
        let mut fwd = HashMap::new();
        for (i, (k, v)) in pairs.iter().enumerate() {
            fwd.insert(format!("k{}", i), val_of(*k, *v));
        }
        // 逆序插入（同一逻辑内容）
        let mut rev = HashMap::new();
        for (i, (k, v)) in pairs.iter().enumerate().rev() {
            rev.insert(format!("k{}", i), val_of(*k, *v));
        }

        // Act + Assert
        prop_assert_eq!(
            fingerprint("select", "t", &fwd, &HashMap::new()),
            fingerprint("select", "t", &rev, &HashMap::new())
        );
    }

    /// 不变量：值精确指纹确定（同输入 → 同输出），且恒为 64 位 hex。
    #[test]
    fn prop_fingerprint_deterministic(
        kinds in proptest::collection::vec(val_kind_strategy(), 0..6)
    ) {
        // Arrange
        let mut f = HashMap::new();
        for (i, k) in kinds.iter().enumerate() {
            f.insert(format!("k{}", i), val_of(*k, 0));
        }

        // Act + Assert
        let a = fingerprint("select", "t", &f, &HashMap::new());
        let b = fingerprint("select", "t", &f, &HashMap::new());
        prop_assert_eq!(&a, &b);
        prop_assert_eq!(a.len(), 64);
    }
}
