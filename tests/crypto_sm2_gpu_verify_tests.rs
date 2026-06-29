//! SM2 批量验签专项测试（rayon 并行路径）
//!
//! 直接调用 `batch_verify_same_pubkey_gpu` 验证并行路径正确性。
//! 该函数内部使用 CPU 标量乘（8-bit comb + Jacobian）+ rayon 并行，
//! 数学结果在所有环境下正确（GPU kernel 待修复后切换）。
//!
//! 覆盖维度（对标铁律 17 验收标准）：
//! - 正常路径：全合法签名 → 全 true
//! - 错误路径：篡改消息 / 篡改 r / 篡改 s → 对应位置 false
//! - 边界值：r=0、s=0、r≥n、t=0（r+s≡0 mod n）
//! - 一致性：并行路径 vs CPU 路径（batch_verify_same_pubkey）结果一致

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature, batch_verify_same_pubkey_gpu};

// ===========================================================================
// 辅助：构造合法签名批量
// ===========================================================================

/// 构造一个密钥对 + N 条合法签名 + 对应消息。
fn make_valid_batch(n: usize) -> (Sm2KeyPair, Vec<&'static [u8]>, Vec<Sm2Signature>) {
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    // 用静态消息避免生命周期问题（N <= 8）
    const MSGS: &[&[u8]] = &[b"m1", b"m2", b"m3", b"m4", b"m5", b"m6", b"m7", b"m8"];
    let msgs: Vec<&[u8]> = MSGS[..n].to_vec();
    let sigs = kp.batch_sign(&msgs).expect("批量签名应成功");
    (kp, msgs, sigs)
}

// ===========================================================================
// 正常路径
// ===========================================================================

/// GPU 路径：全合法签名批量验签应返回全 true。
#[test]
fn gpu_verify_all_valid_returns_all_true() {
    // Arrange
    let (kp, msgs, sigs) = make_valid_batch(4);
    let za = kp.za_default().expect("ZA 应成功").clone();

    // Act — 直接调用 GPU 路径（绕过 should_use_gpu 阈值路由）
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert_eq!(results, vec![true, true, true, true], "全合法应全 true");
}

/// GPU 路径：单条签名（n=1）也应正确。
#[test]
fn gpu_verify_single_signature_returns_true() {
    // Arrange
    let (kp, msgs, sigs) = make_valid_batch(1);
    let za = kp.za_default().expect("ZA 应成功").clone();

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert_eq!(results, vec![true], "单条合法签名应 true");
}

// ===========================================================================
// 错误路径：篡改检测
// ===========================================================================

/// GPU 路径：篡改某条消息应使对应位置返回 false。
#[test]
fn gpu_verify_tampered_message_returns_false_at_index() {
    // Arrange
    let (kp, _, sigs) = make_valid_batch(3);
    let za = kp.za_default().expect("ZA 应成功").clone();
    // 签名时用 m1/m2/m3，验签时把第 2 条消息换成"tampered"
    let msgs: Vec<&[u8]> = vec![b"m1", b"m2", b"tampered-msg"];

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert — 前 2 个 true，第 3 个因消息不匹配而 false
    assert_eq!(results.len(), 3);
    assert!(results[0], "第 0 个未篡改应 true");
    assert!(results[1], "第 1 个未篡改应 true");
    assert!(!results[2], "第 2 个消息被篡改应 false");
}

/// GPU 路径：篡改某条签名的 r 应使对应位置返回 false。
#[test]
fn gpu_verify_tampered_r_returns_false_at_index() {
    // Arrange
    let (kp, msgs, mut sigs) = make_valid_batch(3);
    let za = kp.za_default().expect("ZA 应成功").clone();
    // 翻转第 3 条签名 r 的最低位
    let mut r_bytes = sigs[2].r.to_bytes_be();
    r_bytes[31] ^= 0x01;
    sigs[2].r = U256::from_bytes_be(&r_bytes).expect("r 应成功");

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert!(results[0] && results[1], "未篡改的应 true");
    assert!(!results[2], "r 被篡改应 false");
}

/// GPU 路径：篡改某条签名的 s 应使对应位置返回 false。
#[test]
fn gpu_verify_tampered_s_returns_false_at_index() {
    // Arrange
    let (kp, msgs, mut sigs) = make_valid_batch(3);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let mut s_bytes = sigs[1].s.to_bytes_be();
    s_bytes[31] ^= 0x01;
    sigs[1].s = U256::from_bytes_be(&s_bytes).expect("s 应成功");

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert!(results[0], "第 0 个未篡改应 true");
    assert!(!results[1], "第 1 个 s 被篡改应 false");
    assert!(results[2], "第 2 个未篡改应 true");
}

// ===========================================================================
// 边界值：非法签名（预检阶段拦截）
// ===========================================================================

