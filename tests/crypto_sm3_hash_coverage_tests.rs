//! crypto/sm3/hash.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/sm3/hash.rs。
//! Sm3Hash 的 public API 已被 sm3_kat_tests.rs / round2_sm3_boundary_tests.rs /
//! crypto_sm3_core_coverage_tests.rs 大量覆盖。本文件补充未覆盖的分支：
//!
//! - **smart_batch_hash**：空批量 early return + 非空 CPU 路径
//! - **batch_hash**：空批量
//! - **update early return**：buf 有残留但数据不够凑满一块
//! - **Default trait**：等价于 new()
//! - **finalize buf_len >= 56**：双块路径（间接覆盖）
//! - **proptest**：batch_hash 与逐个 hash 一致

use pks_db::crypto::sm3::Sm3Hash;
use proptest::prelude::*;

// ====================================================================
// smart_batch_hash：空批量 early return + CPU 路径
// ====================================================================

/// smart_batch_hash 对空批量返回空 Vec（L126-128 分支）。
#[test]
fn smart_batch_hash_empty_returns_empty() {
    let result = Sm3Hash::smart_batch_hash(&[]);
    assert!(result.is_empty(), "空批量应返回空 Vec");
}

/// smart_batch_hash 非空批量走 CPU 路径（无 gpu feature）。
#[test]
fn smart_batch_hash_non_empty_cpu_path() {
    let messages: Vec<&[u8]> = vec![b"msg1", b"msg2", b"msg3"];
    let results = Sm3Hash::smart_batch_hash(&messages);

    assert_eq!(results.len(), 3);
    for (i, msg) in messages.iter().enumerate() {
        assert_eq!(
            results[i],
            Sm3Hash::hash(msg),
            "smart_batch_hash[{i}] 应等于 Sm3Hash::hash"
        );
    }
}

/// smart_batch_hash 单元素批量。
#[test]
fn smart_batch_hash_single_element() {
    let messages: Vec<&[u8]> = vec![b"single"];
    let results = Sm3Hash::smart_batch_hash(&messages);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0], Sm3Hash::hash(b"single"));
}

// ====================================================================
// batch_hash：空批量
// ====================================================================

/// batch_hash 对空批量返回空 Vec。
#[test]
fn batch_hash_empty_returns_empty() {
    let result = Sm3Hash::batch_hash(&[]);
    assert!(result.is_empty());
}

/// batch_hash 与逐个 hash 一致。
#[test]
fn batch_hash_matches_individual() {
    let messages: Vec<&[u8]> = vec![b"a", b"bb", b"ccc", b"dddd"];
    let batch = Sm3Hash::batch_hash(&messages);
    let individual: Vec<_> = messages.iter().map(|m| Sm3Hash::hash(m)).collect();

    assert_eq!(batch, individual);
}

// ====================================================================
// update early return：buf 有残留但数据不够凑满一块
// ====================================================================

/// update 在 buf 有残留（buf_len > 0）且新数据不够凑满 64 字节时 early return。
/// 验证：先 update 10 字节（buf_len=10），再 update 20 字节（buf_len=30 < 64，early return）。
#[test]
fn update_early_return_when_buffer_not_full() {
    let msg = b"this-is-a-test-message-for-early-return-check!"; // 47 字节

    let one_shot = Sm3Hash::hash(msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg[..10]); // buf_len=10 < 64, early return 路径
    hasher.update(&msg[10..30]); // buf_len=30 < 64, early return 路径
    hasher.update(&msg[30..]); // buf_len=47 < 64, early return 路径
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming, "分段 update 应与一次性一致");
}

/// update 先填满 buf 触发 compress，然后剩余数据不够一块。
#[test]
fn update_fills_buffer_then_partial() {
    let msg = vec![0x42u8; 70]; // 超过一个块

    let one_shot = Sm3Hash::hash(&msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg[..60]); // buf_len=60 < 64, early return
    hasher.update(&msg[60..]); // buf 残留 60 + 新 10 = 70, buf_len=64 触发 compress, 剩 6
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming);
}

// ====================================================================
// Default trait
// ====================================================================

/// Default 产生的 hasher 与 new() 行为一致。
#[test]
fn default_equivalent_to_new() {
    let data = b"default-test-data";

    let mut h_new = Sm3Hash::new();
    h_new.update(data);
    let result_new = h_new.finalize();

    let mut h_default = Sm3Hash::default();
    h_default.update(data);
    let result_default = h_default.finalize();

    assert_eq!(result_new, result_default, "Default 应等价于 new()");
}

/// 空 hasher finalize（无 update）等价于 hash(b"")。
#[test]
fn empty_hasher_finalizes_to_empty_string_hash() {
    let mut hasher = Sm3Hash::new();
    let result = hasher.finalize();

    assert_eq!(result, Sm3Hash::hash(b""));
}

// ====================================================================
// finalize buf_len >= 56 双块路径
// ====================================================================

/// 56 字节消息触发 finalize 的 buf_len >= 56 双块路径。
#[test]
fn finalize_double_block_path_56_bytes() {
    let msg = vec![0x77u8; 56];
    let h1 = Sm3Hash::hash(&msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg);
    let h2 = hasher.finalize();

    assert_eq!(h1, h2);
    assert_ne!(h1, [0u8; 32]);
}

/// 55 字节消息触发 finalize 的 buf_len < 56 单块路径（边界）。
#[test]
fn finalize_single_block_path_55_bytes() {
    let msg = vec![0x88u8; 55];
    let h = Sm3Hash::hash(&msg);
    assert_ne!(h, [0u8; 32]);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：batch_hash 与逐个 Sm3Hash::hash 结果一致。
    #[test]
    fn batch_hash_consistency(msgs in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..50), 0..10)) {
        let refs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();
        let batch = Sm3Hash::batch_hash(&refs);
        let individual: Vec<[u8; 32]> = msgs.iter().map(|m| Sm3Hash::hash(m)).collect();

        prop_assert_eq!(batch, individual);
    }

    /// 不变量：smart_batch_hash 与 batch_hash 结果一致（CPU 路径）。
    #[test]
    fn smart_batch_equals_batch(msgs in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..50), 1..10)) {
        let refs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();
        let smart = Sm3Hash::smart_batch_hash(&refs);
        let batch = Sm3Hash::batch_hash(&refs);

        prop_assert_eq!(smart, batch);
    }
}
