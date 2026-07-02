//! SM9-CP-ABE 集成测试
//!
//! 验证 CP-ABE 密文策略属性基加密的正确性。
//! 测试维度：roundtrip、属性满足/不足、多用户隔离、密钥分离。
//!
//! 参见 docs/sm9_cp_abe_research.md §5.3 测试计划

use pks_db::crypto::sm9::cp_abe::{
    CpAbeMasterKey, cp_abe_decrypt, cp_abe_encrypt,
};

/// 基本 roundtrip：setup → keygen → encrypt → decrypt，对称密钥一致
#[test]
fn cp_abe_roundtrip_single_attribute() {
    // Arrange — 主密钥 + 策略
    let master = CpAbeMasterKey::setup().expect("CP-ABE setup");
    let pk = master.public_key();
    let policy = vec!["dept_security".to_string()];

    // 用户拥有该属性
    let user_key = master
        .keygen(&["dept_security".to_string()])
        .expect("keygen");

    // Act — 加密 + 解密
    let (enc_key, ct) = cp_abe_encrypt(&pk, &policy, 32).expect("encrypt");
    let dec_key = cp_abe_decrypt(&user_key, &ct, 32).expect("decrypt");

    // Assert — 对称密钥一致
    assert_eq!(enc_key, dec_key, "CP-ABE roundtrip：加解密对称密钥应一致");
    assert_eq!(enc_key.len(), 32, "密钥长度应为 32 字节");
}

/// 多属性 AND 门：用户拥有全部策略属性 → 解密成功
#[test]
fn cp_abe_and_gate_all_attributes_satisfied() {
    let master = CpAbeMasterKey::setup().expect("setup");
    let pk = master.public_key();
    let policy = vec![
        "dept_security".to_string(),
        "level_topsecret".to_string(),
        "clearance_5".to_string(),
    ];

    // 用户拥有全部 3 个属性
    let user_key = master
        .keygen(&[
            "dept_security".to_string(),
            "level_topsecret".to_string(),
            "clearance_5".to_string(),
            "extra_attr".to_string(), // 用户可有多余属性
        ])
        .expect("keygen");

    let (enc_key, ct) = cp_abe_encrypt(&pk, &policy, 16).expect("encrypt");
    let dec_key = cp_abe_decrypt(&user_key, &ct, 16).expect("decrypt");

    assert_eq!(enc_key, dec_key, "AND 门全满足应解密成功");
}

/// AND 门：用户缺少一个策略属性 → 解密失败
#[test]
fn cp_abe_and_gate_missing_attribute_fails() {
    let master = CpAbeMasterKey::setup().expect("setup");
    let pk = master.public_key();
    let policy = vec![
        "dept_security".to_string(),
        "level_topsecret".to_string(),
    ];

    // 用户只有 1 个属性，缺 level_topsecret
    let user_key = master
        .keygen(&["dept_security".to_string()])
        .expect("keygen");

    let (_enc_key, ct) = cp_abe_encrypt(&pk, &policy, 32).expect("encrypt");

    // Act — 解密应失败
    let result = cp_abe_decrypt(&user_key, &ct, 32);

    // Assert
    assert!(
        result.is_err(),
        "用户缺少策略属性时解密应失败"
    );
}

/// 多用户隔离：用户 A 的密钥不能解密发给用户 B 属性集的密文
/// （当 B 的属性集不满足 A 的策略时）
#[test]
fn cp_abe_cross_user_isolation() {
    let master = CpAbeMasterKey::setup().expect("setup");
    let pk = master.public_key();

    // 用户 A：security 部门
    let key_a = master
        .keygen(&["dept_security".to_string()])
        .expect("keygen A");

    // 用户 B：finance 部门
    let key_b = master
        .keygen(&["dept_finance".to_string()])
        .expect("keygen B");

    // 给 security 部门加密
    let policy = vec!["dept_security".to_string()];
    let (enc_key, ct) = cp_abe_encrypt(&pk, &policy, 32).expect("encrypt");

    // 用户 A 能解密
    let dec_a = cp_abe_decrypt(&key_a, &ct, 32).expect("decrypt A");
    assert_eq!(enc_key, dec_a, "用户 A 应能解密其部门的密文");

    // 用户 B 不能解密（属性不匹配）
    let result_b = cp_abe_decrypt(&key_b, &ct, 32);
    assert!(result_b.is_err(), "用户 B 不应能解密 security 部门的密文");
}

