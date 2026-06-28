//! SM2 key.rs 补充覆盖率测试（Part 2）
//!
//! 既有 `crypto_sm2_key_coverage_tests.rs` 覆盖 generate / from_private_key /
//! export / compute_za。本文件补充剩余 public API：
//! - from_public_key_bytes（含 3 类错误路径 + 不在曲线上）
//! - za_default / one_plus_d_inv / neg_d / p_table_8bit（缓存初始化 + 正确性）
//! - verify（合法 / 篡改消息 / 篡改签名 / 错密钥对）
//! - batch_sign / batch_verify_same_pubkey（含空 / 长度不匹配 / 含 r=0 回退）

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};

// SM2 GB/T 32918.2-2016 默认用户标识
const DEFAULT_ID: &[u8] = b"1234567812345678";

// ===========================================================================
// from_public_key_bytes
// ===========================================================================

/// 合法公钥导出后经 from_public_key_bytes 恢复，公钥字段应一致，私钥应为零。
#[test]
fn from_public_key_bytes_roundtrips_exported_key() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let pub_bytes = kp.export_public_key();

    // Act
    let restored = Sm2KeyPair::from_public_key_bytes(&pub_bytes).expect("导入应成功");

    // Assert — 公钥坐标完全一致；导入版私钥为 ZERO（仅含公钥）
    assert_eq!(
        restored.export_public_key(),
        pub_bytes,
        "恢复的公钥应与导出的一致"
    );
    assert_eq!(
        restored.export_private_key(),
        [0u8; 32],
        "from_public_key_bytes 导入的密钥对应私钥为零"
    );
}

/// 空字节输入应被拒绝（长度 != 65）。
#[test]
fn from_public_key_bytes_rejects_empty() {
    let result = Sm2KeyPair::from_public_key_bytes(&[]);
    assert!(result.is_err(), "空字节应被拒绝");
}

/// 64 字节输入应被拒绝（缺首字节 0x04）。
#[test]
fn from_public_key_bytes_rejects_too_short() {
    let bytes = [0u8; 64];
    let result = Sm2KeyPair::from_public_key_bytes(&bytes);
    assert!(result.is_err(), "64 字节应被拒绝");
}

/// 66 字节输入应被拒绝（长度 != 65）。
#[test]
fn from_public_key_bytes_rejects_too_long() {
    let bytes = [0u8; 66];
    let result = Sm2KeyPair::from_public_key_bytes(&bytes);
    assert!(result.is_err(), "66 字节应被拒绝");
}

/// 压缩格式首字节 0x02 应被拒绝。
#[test]
fn from_public_key_bytes_rejects_compressed_prefix() {
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let mut bytes = kp.export_public_key();
    bytes[0] = 0x02; // 压缩格式

    let result = Sm2KeyPair::from_public_key_bytes(&bytes);
    assert!(result.is_err(), "压缩格式首字节 0x02 应被拒绝");
}

/// 混合格式首字节 0x06 应被拒绝。
#[test]
fn from_public_key_bytes_rejects_hybrid_prefix() {
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let mut bytes = kp.export_public_key();
    bytes[0] = 0x06; // 混合格式

    let result = Sm2KeyPair::from_public_key_bytes(&bytes);
    assert!(result.is_err(), "混合格式首字节 0x06 应被拒绝");
}

/// 点不在 SM2 曲线上应被拒绝（翻转 y 最低字节，概率上破坏曲线方程）。
#[test]
fn from_public_key_bytes_rejects_point_not_on_curve() {
    // Arrange — 取合法公钥，翻转 y 末字节得到 (x, y') 极可能不在曲线上
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let mut bad = kp.export_public_key();
    bad[64] ^= 0x01;

    // Act
    let result = Sm2KeyPair::from_public_key_bytes(&bad);

    // Assert
    assert!(
        result.is_err(),
        "篡改 y 坐标后的点不在曲线上，应被拒绝"
    );
}

// ===========================================================================
// za_default（L2 缓存 + 与 compute_za 一致性）
// ===========================================================================

/// za_default 首次调用应返回 32 字节，二次调用应命中缓存返回相同引用。
#[test]
fn za_default_caches_and_returns_32_bytes() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let za1 = kp.za_default().expect("首次应成功");
    let za2 = kp.za_default().expect("二次应成功");

    // Assert — 缓存命中：两次返回相同指针
    assert_eq!(za1.len(), 32, "ZA 应为 32 字节");
    assert_eq!(za1.as_ptr(), za2.as_ptr(), "二次调用应命中缓存返回同址");
}

