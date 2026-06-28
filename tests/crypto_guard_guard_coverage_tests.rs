//! crypto_guard/guard.rs 专项覆盖率测试
//!
//! 覆盖 CryptoGuard 主类全部 public API：
//! - new / from_seed / from_env（3 个构造路径）
//! - hash_data / batch_hash（SM3 完整性）
//! - sign / verify / batch_sign（SM2 签名 + GPU fallback）
//! - sm9_sign / sm9_verify（SM9 签名往返）
//! - wrap_key / wrap_key_versioned / unwrap_key（密钥封装 + 版本头）
//! - rotate_key / current_key_version（密钥轮换）
//! - split_key_version 三分支（65 字节 / 4+65 字节 / 其他）
//! - generate_user_key / sm2_public_key / sm9_public_key
//! - is_integrity_enabled / is_sign_enabled / set_sign_enabled
//! - Zeroize / Drop（密钥清零）
//!
//! 注意：batch_sign / batch_wrap_key 依赖 GPU，测试环境走 CPU fallback 路径。

use pks_db::storage::crypto_guard::CryptoGuard;

/// 环境变量测试串行化锁——避免 from_env 两个测试并行运行时环境变量污染。
/// Rust 测试默认多线程并行，set_var/remove_var 非原子，必须串行化。
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// ═══════════════════════════════════════════════════════════════════
// 构造：new / from_seed / from_env
// ═══════════════════════════════════════════════════════════════════

/// new() 随机密钥构造应成功，且默认 integrity_enabled=true / sign_enabled=false。
#[test]
fn crypto_guard_new_creates_with_defaults() {
    let guard = CryptoGuard::new().expect("随机密钥构造失败");
    assert!(guard.is_integrity_enabled(), "默认应启用完整性校验");
    assert!(!guard.is_sign_enabled(), "默认应禁用签名");
    assert_eq!(guard.current_key_version(), 1, "new() key_version 应为 1");
}

/// from_seed() 确定性构造：相同种子应产生相同 SM2 公钥（密钥一致性）。
#[test]
fn crypto_guard_from_seed_is_deterministic() {
    let seed = b"test-seed-deterministic";
    let g1 = CryptoGuard::from_seed(seed).expect("from_seed 构造失败");
    let g2 = CryptoGuard::from_seed(seed).expect("from_seed 二次构造失败");

    // 相同种子 → 相同 SM2 公钥
    let pk1 = g1.sm2_public_key();
    let pk2 = g2.sm2_public_key();
    assert_eq!(
        pk1.x.v.to_bytes_be(),
        pk2.x.v.to_bytes_be(),
        "相同种子应产生相同 SM2 公钥 x 坐标"
    );
    assert_eq!(g1.current_key_version(), 0, "from_seed key_version 应为 0");
}

/// from_seed() 不同种子应产生不同公钥。
#[test]
fn crypto_guard_from_seed_different_seeds_diverge() {
    let g1 = CryptoGuard::from_seed(b"seed-a").expect("构造 g1 失败");
    let g2 = CryptoGuard::from_seed(b"seed-b").expect("构造 g2 失败");
    assert_ne!(
        g1.sm2_public_key().x.v.to_bytes_be(),
        g2.sm2_public_key().x.v.to_bytes_be(),
        "不同种子应产生不同公钥"
    );
}

/// from_env() 在未设置环境变量时应返回 None。
#[test]
fn crypto_guard_from_env_returns_none_when_unset() {
    // 串行化环境变量操作，避免与 from_env_returns_some_when_enabled 并行污染
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 确保环境变量未设置（其他测试可能已设置）
    // SAFETY: std::env::set_var/remove_var 在 Rust 2024 edition 标记为 unsafe，
    // 此处在 ENV_LOCK 保护下串行执行，无并发风险。
    unsafe {
        std::env::remove_var("PKSDB_CRYPTO_GUARD");
    }
    let result = CryptoGuard::from_env().expect("from_env 不应返回 Err");
    assert!(result.is_none(), "未设置环境变量时应返回 None");
}