/// 不同 master key 的密文/密钥不互通
#[test]
fn cp_abe_different_master_keys_isolated() {
    let master1 = CpAbeMasterKey::setup().expect("setup 1");
    let master2 = CpAbeMasterKey::setup().expect("setup 2");

    let pk1 = master1.public_key();
    let attr = "dept_security".to_string();

    // 用 master1 加密，用 master2 的用户密钥解密 → 应失败
    let key1 = master1.keygen(&[attr.clone()]).expect("keygen 1");
    let key2 = master2.keygen(&[attr.clone()]).expect("keygen 2");

    let policy = vec![attr];
    let (enc_key, ct) = cp_abe_encrypt(&pk1, &policy, 32).expect("encrypt");

    // master1 的密钥能解密
    let dec1 = cp_abe_decrypt(&key1, &ct, 32).expect("decrypt with key1");
    assert_eq!(enc_key, dec1, "同一 master 的密钥应能解密");

    // master2 的密钥不能解密（属性份 D_i 含不同 master 的 α）
    // 注：由于 AND 门第一个属性配对就会产生不同的 Y^s，KDF 输出不同
    let dec2_result = cp_abe_decrypt(&key2, &ct, 32);
    // 可能解密"成功"但密钥错误（配对运算不报错，只是结果不一致）
    // 或因一致性验证失败而报错
    match dec2_result {
        Ok(dec2) => {
            assert_ne!(
                enc_key, dec2,
                "不同 master key 的解密结果应与加密密钥不同"
            );
        }
        Err(_) => {
            // 一致性验证拦截——也是正确行为
        }
    }
}

/// 空策略应报错
#[test]
fn cp_abe_empty_policy_rejected() {
    let master = CpAbeMasterKey::setup().expect("setup");
    let pk = master.public_key();

    let result = cp_abe_encrypt(&pk, &[], 32);
    assert!(result.is_err(), "空策略应被拒绝");
}

/// 多次加密产生不同密文（随机数 s 不同），但都能正确解密
#[test]
fn cp_abe_multiple_encryptions_different_ciphertexts() {
    let master = CpAbeMasterKey::setup().expect("setup");
    let pk = master.public_key();
    let policy = vec!["attr_x".to_string()];
    let user_key = master.keygen(&policy).expect("keygen");

    let (k1, ct1) = cp_abe_encrypt(&pk, &policy, 32).expect("encrypt 1");
    let (k2, ct2) = cp_abe_encrypt(&pk, &policy, 32).expect("encrypt 2");

    // 锚点 C_0 应不同（s 不同）
    assert_ne!(
        ct1.c0.x, ct2.c0.x,
        "不同加密的锚点 C_0 应不同（随机数 s 不同）"
    );

    // 两个密文都能解密
    let d1 = cp_abe_decrypt(&user_key, &ct1, 32).expect("decrypt 1");
    let d2 = cp_abe_decrypt(&user_key, &ct2, 32).expect("decrypt 2");
    assert_eq!(k1, d1, "密文 1 roundtrip");
    assert_eq!(k2, d2, "密文 2 roundtrip");
}

/// 较大属性集（5 个属性 AND 门）
#[test]
fn cp_abe_large_attribute_set_and_gate() {
    let master = CpAbeMasterKey::setup().expect("setup");
    let pk = master.public_key();

    let policy: Vec<String> = (0..5)
        .map(|i| format!("attr_{i}"))
        .collect();

    // 用户拥有全部 5 个属性
    let user_key = master.keygen(&policy).expect("keygen");

    let (enc_key, ct) = cp_abe_encrypt(&pk, &policy, 32).expect("encrypt");
    let dec_key = cp_abe_decrypt(&user_key, &ct, 32).expect("decrypt");

    assert_eq!(enc_key, dec_key, "5 属性 AND 门应正确 roundtrip");
    assert_eq!(ct.c_components.len(), 5, "密文应有 5 个属性份");
}