/// za_default 应等于 compute_za(public_key, DEFAULT_ID)（标准 ID 一致性）。
#[test]
fn za_default_matches_compute_za_with_default_id() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let cached = kp.za_default().expect("缓存版本应成功");
    let manual = pks_db::crypto::sm2::compute_za(&kp.public_key, DEFAULT_ID)
        .expect("compute_za 应成功");

    // Assert
    assert_eq!(cached.as_slice(), manual.as_slice(), "缓存 ZA 应等于标准 ID 的 compute_za");
}

// ===========================================================================
// one_plus_d_inv（缓存 + 模逆正确性）
// ===========================================================================

/// one_plus_d_inv 应满足 (1+d) * inv ≡ 1 (mod n)，二次调用返回相同引用。
#[test]
fn one_plus_d_inv_satisfies_modinv_invariant() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let curve = Sm2Curve::params();
    let one_plus_d = U256::ONE.add_mod(&kp.private_key, &curve.n);

    // Act
    let inv = kp.one_plus_d_inv();
    let inv2 = kp.one_plus_d_inv();
    let product = one_plus_d.mul_mod(inv, &curve.n);

    // Assert
    assert_eq!(product, U256::ONE, "(1+d) * (1+d)^-1 mod n 应等于 1");
    assert_eq!(
        inv as *const U256, inv2 as *const U256,
        "二次调用应命中缓存返回同址"
    );
}

// ===========================================================================
// neg_d（缓存 + 模加正确性）
// ===========================================================================

/// neg_d 应满足 d + neg_d ≡ 0 (mod n)，二次调用返回相同引用。
#[test]
fn neg_d_satisfies_d_plus_negd_is_zero_mod_n() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let curve = Sm2Curve::params();

    // Act
    let neg_d = kp.neg_d();
    let neg_d2 = kp.neg_d();
    let sum = kp.private_key.add_mod(neg_d, &curve.n);

    // Assert
    assert_eq!(sum, U256::ZERO, "d + (-d) mod n 应等于 0");
    assert_eq!(
        neg_d as *const U256, neg_d2 as *const U256,
        "二次调用应命中缓存返回同址"
    );
}

// ===========================================================================
// p_table_8bit（8-bit comb 表形状 + 索引 0/1 + 缓存）
// ===========================================================================

/// p_table_8bit 应返回 256 长度数组，索引 0 为无穷远点（[0;4]），索引 1 为公钥坐标。
#[test]
fn p_table_8bit_has_correct_shape_and_first_two_entries() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let expected_x = kp.public_key.x.v.words;
    let expected_y = kp.public_key.y.v.words;

    // Act
    let (xs, ys) = kp.p_table_8bit();

    // Assert
    assert_eq!(xs.len(), 256, "xs 应为 256 长度");
    assert_eq!(ys.len(), 256, "ys 应为 256 长度");
    assert_eq!(xs[0], [0u64; 4], "索引 0 应为无穷远点（x=0）");
    assert_eq!(ys[0], [0u64; 4], "索引 0 应为无穷远点（y=0）");
    assert_eq!(xs[1], expected_x, "索引 1 应为公钥 X 坐标");
    assert_eq!(ys[1], expected_y, "索引 1 应为公钥 Y 坐标");
}

/// p_table_8bit 二次调用应命中缓存返回相同引用。
#[test]
fn p_table_8bit_caches_on_second_call() {
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let (xs1, ys1) = kp.p_table_8bit();
    let (xs2, ys2) = kp.p_table_8bit();
    assert_eq!(xs1.as_ptr(), xs2.as_ptr(), "xs 二次调用应命中缓存");
    assert_eq!(ys1.as_ptr(), ys2.as_ptr(), "ys 二次调用应命中缓存");
}

/// p_table_8bit 中索引 i 对应 i*P 的 X 坐标（与 scalar_mul 交叉验证）。
#[test]
fn p_table_8bit_index_matches_scalar_mul_at_small_indices() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let curve = Sm2Curve::params();
    let (xs, _ys) = kp.p_table_8bit();

    // 抽样验证：2*P 和 3*P 的 x 坐标应与 scalar_mul 一致（或为 [0;4] 表示无穷远）
    for &i in &[2u16, 3u16] {
        // 构造 U256 表示小整数 i（i < 256 时只需末字节）
        let mut k_bytes = [0u8; 32];
        k_bytes[31] = i as u8;
        let k = U256::from_bytes_be(&k_bytes).expect("k 构造应成功");
        let expected_pt = curve.scalar_mul(&k, &kp.public_key);
        // Act — 读取查表结果
        let table_x = xs[i as usize];
        if expected_pt.infinity {
            assert_eq!(table_x, [0u64; 4], "i*P 为无穷远点时 table[{i}] 应为 0");
        } else {
            assert_eq!(
                table_x, expected_pt.x.v.words,
                "table[{i}] 应等于 {i}*P 的 X 坐标"
            );
        }
    }
}