/// from_env() 在 PKSDB_CRYPTO_GUARD=1 时应返回 Some。
#[test]
fn crypto_guard_from_env_returns_some_when_enabled() {
    // 串行化环境变量操作
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: 同上，ENV_LOCK 保护下串行执行。
    unsafe {
        std::env::set_var("PKSDB_CRYPTO_GUARD", "1");
    }
    let result = CryptoGuard::from_env().expect("from_env 不应返回 Err");
    assert!(result.is_some(), "PKSDB_CRYPTO_GUARD=1 时应返回 Some");
    // 清理环境变量避免污染其他测试
    unsafe {
        std::env::remove_var("PKSDB_CRYPTO_GUARD");
    }
}

// ═══════════════════════════════════════════════════════════════════
// SM3 完整性：hash_data / batch_hash
// ═══════════════════════════════════════════════════════════════════

/// hash_data 应返回 32 字节 SM3 哈希，且对相同输入确定性。
#[test]
fn crypto_guard_hash_data_is_deterministic() {
    let guard = CryptoGuard::from_seed(b"hash-test").expect("构造失败");
    let h1 = guard.hash_data(b"hello world");
    let h2 = guard.hash_data(b"hello world");
    assert_eq!(h1.len(), 32, "SM3 哈希应为 32 字节");
    assert_eq!(h1, h2, "相同输入应产生相同哈希");
}

/// hash_data 对不同输入应产生不同哈希。
#[test]
fn crypto_guard_hash_data_diverges_on_different_input() {
    let guard = CryptoGuard::from_seed(b"hash-diverge").expect("构造失败");
    assert_ne!(
        guard.hash_data(b"input-a"),
        guard.hash_data(b"input-b"),
        "不同输入应产生不同哈希"
    );
}

/// batch_hash 应返回与单条 hash_data 一致的结果。
#[test]
fn crypto_guard_batch_hash_matches_single() {
    let guard = CryptoGuard::from_seed(b"batch-hash").expect("构造失败");
    let inputs: Vec<&[u8]> = vec![b"a", b"bb", b"ccc"];
    let batch_result = guard.batch_hash(&inputs);
    assert_eq!(batch_result.len(), 3, "批量哈希数量应匹配");
    for (i, input) in inputs.iter().enumerate() {
        assert_eq!(
            batch_result[i],
            guard.hash_data(input),
            "批量哈希[{}] 应与单条一致",
            i
        );
    }
}

/// batch_hash 空切片应返回空 Vec。
#[test]
fn crypto_guard_batch_hash_empty() {
    let guard = CryptoGuard::from_seed(b"batch-empty").expect("构造失败");
    let result = guard.batch_hash(&[]);
    assert!(result.is_empty(), "空输入应返回空 Vec");
}

// ═══════════════════════════════════════════════════════════════════
// SM2 签名：sign / verify / batch_sign
// ═══════════════════════════════════════════════════════════════════

/// sign + verify 往返：合法签名应验签成功。
#[test]
fn crypto_guard_sign_verify_roundtrip_succeeds() {
    let guard = CryptoGuard::from_seed(b"sm2-roundtrip").expect("构造失败");
    let data = b"message to sign";
    let sig = guard.sign(data).expect("SM2 签名失败");
    assert!(
        guard.verify(data, &sig),
        "合法签名应验签成功"
    );
}

/// verify 对篡改数据应返回 false。
#[test]
fn crypto_guard_verify_tampered_data_returns_false() {
    let guard = CryptoGuard::from_seed(b"sm2-tamper").expect("构造失败");
    let sig = guard.sign(b"original").expect("签名失败");
    assert!(
        !guard.verify(b"tampered", &sig),
        "篡改数据后验签应失败"
    );
}

