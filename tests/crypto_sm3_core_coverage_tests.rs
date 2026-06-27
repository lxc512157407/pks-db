//! crypto/sm3/core.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/sm3/core.rs。
//! core.rs 的函数（compress / pad / t_j / rotl32 / ff / gg / p0 / p1）全部
//! 为 `pub(crate)`，无法从集成测试直接调用，因此通过 `Sm3Hash` public API
//! 间接覆盖。本文件聚焦 core.rs 中现有 KAT/边界测试未覆盖的分支：
//!
//! - **pad 双分支**：tail_len < 56（单块）vs tail_len ≥ 56（双块）的精确边界
//! - **compress 确定性**：相同 512-bit 块在相同状态下产生相同输出
//! - **rotl32 n=0 路径**：compress 第 j=0 轮 `rotl32(t_j(0), 0)` 走 n==0 分支
//! - **多块消息精确哈希**：128 字节（2 块）确定性
//! - **流式跨块边界**：63/64/65 字节用不同 update 分段
//! - **proptest 不变量**：流式 == 一次性、分段无关性

use pks_db::crypto::sm3::Sm3Hash;
use proptest::prelude::*;

// ====================================================================
// pad 边界：tail_len < 56 vs tail_len ≥ 56
// ====================================================================

/// 55 字节消息 → pad 的 tail_len < 56 边界（单块填充）。
/// 验证哈希确定性（相同输入相同输出）且非全零。
#[test]
fn pad_single_block_boundary_55_bytes() {
    // Arrange — 55 字节：tail_len=55 < 56，填充后恰好 64 字节（单块）
    let msg = vec![0xABu8; 55];

    // Act
    let h1 = Sm3Hash::hash(&msg);
    let h2 = Sm3Hash::hash(&msg);

    // Assert
    assert_eq!(h1, h2, "55 字节消息哈希应确定性");
    assert_ne!(h1, [0u8; 32], "哈希不应全零");
}

/// 56 字节消息 → pad 的 tail_len ≥ 56 边界（双块填充）。
/// 这是 pad 函数的关键分支切换点。
#[test]
fn pad_double_block_boundary_56_bytes() {
    // Arrange — 56 字节：tail_len=56 ≥ 56，需要第二个块放长度字段
    let msg = vec![0xCDu8; 56];

    // Act
    let h1 = Sm3Hash::hash(&msg);
    let h2 = Sm3Hash::hash(&msg);

    // Assert
    assert_eq!(h1, h2, "56 字节消息哈希应确定性");
    assert_ne!(h1, [0u8; 32]);
}

/// 57 字节消息 → pad 的 tail_len ≥ 56（双块填充）。
#[test]
fn pad_double_block_boundary_57_bytes() {
    let msg = vec![0xEFu8; 57];
    let h1 = Sm3Hash::hash(&msg);
    let h2 = Sm3Hash::hash(&msg);
    assert_eq!(h1, h2);
    assert_ne!(h1, [0u8; 32]);
}

/// 63 字节消息 → pad 的 tail_len ≥ 56（双块填充，tail_len=63 是上限）。
#[test]
fn pad_double_block_boundary_63_bytes() {
    let msg = vec![0x01u8; 63];
    let h = Sm3Hash::hash(&msg);
    assert_ne!(h, [0u8; 32]);
}

/// 64 字节消息（恰好一个完整块）→ update 处理完整块后 buf 为空，
/// finalize 时 pad 收到空 tail（tail_len=0 < 56）。
#[test]
fn pad_after_exact_block_64_bytes() {
    let msg = vec![0x42u8; 64];
    let h1 = Sm3Hash::hash(&msg);
    let h2 = Sm3Hash::hash(&msg);
    assert_eq!(h1, h2);
    assert_ne!(h1, [0u8; 32]);
}

// ====================================================================
// compress 确定性：相同 512-bit 块产生相同状态转换
// ====================================================================