// ===========================================================================
// verify（含缓存路径）
// ===========================================================================

/// 合法签名经 keypair.verify 应返回 true。
#[test]
fn verify_accepts_valid_signature() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msg = b"hello sm2";
    let sig = Sm2Signature::sign(&kp, msg).expect("签名应成功");

    // Act
    let ok = kp.verify(msg, &sig);

    // Assert
    assert!(ok, "合法签名应验签通过");
}

/// 篡改消息后 verify 应返回 false。
#[test]
fn verify_rejects_tampered_message() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let sig = Sm2Signature::sign(&kp, b"original").expect("签名应成功");

    // Act
    let ok = kp.verify(b"tampered", &sig);

    // Assert
    assert!(!ok, "篡改消息应验签失败");
}

/// 篡改签名 r 后 verify 应返回 false。
#[test]
fn verify_rejects_tampered_signature_r() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msg = b"msg";
    let mut sig = Sm2Signature::sign(&kp, msg).expect("签名应成功");
    // 翻转 r 最低 bit 构造非法签名
    let mut r_bytes = sig.r.to_bytes_be();
    r_bytes[31] ^= 0x01;
    sig.r = U256::from_bytes_be(&r_bytes).expect("r 构造应成功");

    // Act
    let ok = kp.verify(msg, &sig);

    // Assert
    assert!(!ok, "篡改 r 应验签失败");
}

/// 用不同密钥对验签应返回 false。
#[test]
fn verify_rejects_wrong_keypair() {
    // Arrange
    let kp1 = Sm2KeyPair::generate().expect("kp1 应成功");
    let kp2 = Sm2KeyPair::generate().expect("kp2 应成功");
    let msg = b"cross verify";
    let sig = Sm2Signature::sign(&kp1, msg).expect("签名应成功");

    // Act
    let ok = kp2.verify(msg, &sig);

    // Assert
    assert!(!ok, "用其他密钥对应验签失败");
}

// ===========================================================================
// batch_sign / batch_verify_same_pubkey
// ===========================================================================

/// batch_sign 应产出可独立验签的签名，签名数量等于消息数量。
#[test]
fn batch_sign_produces_individually_valid_signatures() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msgs: Vec<&[u8]> = vec![b"msg-a", b"msg-b", b"msg-c"];

    // Act
    let sigs = kp.batch_sign(&msgs).expect("批量签名应成功");

    // Assert — 数量一致，每个签名可独立验证
    assert_eq!(sigs.len(), msgs.len(), "签名数量应等于消息数量");
    for (i, sig) in sigs.iter().enumerate() {
        assert!(
            kp.verify(msgs[i], sig),
            "第 {i} 个批量签名应独立验签通过"
        );
    }
}

/// batch_verify_same_pubkey 对全部合法签名应返回全 true。
#[test]
fn batch_verify_same_pubkey_all_valid_returns_all_true() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msgs: Vec<&[u8]> = vec![b"m1", b"m2", b"m3", b"m4"];
    let sigs = kp.batch_sign(&msgs).expect("批量签名应成功");

    // Act
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert
    assert_eq!(results, vec![true, true, true, true], "全合法应全 true");
}

/// batch_verify_same_pubkey 空输入应返回空 vec（L334 短路）。
#[test]
fn batch_verify_same_pubkey_empty_returns_empty_vec() {
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let results = kp.batch_verify_same_pubkey(&[], &[]);
    assert!(results.is_empty(), "空输入应返回空 vec");
}

/// batch_verify_same_pubkey 消息与签名长度不匹配应返回空 vec（L334 短路）。
#[test]
fn batch_verify_same_pubkey_length_mismatch_returns_empty_vec() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msgs: Vec<&[u8]> = vec![b"m1", b"m2"];
    let sigs = kp.batch_sign(&[b"m1"]).expect("签名 1 条");

    // Act — msgs=2 但 sigs=1
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert
    assert!(results.is_empty(), "长度不匹配应返回空 vec");
}

