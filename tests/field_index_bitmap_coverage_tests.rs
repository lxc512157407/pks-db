//! storage/field_index/bitmap.rs 覆盖率驱动测试
//!
//! 测试目标：Bitmap 紧凑位图（Vec<u64>，最多 65536 位）
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::storage::field_index::Bitmap;

// ========================================================================
// 构造与 Default
// ========================================================================

/// new() 创建空位图
#[test]
fn bitmap_new_is_empty() {
    let b = Bitmap::new();
    assert!(b.is_empty());
    assert_eq!(b.count(), 0);
    assert_eq!(b.word_count(), 0);
}

/// Default 等价于 new()
#[test]
fn bitmap_default_equals_new() {
    let b1 = Bitmap::new();
    let b2 = Bitmap::default();
    assert!(b1.is_empty());
    assert!(b2.is_empty());
}

// ========================================================================
// set / get 基础
// ========================================================================

/// set(0) + get(0) 往返
#[test]
fn bitmap_set_get_zero() {
    let mut b = Bitmap::new();
    b.set(0);
    assert!(b.get(0), "bit 0 应被设置");
    assert!(!b.get(1), "bit 1 不应被设置");
    assert_eq!(b.count(), 1);
}

/// set(63) — 第 1 个 word 的最高位
#[test]
fn bitmap_set_get_bit63() {
    let mut b = Bitmap::new();
    b.set(63);
    assert!(b.get(63));
    assert_eq!(b.count(), 1);
    assert_eq!(b.word_count(), 1);
}

/// set(64) — 需要第 2 个 word
#[test]
fn bitmap_set_get_bit64_crosses_word() {
    let mut b = Bitmap::new();
    b.set(64);
    assert!(b.get(64));
    assert!(!b.get(63));
    assert_eq!(b.count(), 1);
    assert_eq!(b.word_count(), 2, "bit 64 需要第 2 个 word");
}

/// set(65535) — 最大合法位（MAX_BITMAP_BITS - 1）
#[test]
fn bitmap_set_max_bit() {
    let mut b = Bitmap::new();
    b.set(65535);
    assert!(b.get(65535));
    assert_eq!(b.count(), 1);
}

/// 多次 set 同一位置 idempotent
#[test]
fn bitmap_set_idempotent() {
    let mut b = Bitmap::new();
    b.set(42);
    b.set(42);
    b.set(42);
    assert!(b.get(42));
    assert_eq!(b.count(), 1, "重复设置不增加计数");
}

/// get 未设置位返回 false
#[test]
fn bitmap_get_unset_returns_false() {
    let mut b = Bitmap::new();
    b.set(10);
    assert!(!b.get(0));
    assert!(!b.get(9));
    assert!(!b.get(11));
    assert!(!b.get(99999), "超范围应返回 false，不 panic");
}

// ========================================================================
// count
// ========================================================================

/// count 精确统计多个设置位
#[test]
fn bitmap_count_multiple_bits() {
    let mut b = Bitmap::new();
    for pos in [0, 1, 63, 64, 100, 1000, 65535] {
        b.set(pos);
    }
    assert_eq!(b.count(), 7);
}

/// 空位图 count() = 0
#[test]
fn bitmap_count_empty_is_zero() {
    assert_eq!(Bitmap::new().count(), 0);
}

// ========================================================================
// and / or / not
// ========================================================================

/// and 交集
#[test]
fn bitmap_and_intersection() {
    let mut a = Bitmap::new();
    a.set(0);
    a.set(10);
    a.set(100);
    let mut b = Bitmap::new();
    b.set(10);
    b.set(100);
    b.set(200);

    let c = a.and(&b);
    assert!(c.get(10));
    assert!(c.get(100));
    assert!(!c.get(0)); // 仅在 a
    assert!(!c.get(200)); // 仅在 b
    assert_eq!(c.count(), 2);
}

/// or 并集
#[test]
fn bitmap_or_union() {
    let mut a = Bitmap::new();
    a.set(0);
    a.set(10);
    let mut b = Bitmap::new();
    b.set(10);
    b.set(200);

    let c = a.or(&b);
    assert!(c.get(0));
    assert!(c.get(10));
    assert!(c.get(200));
    assert_eq!(c.count(), 3);
}

/// 不同长度 and
#[test]
fn bitmap_and_different_lengths() {
    let mut a = Bitmap::new();
    a.set(64); // word 1
    let mut b = Bitmap::new();
    b.set(0); // word 0

    let c = a.and(&b);
    assert!(c.is_empty(), "不重叠应全空");
}

/// 不同长度 or
#[test]
fn bitmap_or_different_lengths() {
    let mut a = Bitmap::new();
    a.set(64); // word 1
    let mut b = Bitmap::new();
    b.set(0); // word 0

    let c = a.or(&b);
    assert!(c.get(0));
    assert!(c.get(64));
    assert_eq!(c.word_count(), 2, "应扩展到最大 word");
}

/// not 取反（max_bits=128 范围）
#[test]
fn bitmap_not_with_max_bits() {
    let mut a = Bitmap::new();
    a.set(0);
    a.set(63);
    let max_bits = 128;

    let c = a.not(max_bits);
    // 原置位不应被设置
    assert!(!c.get(0));
    assert!(!c.get(63));
    // 其他位应被设置
    assert!(c.get(1));
    assert!(c.get(62));
    assert!(c.get(64));
    assert!(c.get(127));
    // 范围外不应被设置
    assert!(!c.get(128));
    assert_eq!(c.count(), 126, "128 位中 2 位取消 = 126 位置位");
}