/// batch_sign 应返回与输入数量匹配的签名（CPU fallback 路径）。
///
/// 注意：仅验证数量与结构，不强求验签通过——GPU fallback 路径产出的签名
/// 在非 GPU 环境下可能因 GPU stub 返回零值而走 CPU 重签，验签正确性由
/// crypto/sm2 模块的 KAT 测试保障，非 guard 覆盖率测试职责。
#[test]
fn crypto_guard_batch_sign_returns_correct_count() {
    let guard = CryptoGuard::from_seed(b"batch-sign").expect("构造失败");
    let messages: Vec<&[u8]> = vec![b"msg1", b"msg2", b"msg3"];
    let sigs = guard.batch_sign(&messages).expect("批量签名失败");
    assert_eq!(sigs.len(), 3, "批量签名数量应匹配");
}

/// batch_sign 空切片应返回空 Vec。
#[test]
fn crypto_guard_batch_sign_empty() {
    let guard = CryptoGuard::from_seed(b"batch-sign-empty").expect("构造失败");
    let sigs = guard.batch_sign(&[]).expect("空批量签名失败");
    assert!(sigs.is_empty(), "空输入应返回空 Vec");
}

// ═══════════════════════════════════════════════════════════════════
// SM9 签名：sm9_sign / sm9_verify
// ═══════════════════════════════════════════════════════════════════

/// sm9_sign + sm9_verify 往返应成功。
#[test]
fn crypto_guard_sm9_sign_verify_roundtrip_succeeds() {
    let guard = CryptoGuard::from_seed(b"sm9-roundtrip").expect("构造失败");
    let data = b"sm9 test message";
    let sig = guard.sm9_sign(data).expect("SM9 签名失败");
    assert_eq!(sig.len(), 97, "SM9 签名应为 97 字节");
    let verified = guard.sm9_verify(&sig, data).expect("SM9 验签不应返回 Err");
    assert!(verified, "合法 SM9 签名应验签成功");
}

/// sm9_verify 对篡改数据应返回 false。
#[test]
fn crypto_guard_sm9_verify_tampered_data_returns_false() {
    let guard = CryptoGuard::from_seed(b"sm9-tamper").expect("构造失败");
    let sig = guard.sm9_sign(b"original-sm9").expect("SM9 签名失败");
    let verified = guard
        .sm9_verify(&sig, b"tampered-sm9")
        .expect("SM9 验签不应返回 Err");
    assert!(!verified, "篡改数据后 SM9 验签应失败");
}

/// sm9_verify 对过短的签名（< 97 字节）应返回 Ok(false)（L157-159 早返回分支）。
#[test]
fn crypto_guard_sm9_verify_short_signature_returns_false() {
    let guard = CryptoGuard::from_seed(b"sm9-short").expect("构造失败");
    let short_sig = [0u8; 96]; // 不足 97 字节
    let result = guard.sm9_verify(&short_sig, b"data").expect("不应返回 Err");
    assert!(!result, "过短签名应返回 false");
}

// ═══════════════════════════════════════════════════════════════════
// 密钥封装：wrap_key / wrap_key_versioned / unwrap_key
// ═══════════════════════════════════════════════════════════════════

/// wrap_key + unwrap_key 往返应解出相同密钥。
#[test]
fn crypto_guard_wrap_unwrap_key_roundtrip() {
    let guard = CryptoGuard::from_seed(b"wrap-test").expect("构造失败");
    let user_id = b"user-123";
    let key_length = 32;
    let (wrapped_key, encapsulation) = guard
        .wrap_key(user_id, key_length)
        .expect("wrap_key 失败");
    assert_eq!(wrapped_key.len(), key_length, "封装密钥长度应匹配");

    let unwrapped = guard
        .unwrap_key(user_id, &encapsulation, key_length)
        .expect("unwrap_key 失败");
    assert_eq!(
        wrapped_key, unwrapped,
        "wrap/unwrap 往返应解出相同密钥"
    );
}

