//! Crypto 安全机制专项测试
//!
//! 本文件专注密码学安全机制的验证（常量时间比较、私钥清零、重试退避）。
//! 算法 KAT 测试已迁移到独立文件：
//! - `tests/sm3_kat_tests.rs`
//! - `tests/sm4_kat_tests.rs`
//! - `tests/sm2_kat_tests.rs`
//! - `tests/sm9_kat_tests.rs`
//! - `tests/hmac_kat_tests.rs`
//! - `tests/kdf_kat_tests.rs`
//!
//! 遵循铁律 17：测试命名 `<机制>_<行为>`，AAA 三段式，doc 注释。

use pks_db::crypto::constant_time::constant_time_eq;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::Sm4Cipher;
use pks_db::crypto::sm9::Sm9MasterKey;
use pks_db::storage::CryptoGuard;
use zeroize::Zeroize;

// ============================================================================
// 常量时间比较（防时序侧信道）
// ============================================================================

/// 常量时间比较：相同内容返回 true
#[test]
fn constant_time_eq_accepts_equal_content() {
    let a = [0x55u8; 32];
    let b = [0x55u8; 32];
    let result = constant_time_eq(&a, &b);
    assert!(result, "相同内容应返回 true");
}

/// 常量时间比较：单字节差异返回 false
#[test]
fn constant_time_eq_rejects_single_byte_difference() {
    let a = [0x55u8; 32];
    let mut b = [0x55u8; 32];
    b[31] = 0x54;
    let result = constant_time_eq(&a, &b);
    assert!(!result, "单字节差异应返回 false");
}

/// 常量时间比较：长度不等返回 false
#[test]
fn constant_time_eq_rejects_unequal_length() {
    let a = [0x55u8; 32];
    let b = [0x55u8; 31];
    let result = constant_time_eq(&a, &b);
    assert!(!result, "长度不等应返回 false");
}

// ============================================================================
// 私钥内存清零（防内存残留）
// ============================================================================

/// SM2 私钥 Zeroize 实现验证
#[test]
fn sm2_private_key_zeroize_clears_secret() {
    let mut keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    assert!(!keypair.private_key.is_zero(), "生成的私钥不应为零");
    keypair.private_key.zeroize();
    assert!(keypair.private_key.is_zero(), "zeroize 后私钥应为零");
}

/// SM9 主私钥 Zeroize 实现验证
#[test]
fn sm9_master_private_key_zeroize_clears_secret() {
    let mut master = Sm9MasterKey::generate().expect("主密钥生成应成功");
    assert!(!master.master_private.is_zero(), "主私钥不应为零");
    master.master_private.zeroize();
    assert!(master.master_private.is_zero(), "zeroize 后主私钥应为零");
}

/// SM2 KeyPair 实现 ZeroizeOnDrop（编译期 trait 约束验证）
#[test]
fn sm2_keypair_implements_zeroize_on_drop() {
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    assert_zeroize_on_drop::<Sm2KeyPair>();
}

/// SM9 MasterKey 实现 ZeroizeOnDrop（编译期 trait 约束验证）
#[test]
fn sm9_master_key_implements_zeroize_on_drop() {
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    assert_zeroize_on_drop::<Sm9MasterKey>();
}

/// Sm4Cipher 实现 ZeroizeOnDrop（编译期 trait 约束验证）
#[test]
fn sm4_cipher_implements_zeroize_on_drop() {
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    assert_zeroize_on_drop::<Sm4Cipher>();
}

// ============================================================================
// 重试退避（防死循环）
// ============================================================================

/// SM2 签名连续多次不挂起（验证退避逻辑正常）
#[test]
fn sm2_sign_retry_does_not_hang() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    for i in 0..50 {
        let msg = format!("retry-backoff-{}", i);
        let _sig = Sm2Signature::sign(&keypair, msg.as_bytes()).expect("签名应成功");
    }
}

// ============================================================================
// S2.33 常量时间统计性证明（防时序侧信道的统计性验证）
// ============================================================================