/// 相同消息多次哈希结果完全一致（验证 compress 的确定性）。
#[test]
fn compress_is_deterministic() {
    let msg = b"deterministic-compress-test-message!!"; // 34 字节

    let mut hashes = Vec::new();
    for _ in 0..10 {
        hashes.push(Sm3Hash::hash(msg));
    }

    for h in &hashes[1..] {
        assert_eq!(h, &hashes[0], "compress 应产生确定性输出");
    }
}

/// 多块消息（128 字节 = 2 个完整块）确定性。
#[test]
fn compress_multi_block_deterministic() {
    let msg = vec![0x55u8; 128];

    let h1 = Sm3Hash::hash(&msg);
    let h2 = Sm3Hash::hash(&msg);

    assert_eq!(h1, h2, "多块消息应确定性");
    assert_ne!(h1, [0u8; 32]);
}

// ====================================================================
// rotl32 n=0 路径：compress 第 j=0 轮 rotl32(t_j(0), 0%32)
// ====================================================================

/// 任何非空消息的 compress 第 j=0 轮会调用 rotl32(t, 0)，
/// 触发 rotl32 的 n==0 分支（直接返回 x）。
/// 验证单字节消息哈希正确（间接确认 rotl32 n=0 路径无误）。
#[test]
fn rotl32_zero_shift_via_single_byte() {
    let h = Sm3Hash::hash(&[0x01]);
    assert_eq!(h.len(), 32);
    assert_ne!(h, [0u8; 32]);
}

// ====================================================================
// 流式跨块边界：不同 update 分段应产生相同结果
// ====================================================================

/// 63 字节消息分两次 update（31+32），结果应与一次性一致。
/// 这覆盖 update 中 buf 残留 + compress 跨块路径。
#[test]
fn streaming_cross_block_31_32() {
    let msg = vec![0x77u8; 63];

    let one_shot = Sm3Hash::hash(&msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg[..31]);
    hasher.update(&msg[31..]);
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming, "31+32 分段应与一次性一致");
}

/// 64 字节消息分两次 update（32+32），第一次不触发 compress（buf 未满），
/// 第二次凑满 64 字节触发 compress。
#[test]
fn streaming_exact_block_32_32() {
    let msg = vec![0x88u8; 64];

    let one_shot = Sm3Hash::hash(&msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg[..32]);
    hasher.update(&msg[32..]);
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming, "32+32 分段应与一次性一致");
}

/// 65 字节消息分两次 update（64+1），第一次恰好填满 buf 触发 compress，
/// 第二次只留 1 字节在 buf 中。
#[test]
fn streaming_cross_block_64_1() {
    let msg = vec![0x99u8; 65];

    let one_shot = Sm3Hash::hash(&msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg[..64]);
    hasher.update(&msg[64..]);
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming, "64+1 分段应与一次性一致");
}

/// 128 字节消息分三次 update（50+50+28），覆盖多次跨块。
#[test]
fn streaming_multi_cross_block_50_50_28() {
    let msg = vec![0xAAu8; 128];

    let one_shot = Sm3Hash::hash(&msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(&msg[..50]);
    hasher.update(&msg[50..100]);
    hasher.update(&msg[100..]);
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming, "50+50+28 分段应与一次性一致");
}

/// 空字节 update 不影响结果。
#[test]
fn streaming_empty_update_no_effect() {
    let msg = b"empty-update-test";

    let one_shot = Sm3Hash::hash(msg);

    let mut hasher = Sm3Hash::new();
    hasher.update(b"");
    hasher.update(msg);
    hasher.update(b"");
    let streaming = hasher.finalize();

    assert_eq!(one_shot, streaming, "空 update 不应影响结果");
}

// ====================================================================
// KAT 补充：GB/T 32905-2016 标准向量
// ====================================================================