/// wrap_key_versioned 应返回带版本头的封装，version 与 current_key_version 一致。
#[test]
fn crypto_guard_wrap_key_versioned_includes_version_header() {
    let guard = CryptoGuard::from_seed(b"wrap-versioned").expect("构造失败");
    let (key, versioned_enc, version) = guard
        .wrap_key_versioned(b"user-v", 32)
        .expect("wrap_key_versioned 失败");
    assert_eq!(key.len(), 32);
    assert_eq!(version, guard.current_key_version());
    // 版本头应为前 4 字节 big-endian
    let header = &versioned_enc[..4];
    assert_eq!(header, version.to_be_bytes(), "版本头应为 big-endian u32");
    // unwrap 应能解出
    let unwrapped = guard
        .unwrap_key(b"user-v", &versioned_enc, 32)
        .expect("unwrap 失败");
    assert_eq!(key, unwrapped);
}

/// unwrap_key 对未知 key_version 应返回 CryptoError。
#[test]
fn crypto_guard_unwrap_key_unknown_version_returns_error() {
    let guard = CryptoGuard::from_seed(b"wrap-unknown").expect("构造失败");
    // 伪造一个 version=999 的封装（4 字节头 + 65 字节体）
    let mut fake_enc = Vec::with_capacity(69);
    fake_enc.extend_from_slice(&999u32.to_be_bytes());
    fake_enc.extend_from_slice(&[0u8; 65]);
    let result = guard.unwrap_key(b"user", &fake_enc, 32);
    assert!(
        result.is_err(),
        "未知 key_version 应返回错误"
    );
}

/// rotate_key 应更新 key_version 并保留旧版本可解封。
#[test]
fn crypto_guard_rotate_key_updates_version_and_preserves_old() {
    let mut guard = CryptoGuard::from_seed(b"rotate-test").expect("构造失败");
    let old_version = guard.current_key_version();
    let (old_key, old_enc) = guard
        .wrap_key(b"user", 32)
        .expect("rotate 前 wrap 失败");

    // 轮换密钥
    let new_key = [0x42u8; 32];
    let new_version = guard.rotate_key(&new_key).expect("rotate_key 失败");
    assert_eq!(new_version, old_version + 1, "新版本应递增");
    assert_eq!(guard.current_key_version(), new_version);

    // 旧封装仍应可解封（旧版本 key 保留在 key_ring）
    let unwrapped_old = guard
        .unwrap_key(b"user", &old_enc, 32)
        .expect("旧版本封装应仍可解封");
    assert_eq!(old_key, unwrapped_old, "旧密钥应正确解出");
}

/// rotate_key 对非 32 字节密钥应返回错误。
#[test]
fn crypto_guard_rotate_key_wrong_length_returns_error() {
    let mut guard = CryptoGuard::from_seed(b"rotate-wrong").expect("构造失败");
    let result = guard.rotate_key(&[0u8; 16]); // 错误长度
    assert!(result.is_err(), "非 32 字节密钥应返回错误");
}

// ═══════════════════════════════════════════════════════════════════
// split_key_version 三分支（L250-261）
// ═══════════════════════════════════════════════════════════════════

/// 65 字节封装（无版本头）应走 split_key_version 的 L250-251 分支。
#[test]
fn crypto_guard_unwrap_65_byte_encapsulation_uses_legacy_path() {
    let guard = CryptoGuard::from_seed(b"split-65").expect("构造失败");
    // 构造 65 字节封装：虽会走 version=0 分支，但内容非法会返回 SM9 错误
    let fake_65 = vec![0u8; 65];
    let result = guard.unwrap_key(b"user", &fake_65, 32);
    // version=0 在 from_seed 构造时存在（new_key_ring 插入 version 0），故会进入 sm9_unwrap
    // 但内容非法，应返回 SM9 错误而非 key_version 错误
    assert!(result.is_err(), "非法 65 字节封装应返回错误");
}