/// GPU 路径：r=0 的签名应在预检阶段被拦截返回 false。
#[test]
fn gpu_verify_r_zero_returns_false() {
    // Arrange
    let (kp, _, good_sigs) = make_valid_batch(2);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let invalid = Sm2Signature {
        r: U256::ZERO,
        s: U256::ONE,
    };
    let msgs: Vec<&[u8]> = vec![b"m1", b"m2", b"bad"];
    let sigs = vec![good_sigs[0].clone(), good_sigs[1].clone(), invalid];

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert!(results[0] && results[1], "前 2 个合法应 true");
    assert!(!results[2], "r=0 应 false");
}

/// GPU 路径：s=0 的签名应在预检阶段被拦截返回 false。
#[test]
fn gpu_verify_s_zero_returns_false() {
    // Arrange
    let (kp, _, good_sigs) = make_valid_batch(1);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let invalid = Sm2Signature {
        r: U256::ONE,
        s: U256::ZERO,
    };
    let msgs: Vec<&[u8]> = vec![b"m1", b"bad"];
    let sigs = vec![good_sigs[0].clone(), invalid];

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert!(results[0], "合法签名应 true");
    assert!(!results[1], "s=0 应 false");
}

/// GPU 路径：r≥n 的签名应在预检阶段被拦截返回 false。
#[test]
fn gpu_verify_r_ge_n_returns_false() {
    // Arrange
    let (kp, _, good_sigs) = make_valid_batch(1);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let curve = Sm2Curve::params();
    let invalid = Sm2Signature {
        r: curve.n,
        s: U256::ONE,
    }; // r == n 不满足 r < n
    let msgs: Vec<&[u8]> = vec![b"m1", b"bad"];
    let sigs = vec![good_sigs[0].clone(), invalid];

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert!(results[0], "合法签名应 true");
    assert!(!results[1], "r≥n 应 false");
}

/// GPU 路径：t=0（r+s≡0 mod n）的签名应在预检阶段被拦截返回 false。
#[test]
fn gpu_verify_t_zero_returns_false() {
    // Arrange — r=1, s=n-1 → t = 1+(n-1) = n ≡ 0 mod n
    let (kp, _, good_sigs) = make_valid_batch(1);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let curve = Sm2Curve::params();
    let r = U256::ONE;
    let s = curve.n.sub_mod(&r, &curve.n); // s = n - 1
    let t_zero_sig = Sm2Signature { r, s };
    let msgs: Vec<&[u8]> = vec![b"m1", b"t-zero"];
    let sigs = vec![good_sigs[0].clone(), t_zero_sig];

    // Act
    let results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);

    // Assert
    assert!(results[0], "合法签名应 true");
    assert!(!results[1], "t=0 应 false");
}

// ===========================================================================
// 一致性：GPU 路径 vs CPU 路径
// ===========================================================================

/// GPU 路径与 CPU 路径（batch_verify_same_pubkey）结果应完全一致。
///
/// 这是"不搞砸"的核心保障：无论底层走 GPU 还是 CPU fallback，
/// 数学结果必须等价。混入 1 条非法签名验证两者都正确拒绝。
#[test]
fn gpu_verify_matches_cpu_path() {
    // Arrange — 3 条合法 + 1 条 r 被篡改
    let (kp, msgs, mut sigs) = make_valid_batch(4);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let mut r_bytes = sigs[3].r.to_bytes_be();
    r_bytes[31] ^= 0x01;
    sigs[3].r = U256::from_bytes_be(&r_bytes).expect("r 应成功");

    // Act — 两条路径分别验证
    let gpu_results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);
    let cpu_results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert — 逐位一致
    assert_eq!(gpu_results, cpu_results, "GPU 路径与 CPU 路径结果必须一致");
    // 确认不是"两者都错"：前 3 个 true，最后 1 个 false
    assert_eq!(gpu_results, vec![true, true, true, false]);
}

/// GPU 路径与 CPU 路径在边界签名（r=0）下也应一致。
#[test]
fn gpu_verify_matches_cpu_path_with_r_zero() {
    // Arrange
    let (kp, _, good_sigs) = make_valid_batch(2);
    let za = kp.za_default().expect("ZA 应成功").clone();
    let invalid = Sm2Signature {
        r: U256::ZERO,
        s: U256::ONE,
    };
    let msgs: Vec<&[u8]> = vec![b"m1", b"m2", b"bad"];
    let sigs = vec![good_sigs[0].clone(), good_sigs[1].clone(), invalid];

    // Act
    let gpu_results = batch_verify_same_pubkey_gpu(&kp.public_key, &za, &msgs, &sigs);
    let cpu_results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert
    assert_eq!(gpu_results, cpu_results, "r=0 场景两路径应一致");
    assert!(!gpu_results[2], "r=0 应被两路径同时拒绝");
}