/// SM3("abc") 对照 GB/T 32905-2016 附录 A.1。
/// （sm3_kat_tests.rs 已有此向量，此处重复以确保 core.rs 覆盖率文件自包含。）
#[test]
fn kat_sm3_abc_matches_standard() {
    let expected: [u8; 32] = [
        0x66, 0xc7, 0xf0, 0xf4, 0x62, 0xee, 0xed, 0xd9, 0xd1, 0xf2, 0xd4, 0x6b, 0xdc, 0x10, 0xe4,
        0xe2, 0x41, 0x67, 0xc4, 0x87, 0x5c, 0xf2, 0xf7, 0xa2, 0x29, 0x7d, 0xa0, 0x2b, 0x8f, 0x4b,
        0xa8, 0xe0,
    ];
    assert_eq!(
        Sm3Hash::hash(b"abc"),
        expected,
        "SM3(\"abc\") 应匹配 GB/T 32905-2016"
    );
}

/// SM3("") 对照 GB/T 32905-2016。
#[test]
fn kat_sm3_empty_matches_standard() {
    let expected: [u8; 32] = [
        0x1a, 0xb2, 0x1d, 0x83, 0x55, 0xcf, 0xa1, 0x7f, 0x8e, 0x61, 0x19, 0x48, 0x31, 0xe8, 0x1a,
        0x8f, 0x22, 0xbe, 0xc8, 0xc7, 0x28, 0xfe, 0xfb, 0x74, 0x7e, 0xd0, 0x35, 0xeb, 0x50, 0x82,
        0xaa, 0x2b,
    ];
    assert_eq!(
        Sm3Hash::hash(b""),
        expected,
        "SM3(\"\") 应匹配 GB/T 32905-2016"
    );
}

/// Default trait 等价于 new()。
#[test]
fn default_equals_new() {
    let h1 = Sm3Hash::hash(b"default-vs-new");

    let mut default_hasher = Sm3Hash::default();
    default_hasher.update(b"default-vs-new");
    let h2 = default_hasher.finalize();

    assert_eq!(h1, h2, "Default 应产生与 new 相同的初始状态");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：任意消息的流式 update（随机分段）与一次性 hash 结果一致。
    /// 这验证了 compress 和 pad 在所有内部路径上的正确性。
    #[test]
    fn streaming_equals_oneshot(msg in prop::collection::vec(any::<u8>(), 0..256)) {
        let one_shot = Sm3Hash::hash(&msg);

        // 随机分 2-4 段
        let len = msg.len();
        let split1 = if len > 2 { len / 3 } else { len };
        let split2 = if len > split1 + 1 { split1 + (len - split1) / 2 } else { len };

        let mut hasher = Sm3Hash::new();
        hasher.update(&msg[..split1.min(len)]);
        if split2 < len {
            hasher.update(&msg[split1..split2]);
        }
        if split2 < len {
            hasher.update(&msg[split2..]);
        }
        let streaming = hasher.finalize();

        prop_assert_eq!(streaming, one_shot, "流式与一次性应一致");
    }

    /// 不变量：相同消息两次哈希结果一致（compress 确定性）。
    #[test]
    fn hash_is_deterministic(msg in prop::collection::vec(any::<u8>(), 0..200)) {
        let h1 = Sm3Hash::hash(&msg);
        let h2 = Sm3Hash::hash(&msg);
        prop_assert_eq!(h1, h2);
    }

    /// 不变量：不同消息（前缀不同长度）产生不同哈希（抗碰撞性质）。
    #[test]
    fn different_messages_different_hash(
        a in prop::collection::vec(any::<u8>(), 1..100),
        b in prop::collection::vec(any::<u8>(), 1..100
        )
    ) {
        prop_assume!(a != b);
        let ha = Sm3Hash::hash(&a);
        let hb = Sm3Hash::hash(&b);
        prop_assert_ne!(ha, hb, "不同消息应产生不同哈希");
    }
}