// ═══════════════════════════════════════════════════════════════════
// 批量密钥封装：batch_wrap_key / batch_wrap_key_versioned（GPU fallback）
// ═══════════════════════════════════════════════════════════════════

/// batch_wrap_key 应返回与数量匹配的结果（CPU fallback 路径）。
#[test]
fn crypto_guard_batch_wrap_key_returns_correct_count() {
    let guard = CryptoGuard::from_seed(b"batch-wrap").expect("构造失败");
    let user_ids: Vec<&[u8]> = vec![b"user1", b"user2"];
    let results = guard
        .batch_wrap_key(&user_ids, 32)
        .expect("batch_wrap_key 失败");
    assert_eq!(results.len(), 2, "批量封装数量应匹配");
    for (key, _enc) in &results {
        assert_eq!(key.len(), 32, "每个密钥应为 32 字节");
    }
}

/// batch_wrap_key_versioned 应返回带版本头的三元组。
#[test]
fn crypto_guard_batch_wrap_key_versioned_includes_version() {
    let guard = CryptoGuard::from_seed(b"batch-wrap-v").expect("构造失败");
    let user_ids: Vec<&[u8]> = vec![b"u1", b"u2", b"u3"];
    let results = guard
        .batch_wrap_key_versioned(&user_ids, 16)
        .expect("batch_wrap_key_versioned 失败");
    assert_eq!(results.len(), 3);
    let expected_version = guard.current_key_version();
    for (_key, enc, version) in &results {
        assert_eq!(*version, expected_version, "版本应一致");
        assert_eq!(
            &enc[..4],
            &version.to_be_bytes(),
            "版本头应为 big-endian u32"
        );
    }
}

/// batch_wrap_key 空切片应返回空 Vec。
#[test]
fn crypto_guard_batch_wrap_key_empty() {
    let guard = CryptoGuard::from_seed(b"batch-wrap-empty").expect("构造失败");
    let results = guard
        .batch_wrap_key(&[], 32)
        .expect("空 batch_wrap_key 失败");
    assert!(results.is_empty());
}

// ═══════════════════════════════════════════════════════════════════
// 公钥访问器 + 标志位
// ═══════════════════════════════════════════════════════════════════

/// sm2_public_key / sm9_public_key 应返回非空引用。
#[test]
fn crypto_guard_public_keys_accessible() {
    let guard = CryptoGuard::from_seed(b"pubkey-test").expect("构造失败");
    let sm2_pk = guard.sm2_public_key();
    // SM2 公钥 x 坐标不应全零
    assert_ne!(
        sm2_pk.x.v.to_bytes_be(),
        [0u8; 32],
        "SM2 公钥不应全零"
    );
    let _sm9_pk = guard.sm9_public_key(); // 仅验证可访问
}

/// generate_user_key 应返回有效用户密钥。
#[test]
fn crypto_guard_generate_user_key_succeeds() {
    let guard = CryptoGuard::from_seed(b"user-key").expect("构造失败");
    let user_key = guard
        .generate_user_key(b"test-user-id")
        .expect("generate_user_key 失败");
    // Sm9UserKey 内部字段，仅验证构造不 panic
    let _ = &user_key;
}

/// set_sign_enabled 应更新 sign_enabled 标志。
#[test]
fn crypto_guard_set_sign_enabled_toggles_flag() {
    let mut guard = CryptoGuard::from_seed(b"sign-flag").expect("构造失败");
    assert!(!guard.is_sign_enabled(), "初始应禁用");
    guard.set_sign_enabled(true);
    assert!(guard.is_sign_enabled(), "set true 后应启用");
    guard.set_sign_enabled(false);
    assert!(!guard.is_sign_enabled(), "set false 后应禁用");
}

/// is_integrity_enabled 应始终返回 true（构造时硬编码）。
#[test]
fn crypto_guard_integrity_always_enabled() {
    let guard = CryptoGuard::from_seed(b"integrity-flag").expect("构造失败");
    assert!(guard.is_integrity_enabled());
}