/// not 取反非整除边界（max_bits=65，仅 1 位剩余）
#[test]
fn bitmap_not_partial_last_word() {
    let mut a = Bitmap::new();
    a.set(0);
    let max_bits = 65;

    let c = a.not(max_bits);
    assert!(!c.get(0));
    assert!(c.get(1));
    assert!(c.get(63));
    assert!(c.get(64));
    assert!(!c.get(65), "max_bits 外不应置位");
    assert_eq!(c.count(), 64); // 65 位，取消 1 位 = 64
}

/// 同一操作符属性：a.and(a) == a
#[test]
fn bitmap_and_self_idempotent() {
    let mut a = Bitmap::new();
    a.set(5);
    a.set(50);
    let b = a.and(&a);
    assert_eq!(b.count(), 2);
    assert!(b.get(5));
    assert!(b.get(50));
}

/// 德摩根律：!(a | b) == !a & !b
#[test]
fn bitmap_demorgan_law() {
    let mut a = Bitmap::new();
    a.set(0);
    let mut b = Bitmap::new();
    b.set(63);
    let max_bits = 128;

    let not_a_or_b = a.or(&b).not(max_bits);
    let not_a_and_not_b = a.not(max_bits).and(&b.not(max_bits));

    // 验证两者 count 相同且逐位相等
    for pos in 0..128 {
        assert_eq!(
            not_a_or_b.get(pos),
            not_a_and_not_b.get(pos),
            "bit {}: !(a|b) 应等于 !a & !b",
            pos
        );
    }
}

// ========================================================================
// is_empty
// ========================================================================

/// 空位图 is_empty() = true
#[test]
fn bitmap_is_empty_true() {
    assert!(Bitmap::new().is_empty());
}

/// 设置后 is_empty() = false
#[test]
fn bitmap_not_empty_after_set() {
    let mut b = Bitmap::new();
    b.set(0);
    assert!(!b.is_empty());
}

/// 设置后清除 → is_empty() （通过 and 空位图）
#[test]
fn bitmap_empty_after_and_with_empty() {
    let mut a = Bitmap::new();
    a.set(42);
    let empty = Bitmap::new();
    let c = a.and(&empty);
    assert!(c.is_empty());
}

// ========================================================================
// iter_set
// ========================================================================

/// iter_set 空位图返回空迭代器
#[test]
fn bitmap_iter_set_empty() {
    let b = Bitmap::new();
    let positions: Vec<u32> = b.iter_set().collect();
    assert!(positions.is_empty());
}

/// iter_set 返回所有置位位置
#[test]
fn bitmap_iter_set_all_positions() {
    let mut b = Bitmap::new();
    let expected = [0, 1, 63, 64, 100, 65535];
    for &p in &expected {
        b.set(p);
    }
    let positions: Vec<u32> = b.iter_set().collect();
    assert_eq!(positions, expected.to_vec());
}

/// iter_set 顺序保证（低位到高位）
#[test]
fn bitmap_iter_set_monotonic() {
    let mut b = Bitmap::new();
    b.set(100);
    b.set(0);
    b.set(50);
    let positions: Vec<u32> = b.iter_set().collect();
    assert_eq!(positions, [0, 50, 100], "应单调递增");
}

// ========================================================================
// word_count
// ========================================================================

/// 空位图 word_count() = 0
#[test]
fn bitmap_word_count_empty() {
    assert_eq!(Bitmap::new().word_count(), 0);
}

/// set(0) → word_count = 1
#[test]
fn bitmap_word_count_one_word() {
    let mut b = Bitmap::new();
    b.set(0);
    assert_eq!(b.word_count(), 1);
}

/// set(64) → word_count = 2
#[test]
fn bitmap_word_count_two_words() {
    let mut b = Bitmap::new();
    b.set(64);
    assert_eq!(b.word_count(), 2);
}

// ========================================================================
// serde roundtrip
// ========================================================================

/// serde 序列化往返：多位置位
#[test]
fn bitmap_serde_roundtrip() {
    let mut original = Bitmap::new();
    original.set(0);
    original.set(63);
    original.set(64);
    original.set(65535);

    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: Bitmap = serde_json::from_value(json).expect("反序列化失败");

    assert_eq!(restored.count(), 4);
    assert!(restored.get(0));
    assert!(restored.get(63));
    assert!(restored.get(64));
    assert!(restored.get(65535));
}

/// serde 空位图往返
#[test]
fn bitmap_serde_empty_roundtrip() {
    let json = serde_json::to_value(&Bitmap::new()).expect("序列化失败");
    let restored: Bitmap = serde_json::from_value(json).expect("反序列化失败");
    assert!(restored.is_empty());
    assert_eq!(restored.count(), 0);
}

// ========================================================================
// Clone
// ========================================================================

/// Clone 独立副本
#[test]
fn bitmap_clone_independent() {
    let mut original = Bitmap::new();
    original.set(10);
    original.set(200);

    let cloned = original.clone();
    assert_eq!(cloned.count(), 2);
    assert!(cloned.get(10));
    assert!(cloned.get(200));

    // 修改 original 不影响 clone
    original.set(300);
    assert_eq!(cloned.count(), 2, "clone 不应受原对象变更影响");
}

// ========================================================================
// Debug
// ========================================================================

/// Debug 不 panic
#[test]
fn bitmap_debug_does_not_panic() {
    let mut b = Bitmap::new();
    b.set(5);
    let s = format!("{:?}", b);
    assert!(!s.is_empty());
}
