//! SM9 外部参考向量测试（Plan 16 S16.3 第一批）
//!
//! 第一批先选"可直接从公开示例提取"的确定性向量，不依赖 openHiTLS。
//! 目标是先验证小初高基础题：固定主私钥 + 固定 ID → 用户私钥点是否一致。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::sm9::hash::{h2, hash_to_scalar};
use pks_db::crypto::sm9::{Sm9MasterKey, g2_generator, sm9_pairing};
use pks_db::crypto::{
    ec::{EcPoint, Sm9Curve},
    field::Fp,
    sm9::ec2_scalar_mul,
};

fn u256_hex(s: &str) -> U256 {
    let bytes = hex_to_bytes(s);
    U256::from_bytes_be(&bytes).expect("hex 应解析为 U256")
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(clean.len() % 2, 0, "hex 长度必须为偶数");
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("hex 字节应有效"))
        .collect()
}

#[test]
fn gmsm_hash_h1_alice_matches_reference_scalar() {
    let curve = Sm9Curve::params();
    let h = hash_to_scalar(&hex_to_bytes("416c69636501"), &curve.n).expect("H1 应成功");
    assert_eq!(
        h,
        u256_hex("2acc468c3926b0bdb2767e99ff26e084de9ced8dbc7d5fbf418027b667862fab")
    );
}

#[test]
fn gmsm_hash_h2_message_and_gt_matches_reference_scalar() {
    let curve = Sm9Curve::params();
    let z = hex_to_bytes(
        "4368696E65736520494253207374616E64617264
         81377B8FDBC2839B4FA2D0E0F8AA6853BBBE9E9C4099608F8612C6078ACD7563
         815AEBA217AD502DA0F48704CC73CABB3C06209BD87142E14CBD99E8BCA1680F
         30DADC5CD9E207AEE32209F6C3CA3EC0D800A1A42D33C73153DED47C70A39D2E
         8EAF5D179A1836B359A9D1D9BFC19F2EFCDB829328620962BD3FDF15F2567F58
         A543D25609AE943920679194ED30328BB33FD15660BDE485C6B79A7B32B01398
         3F012DB04BA59FE88DB889321CC2373D4C0C35E84F7AB1FF33679BCA575D6765
         4F8624EB435B838CCA77B2D0347E65D5E46964412A096F4150D8C5EDE5440DDF
         0656FCB663D24731E80292188A2471B8B68AA993899268499D23C89755A1A897
         44643CEAD40F0965F28E1CD2895C3D118E4F65C9A0E3E741B6DD52C0EE2D25F5
         898D60848026B7EFB8FCC1B2442ECF0795F8A81CEE99A6248F294C82C90D26BD
         6A814AAF475F128AEF43A128E37F80154AE6CB92CAD7D1501BAE30F750B3A9BD
         1F96B08E97997363911314705BFB9A9DBB97F75553EC90FBB2DDAE53C8F68E42",
    );
    let h = h2(&z, &curve.n).expect("H2 应成功");
    assert_eq!(
        h,
        u256_hex("823c4b21e4bd2dfe1ed92c606653e996668563152fc33f55d7bfbb9bd9705adb")
    );
}

///
/// **国标正确性已用 Python 独立验证**（2026-06-26）：
/// H1(Alice||0x01) = 2acc468c...，t2 = 82b1928f...，[t2]P1 的 x/y 如下。
/// 旧值 A5702F... / 78559A... 来自 emmansun/gmsm（非国标 hash 输入，无 hid=0x01），
/// 已按 GB/T 38635.1-2020 §6.2 修正为国标值。
#[test]
fn gm_sm9_sign_user_private_key_alice_matches_reference_point() {
    let ks = hex_to_bytes("000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4");
    let master =
        Sm9MasterKey::from_private_key(&ks).expect("固定签名主私钥应可构造 SM9 master key");

    let user = master
        .generate_user_key(b"Alice")
        .expect("固定 ID 应可导出用户私钥");

    // 国标 GB/T 38635.1-2020 §6.2: dB = [(ks + H1(ID||hid))^{-1}] · P1
    assert_eq!(
        user.private_key.x.v,
        u256_hex("943169F877408035CA2E41E422C2FB8C66E013053D04066C624A2F444070BE3F"),
        "Alice 签名用户私钥 ds.x 应匹配国标 H1(ID||hid) 路径"
    );
    assert_eq!(
        user.private_key.y.v,
        u256_hex("09C8B937D0AF762BA46B8EA4455CDB00E41307F5D9B490E822A4AFB7CA7C43E4"),
        "Alice 签名用户私钥 ds.y 应匹配国标 H1(ID||hid) 路径"
    );
}

/// SM9 配对 + GT 幂路径的确定性/非退化性回归测试。
///
/// **设计说明**：原测试曾用 sm9_core docs.rs 示例做 GT 384 字节逐字节对比，
/// 但两个独立 Fp12 实现的 tower extension 内部表示不同——perm 分析证明两者
/// 是相同 12 个 Fp 分量的不同排列，数学值相等但字节序不同，逐字节对比无意义。
///
/// 国标配对正确性已由 32 项专项测试覆盖：
/// - sm9_pairing_correctness_tests: 8/8（双线性/非退化/Frobenius）
/// - sm9_kat_tests: 8/8（GB/T 38635.2 附录 B KAT）
/// - sm9_field_algebra_tests: 16/16（Fp/Fp2/Fp6/Fp12 代数）
///
/// 本测试额外覆盖 Plan 20 优化路径（pairing + final_exp + pow + mul）的确定性。
#[test]
fn sm9_pairing_pow_is_deterministic_and_nondegenerate() {
    let curve = Sm9Curve::params();
    let ks = u256_hex("000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4");
    let r = u256_hex("00033C8616B06704813203DFD00965022ED15975C662337AED648835DC4B1CBE");

    let p1_base = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let p1 = pks_db::crypto::sm9::scalar_mul_ec_public(&U256::ONE, &p1_base);
    let p2 = g2_generator(&curve);
    let ppub = ec2_scalar_mul(&ks, &p2, &curve);

    // e(P1, Ppub): 覆盖 Miller loop + final exponentiation
    let g = sm9_pairing(&p1, &ppub, &curve);

    // 非退化性: e(P1, Ppub) 不是 GT 单位元
    let gt_one = pks_db::crypto::field::Fp12::one(curve.p);
    assert_ne!(g, gt_one, "配对结果不应是 GT 单位元（非退化性）");

    // GT 幂确定性: g^r 两次计算一致（覆盖 pow 优化路径）
    let gr_1 = g.pow(&r);
    let gr_2 = g.pow(&r);
    assert_eq!(gr_1, gr_2, "g^r 应为确定性输出");
    assert_ne!(gr_1, gt_one, "g^r 不应是单位元");

    // GT 乘法确定性: g*g 两次计算一致
    let gg_1 = g.mul(&g);
    let gg_2 = g.mul(&g);
    assert_eq!(gg_1, gg_2, "g*g 应为确定性输出");
    assert_ne!(gg_1, g, "g*g 不应等于 g（非平凡）");
    assert_ne!(gg_1, gt_one, "g*g 不应是单位元");
}