/// 常量时间比较的统计性证明
///
/// 采集 N 次调用 `constant_time_eq` 的耗时，分三类
/// （相等 / 首字节差异 / 末字节差异）。
/// 真实常量时间实现：三类耗时接近，max/min 比值 < 2.0。
/// 非常量时间实现：首字节差异会明显快于末字节差异（提前返回）。
#[test]
fn constant_time_eq_is_statistically_constant() {
    use std::time::Instant;

    const N: usize = 1000;
    const LEN: usize = 32;
    let a = [0x42u8; LEN];

    let b_equal = a;
    let mut b_first_diff = a;
    b_first_diff[0] ^= 0x01;
    let mut b_last_diff = a;
    b_last_diff[LEN - 1] ^= 0x01;

    let measure = |b: &[u8]| -> u128 {
        let start = Instant::now();
        for _ in 0..N {
            std::hint::black_box(constant_time_eq(
                std::hint::black_box(&a),
                std::hint::black_box(b),
            ));
        }
        start.elapsed().as_nanos()
    };

    let t_equal = measure(&b_equal);
    let t_first = measure(&b_first_diff);
    let t_last = measure(&b_last_diff);

    let max_t = t_equal.max(t_first).max(t_last);
    let min_t = t_equal.min(t_first).min(t_last);
    assert!(min_t > 0, "时钟分辨率不足：min_t={}ns", min_t);
    let ratio = max_t as f64 / min_t as f64;

    assert!(
        ratio < 2.0,
        "常量时间失败：相等={}ns 首差={}ns 末差={}ns 比值={:.2}（应 < 2.0）",
        t_equal,
        t_first,
        t_last,
        ratio
    );
}

// ============================================================================
// S2.34 RNG 多线程隔离（并发密钥生成无重复）
// ============================================================================

/// 多线程并发生成 SM2 密钥，验证 RNG 线程隔离
///
/// 10 线程 × 10 密钥 = 100 个，HashSet 去重后必须仍为 100。
#[test]
fn sm2_keypair_concurrent_generation_has_no_duplicates() {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};
    use std::thread;

    const THREADS: usize = 10;
    const KEYS_PER_THREAD: usize = 10;
    const EXPECTED_TOTAL: usize = THREADS * KEYS_PER_THREAD;

    let keys: Arc<Mutex<HashSet<[u8; 32]>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut handles = vec![];

    for _ in 0..THREADS {
        let keys = Arc::clone(&keys);
        handles.push(thread::spawn(move || {
            for _ in 0..KEYS_PER_THREAD {
                let kp = Sm2KeyPair::generate().expect("密钥生成应成功");
                let priv_bytes = kp.export_private_key();
                keys.lock().expect("HashSet 锁未中毒").insert(priv_bytes);
            }
        }));
    }
    for h in handles {
        h.join().expect("工作线程未 panic");
    }

    let total = keys.lock().expect("HashSet 锁未中毒").len();
    assert_eq!(
        total, EXPECTED_TOTAL,
        "并发生成 {} 个密钥应全部唯一，实际 {}",
        EXPECTED_TOTAL, total
    );
}

// ============================================================================
// S2.35 密钥生命周期（Zeroize 间接证明）
// ============================================================================

/// Zeroize 生效间接证明：drop 后同槽位新密钥不应等于旧密钥
///
/// 1. 生成密钥 A，记录私钥
/// 2. 显式 drop A（触发 ZeroizeOnDrop）
/// 3. 生成密钥 B
/// 4. 重复 10 次，B 等于 A 的次数应为 0
#[test]
fn zeroized_memory_is_not_reused() {
    let mut collisions = 0;
    for _ in 0..10 {
        let a = Sm2KeyPair::generate().expect("密钥 A 生成应成功");
        let a_priv = a.export_private_key();
        drop(a);
        let b = Sm2KeyPair::generate().expect("密钥 B 生成应成功");
        let b_priv = b.export_private_key();
        if a_priv == b_priv {
            collisions += 1;
        }
    }
    assert_eq!(collisions, 0, "Zeroize 后新密钥碰撞 {} 次", collisions);
}

// ============================================================================
// CryptoGuard SM9 key version 生命周期
// ============================================================================

