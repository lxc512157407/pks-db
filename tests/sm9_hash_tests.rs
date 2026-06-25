//! SM9 哈希函数测试 — 重构后公开 API（GB/T 38635.1-2020 国标实现）
//!
//! Plan 16 S16.1 重构后，旧的 `mgf1_sm3` / `ct_mod_reduce_u256` / `sub_words`
//! 私有辅助函数已被国标实现替代（见 `src/crypto/sm9/hash.rs`）。本文件改为
//! 测试新的公开 API：`hash` / `h1` / `h2` / `hash_to_scalar`。
//!
//! 验证依据：GB/T 38635.1-2020 §5.4.2.1（H1/H2 输出范围 [1, n-1]）。
//! 原 `#[cfg(test)]` 内联块按铁律 16 迁出至本文件。

use pks_db::crypto::Sm3Hash;
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::sm9::hash::{HashMode, h1, h2, hash, hash_to_scalar};

/// 验证哈希结果严格落在国标范围 [1, n-1] 内。
///
/// GB/T 38635.1-2020 要求 H1/H2 输出 h ∈ [1, n-1]，即非零且小于曲线阶 n。
/// 提取为公共断言以避免多处重复（铁律 22）。
fn assert_in_valid_scalar_range(h: &U256, n: &U256, label: &str) {
    assert!(!h.is_zero(), "{label} 不能为 0（国标 §5.4.2.1）");
    assert!(h.lt(n), "{label} 必须严格小于 n，实际超出曲线阶");
}

// ────────────── hash()：T = SM3(mode ‖ Z ‖ C) ──────────────

/// hash() 空输入应产生恰好 64 字节（hlen=32，循环填充至 64）
#[test]
fn hash_empty_input_produces_64_byte_output() {
    let out = hash(b"", HashMode::H1);

    assert_eq!(out.len(), 64, "hash 输出应恰好为 64 字节");
}

/// hash() 对同一输入应确定性输出
#[test]
fn hash_is_deterministic() {
    let a = hash(b"test-id", HashMode::H1);
    let b = hash(b"test-id", HashMode::H1);

    assert_eq!(a, b, "同输入必须产生同输出");
}

/// hash() 不同 Z 应产生不同输出
#[test]
fn hash_different_inputs_produce_different_outputs() {
    let a = hash(b"alice", HashMode::H1);
    let b = hash(b"bob", HashMode::H1);

    assert_ne!(a, b);
}

/// hash() 不同 mode（H1 vs H2）首字节前缀不同，输出必不同
#[test]
fn hash_different_modes_produce_different_outputs() {
    let h1_out = hash(b"same-input", HashMode::H1);
    let h2_out = hash(b"same-input", HashMode::H2);

    assert_ne!(h1_out, h2_out, "mode 前缀不同，整段输出应不同");
}

/// hash() 多块拼接正确：首 32 字节等于单块 SM3(mode ‖ Z ‖ C=1)
#[test]
fn hash_first_block_matches_single_sm3() {
    let z = b"multi-block";

    let out = hash(z, HashMode::H1);

    // 构造期望的首块：T1 = SM3(0x01 ‖ Z ‖ 0x00000001)
    let mut hasher = Sm3Hash::new();
    hasher.update(&[HashMode::H1 as u8]);
    hasher.update(z);
    hasher.update(&1u32.to_be_bytes());
    let first_block = hasher.finalize();

    assert_eq!(&out[..32], &first_block[..], "首 32 字节应与 T1 完全一致");
}

// ────────────── h1 / h2：国标范围 [1, n-1] ──────────────

/// h1 输出落在国标范围 [1, n-1]
#[test]
fn h1_output_in_valid_range() {
    let curve = Sm9Curve::params();

    let h = h1(b"test-id", &curve.n).expect("h1 应成功");

    assert_in_valid_scalar_range(&h, &curve.n, "h1");
}

/// h2 输出落在国标范围 [1, n-1]
#[test]
fn h2_output_in_valid_range() {
    let curve = Sm9Curve::params();

    let h = h2(b"test-message", &curve.n).expect("h2 应成功");

    assert_in_valid_scalar_range(&h, &curve.n, "h2");
}

/// h1 对多个不同输入（含中文与超长串）均满足国标不变量
#[test]
fn h1_always_valid_across_diverse_inputs() {
    let curve = Sm9Curve::params();

    let inputs: Vec<String> = ["a", "user-1", "alice@example.com", "中文标识"]
        .into_iter()
        .map(String::from)
        .chain(std::iter::once("x".repeat(100)))
        .collect();

    for id in &inputs {
        let h = h1(id.as_bytes(), &curve.n).expect("h1 应成功");
        assert_in_valid_scalar_range(&h, &curve.n, "h1");
    }
}

/// h1 对同一输入应确定性输出
#[test]
fn h1_is_deterministic() {
    let curve = Sm9Curve::params();

    let a = h1(b"test-id", &curve.n).unwrap();
    let b = h1(b"test-id", &curve.n).unwrap();

    assert_eq!(a, b);
}

/// h1 不同输入产生不同输出
#[test]
fn h1_different_inputs_produce_different_outputs() {
    let curve = Sm9Curve::params();

    let a = h1(b"alice", &curve.n).unwrap();
    let b = h1(b"bob", &curve.n).unwrap();

    assert_ne!(a, b, "不同标识应产生不同 H1 值");
}

// ────────────── hash_to_scalar（等价 h1）──────────────

/// hash_to_scalar 确定性
#[test]
fn hash_to_scalar_is_deterministic() {
    let curve = Sm9Curve::params();

    let a = hash_to_scalar(b"test-id", &curve.n).unwrap();
    let b = hash_to_scalar(b"test-id", &curve.n).unwrap();

    assert_eq!(a, b);
}

/// hash_to_scalar 不同输入产生不同输出
#[test]
fn hash_to_scalar_different_inputs_produce_different_outputs() {
    let curve = Sm9Curve::params();

    let a = hash_to_scalar(b"alice", &curve.n).unwrap();
    let b = hash_to_scalar(b"bob", &curve.n).unwrap();

    assert_ne!(a, b, "不同标识应产生不同哈希值");
}

/// hash_to_scalar 应等价于 h1（二者均为 H1 模式，公开契约一致）
#[test]
fn hash_to_scalar_equals_h1() {
    let curve = Sm9Curve::params();

    let a = hash_to_scalar(b"test-id", &curve.n).unwrap();
    let b = h1(b"test-id", &curve.n).unwrap();

    assert_eq!(a, b, "hash_to_scalar 与 h1 应等价");
}
