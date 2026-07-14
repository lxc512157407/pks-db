//! crypto::sm3 KAT（已知答案）测试（铁律 29 阶段 2 crypto 加固）
//! 国标 GM/T 0004-2012 附录 A 标准测试向量。crypto 模块阶段 3 豁免，KAT + proptest 群律替代。

use pks_db::crypto::sm3::Sm3Hash;

/// GM/T 0004-2012 附录 A.1：sm3("abc")
const SM3_ABC: [u8; 32] = [
    0x66, 0xC7, 0xF0, 0xF4, 0x62, 0xEE, 0xED, 0xD9, 0xD1, 0xF2, 0xD4, 0x6B, 0xDC, 0x10, 0xE4, 0xE2,
    0x41, 0x67, 0xC4, 0x87, 0x5C, 0xF2, 0xF7, 0xA2, 0x29, 0x7D, 0xA0, 0x2B, 0x8F, 0x4B, 0xA8, 0xE0,
];

#[test]
fn sm3_kat_standard_abc_vector() {
    // 国标 A.1：消息 "abc" 的杂凑值
    assert_eq!(Sm3Hash::hash(b"abc"), SM3_ABC);
}

#[test]
fn sm3_output_is_32_bytes() {
    // 输出定长 32 字节（256-bit）
    assert_eq!(Sm3Hash::hash(b"").len(), 32);
    assert_eq!(Sm3Hash::hash(b"any length message here").len(), 32);
}

#[test]
fn sm3_is_deterministic() {
    // 相同输入 → 相同输出
    assert_eq!(Sm3Hash::hash(b"abc"), Sm3Hash::hash(b"abc"));
    // 不同输入 → 不同输出（avalanche）
    assert_ne!(Sm3Hash::hash(b"abc"), Sm3Hash::hash(b"abd"));
}

#[test]
fn sm3_update_then_finalize_matches_one_shot() {
    // 分块 update+finalize 与一次性 hash 一致
    let one_shot = Sm3Hash::hash(b"hello world");
    let mut h = Sm3Hash::new();
    h.update(b"hello ");
    h.update(b"world");
    assert_eq!(h.finalize(), one_shot);
}