/// batch_verify_same_pubkey 含篡改签名应使对应位置返回 false（批量优化路径）。
#[test]
fn batch_verify_same_pubkey_with_tampered_returns_false_at_index() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msgs: Vec<&[u8]> = vec![b"good-1", b"good-2", b"bad"];
    let mut sigs = kp.batch_sign(&msgs).expect("批量签名应成功");
    // 篡改第 3 个签名的 r，使其无效
    let mut r_bytes = sigs[2].r.to_bytes_be();
    r_bytes[31] ^= 0x01;
    sigs[2].r = U256::from_bytes_be(&r_bytes).expect("r 应成功");

    // Act
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert — 前 2 个 true，第 3 个 false
    assert_eq!(results.len(), 3);
    assert!(results[0], "第 0 个合法签名应 true");
    assert!(results[1], "第 1 个合法签名应 true");
    assert!(!results[2], "第 2 个篡改签名应 false");
}

/// batch_verify_same_pubkey 含 r=0 非法签名应返回 false（verify_with_za_and_p_table 内部 L288 拒绝 r=0）。
#[test]
fn batch_verify_same_pubkey_with_r_zero_returns_false() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let good_msgs: Vec<&[u8]> = vec![b"valid-1", b"valid-2"];
    let good_sigs = kp.batch_sign(&good_msgs).expect("合法签名");
    // 构造第 3 条 r=0 的非法签名（触发 any_invalid 分支）
    let invalid_sig = Sm2Signature {
        r: U256::ZERO,
        s: U256::ONE,
    };
    let msgs: Vec<&[u8]> = vec![b"valid-1", b"valid-2", b"invalid"];
    let sigs = vec![good_sigs[0].clone(), good_sigs[1].clone(), invalid_sig];

    // Act
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert — 非法签名（r=0）由内部 verify 拒绝，前 2 个合法签名 true
    assert_eq!(results.len(), 3, "应返回全部 3 个结果");
    assert!(results[0], "第 0 个合法签名应 true");
    assert!(results[1], "第 1 个合法签名应 true");
    assert!(!results[2], "r=0 非法签名应 false");
}

/// batch_verify_same_pubkey 含 s=0 非法签名应返回 false。
#[test]
fn batch_verify_same_pubkey_with_s_zero_returns_false() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let good_sig = Sm2Signature::sign(&kp, b"good").expect("合法签名");
    let invalid_sig = Sm2Signature {
        r: U256::ONE,
        s: U256::ZERO,
    };
    let msgs: Vec<&[u8]> = vec![b"good", b"bad"];
    let sigs = vec![good_sig, invalid_sig];

    // Act
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert
    assert_eq!(results.len(), 2);
    assert!(results[0], "合法签名应 true");
    assert!(!results[1], "s=0 非法签名应 false");
}

/// batch_verify_same_pubkey 含 r≥n 非法签名应返回 false。
#[test]
fn batch_verify_same_pubkey_with_r_ge_n_returns_false() {
    // Arrange — r = n（阶），不满足 r < n
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let curve = Sm2Curve::params();
    let good_sig = Sm2Signature::sign(&kp, b"ok").expect("合法签名");
    let invalid_sig = Sm2Signature {
        r: curve.n, // r == n 不满足 r < n（L355 !sig.r.lt(&curve.n)）
        s: U256::ONE,
    };
    let msgs: Vec<&[u8]> = vec![b"ok", b"bad"];
    let sigs = vec![good_sig, invalid_sig];

    // Act
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert
    assert_eq!(results.len(), 2);
    assert!(results[0]);
    assert!(!results[1], "r≥n 应被判定非法");
}

/// batch_verify_same_pubkey 含 t=0（r+s≡0 mod n）应返回 false。
#[test]
fn batch_verify_same_pubkey_with_t_zero_returns_false() {
    // Arrange — 构造 r + s ≡ 0 mod n，即 s = n - r，则 t = r + s = n ≡ 0
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let curve = Sm2Curve::params();
    let r = U256::ONE;
    let s = curve.n.sub_mod(&r, &curve.n); // s = n - 1，则 r + s = n ≡ 0 mod n
    // 注意 r=1, s=n-1 都 < n 且非零，但 t = 1 + (n-1) = n ≡ 0
    let t_zero_sig = Sm2Signature { r, s };
    let good_sig = Sm2Signature::sign(&kp, b"good").expect("合法签名");
    let msgs: Vec<&[u8]> = vec![b"good", b"t-zero"];
    let sigs = vec![good_sig, t_zero_sig];

    // Act
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);

    // Assert — t=0 由内部 verify 拒绝（L307-309）
    assert_eq!(results.len(), 2);
    assert!(results[0], "合法签名应 true");
    assert!(!results[1], "t=0 签名应 false");
}