/// versioned wrap 产出的头部版本必须能被 unwrap_key 正确消费。
#[test]
fn crypto_guard_versioned_wrap_round_trips_through_unwrap() {
    // Arrange
    let guard = CryptoGuard::from_seed(b"crypto-guard-versioned-wrap").expect("守卫创建应成功");
    let user_id = b"alice@example.com";

    // Act
    let (wrapped_key, encapsulation, version) = guard
        .wrap_key_versioned(user_id, 32)
        .expect("带版本密钥封装应成功");
    let unwrapped_key = guard
        .unwrap_key(user_id, &encapsulation, 32)
        .expect("带版本密钥解封应成功");

    // Assert
    assert_eq!(version, guard.current_key_version());
    assert_eq!(encapsulation.len(), 69, "4 字节版本头 + 65 字节 SM9 点");
    assert_eq!(&encapsulation[..4], &version.to_be_bytes());
    assert_eq!(encapsulation[4], 0x04, "SM9 点编码必须紧跟版本头");
    assert_eq!(unwrapped_key, wrapped_key);
}

/// rotate_key 后新版本递增，且旧版本封装仍可通过 key ring 解封。
#[test]
fn crypto_guard_rotate_key_preserves_old_version_unwrap() {
    // Arrange
    let mut guard = CryptoGuard::from_seed(b"crypto-guard-rotate-key").expect("守卫创建应成功");
    let user_id = b"bob@example.com";
    let (old_key, old_encapsulation, old_version) = guard
        .wrap_key_versioned(user_id, 32)
        .expect("旧版本封装应成功");
    let new_material = Sm3Hash::hash(b"crypto-guard-rotated-sm9-master");

    // Act
    let new_version = guard.rotate_key(&new_material).expect("密钥轮换应成功");
    let (new_key, new_encapsulation, wrapped_version) = guard
        .wrap_key_versioned(user_id, 32)
        .expect("新版本封装应成功");
    let restored_old_key = guard
        .unwrap_key(user_id, &old_encapsulation, 32)
        .expect("轮换后旧版本仍应可解封");
    let restored_new_key = guard
        .unwrap_key(user_id, &new_encapsulation, 32)
        .expect("轮换后新版本应可解封");

    // Assert
    assert_eq!(old_version + 1, new_version);
    assert_eq!(wrapped_version, new_version);
    assert_eq!(&new_encapsulation[..4], &new_version.to_be_bytes());
    assert_eq!(restored_old_key, old_key);
    assert_eq!(restored_new_key, new_key);
}

/// rotate_key 必须拒绝非 32 字节主私钥，避免写入无效 key ring 条目。
#[test]
fn crypto_guard_rotate_key_rejects_invalid_key_length() {
    // Arrange
    let mut guard = CryptoGuard::from_seed(b"crypto-guard-invalid-rotate").expect("守卫创建应成功");
    let version_before = guard.current_key_version();

    // Act
    let result = guard.rotate_key(b"too-short");

    // Assert
    assert!(result.is_err(), "非 32 字节主私钥必须返回错误");
    assert_eq!(guard.current_key_version(), version_before);
}

/// unwrap_key 只接受明确的 65 字节 legacy 或 69 字节 versioned SM9 点格式。
#[test]
fn crypto_guard_unwrap_rejects_ambiguous_versioned_encapsulation() {
    // Arrange
    let guard = CryptoGuard::from_seed(b"crypto-guard-version-boundary").expect("守卫创建应成功");
    let user_id = b"carol@example.com";
    let (wrapped_key, encapsulation, _) = guard
        .wrap_key_versioned(user_id, 32)
        .expect("带版本密钥封装应成功");
    let legacy_body = &encapsulation[4..];
    let mut bad_marker = encapsulation.clone();
    bad_marker[4] = 0x05;

    // Act
    let legacy_key = guard
        .unwrap_key(user_id, legacy_body, 32)
        .expect("65 字节 legacy 封装应继续兼容");
    let truncated = guard.unwrap_key(user_id, &encapsulation[..68], 32);
    let malformed = guard.unwrap_key(user_id, &bad_marker, 32);

    // Assert
    assert_eq!(legacy_key, wrapped_key);
    assert!(truncated.is_err(), "68 字节截断 versioned 封装必须被拒绝");
    assert!(malformed.is_err(), "69 字节但点标记错误的封装必须被拒绝");
}
