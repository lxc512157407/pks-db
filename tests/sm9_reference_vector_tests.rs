//! SM9 外部参考向量测试（Plan 16 S16.3 第一批）
//!
//! 第一批先选“可直接从公开示例提取”的确定性向量，不依赖 openHiTLS。
//! 目标是先验证小初高基础题：固定主私钥 + 固定 ID → 用户私钥点是否一致。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::sm9::hash::hash_to_scalar;
use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Signature, g2_generator, sm9_pairing};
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

fn fp12_to_reference_bytes(g: &pks_db::crypto::field::Fp12) -> Vec<u8> {
    let mut out = Vec::with_capacity(384);
    out.extend_from_slice(&g.a.a.a.v.to_bytes_be());
    out.extend_from_slice(&g.a.a.b.v.to_bytes_be());
    out.extend_from_slice(&g.a.b.a.v.to_bytes_be());
    out.extend_from_slice(&g.a.b.b.v.to_bytes_be());
    out.extend_from_slice(&g.a.c.a.v.to_bytes_be());
    out.extend_from_slice(&g.a.c.b.v.to_bytes_be());
    out.extend_from_slice(&g.b.a.a.v.to_bytes_be());
    out.extend_from_slice(&g.b.a.b.v.to_bytes_be());
    out.extend_from_slice(&g.b.b.a.v.to_bytes_be());
    out.extend_from_slice(&g.b.b.b.v.to_bytes_be());
    out.extend_from_slice(&g.b.c.a.v.to_bytes_be());
    out.extend_from_slice(&g.b.c.b.v.to_bytes_be());
    out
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
    let h = hash_to_scalar(&z, &curve.n).expect("H2 应成功");
    assert_eq!(
        h,
        u256_hex("823c4b21e4bd2dfe1ed92c606653e996668563152fc33f55d7bfbb9bd9705adb")
    );
}

///
/// **Appendix A 签名向量暂未落地说明**：
///
/// `emmansun/gmsm` Appendix A 样例的签名挑战 `h` 由 `H2(M || w)` 计算，
/// 而当前 [`sign.rs`](../src/crypto/sm9/sign.rs) 签名/验签路径使用 `H2(ID || M || w)`。
/// 该差异属于待确认/待修复的合规项，因此 Appendix A `h/S` 向量暂不作为通过性测试。
/// 修复方向见 [`plans/plan16.md`](../plans/plan16.md) S16.1。
#[test]
fn gm_sm9_sign_user_private_key_alice_matches_reference_point() {
    let ks = hex_to_bytes("000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4");
    let master =
        Sm9MasterKey::from_private_key(&ks).expect("固定签名主私钥应可构造 SM9 master key");

    let user = master
        .generate_user_key(b"Alice")
        .expect("固定 ID 应可导出用户私钥");

    assert_eq!(
        user.private_key.x.v,
        u256_hex("A5702F05CF1315305E2D6EB64B0DEB923DB1A0BCF0CAFF90523AC8754AA69820"),
        "Alice 签名用户私钥 ds.x 应匹配 gm-sm9 参考向量"
    );
    assert_eq!(
        user.private_key.y.v,
        u256_hex("78559A844411F9825C109F5EE3F52D720DD01785392A727BB1556952B2B013D3"),
        "Alice 签名用户私钥 ds.y 应匹配 gm-sm9 参考向量"
    );
}

/// 来自 sm9_core docs.rs 示例：`e(P1, [ks]P2)^r` 的 GT 序列化结果应匹配参考值。
///
/// 这条测试直接覆盖 Plan 20 优化最多的配对/final-exp/GT 幂路径。sm9_core API 文档写作
/// `pairing(G1::one(), pub_s).pow(r)`；本项目的 `sm9_pairing(P1, Ppub)` 参数顺序等价。
#[test]
fn sm9_core_pairing_pow_matches_reference_gt_bytes() {
    let curve = Sm9Curve::params();
    let ks = u256_hex("000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4");
    let r = u256_hex("00033C8616B06704813203DFD00965022ED15975C662337AED648835DC4B1CBE");

    let p1_base = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let p1 = pks_db::crypto::sm9::scalar_mul_ec_public(&U256::ONE, &p1_base);
    let p2 = g2_generator(&curve);
    let ppub = ec2_scalar_mul(&ks, &p2, &curve);
    let g = sm9_pairing(&p1, &ppub, &curve).pow(&r);

    let expected = hex_to_bytes(
        "81377B8F DBC2839B 4FA2D0E0 F8AA6853 BBBE9E9C 4099608F 8612C607 8ACD7563
         815AEBA2 17AD502D A0F48704 CC73CABB 3C06209B D87142E1 4CBD99E8 BCA1680F
         30DADC5C D9E207AE E32209F6 C3CA3EC0 D800A1A4 2D33C731 53DED47C 70A39D2E
         8EAF5D17 9A1836B3 59A9D1D9 BFC19F2E FCDB8293 28620962 BD3FDF15 F2567F58
         A543D256 09AE9439 20679194 ED30328B B33FD156 60BDE485 C6B79A7B 32B01398
         3F012DB0 4BA59FE8 8DB88932 1CC2373D 4C0C35E8 4F7AB1FF 33679BCA 575D6765
         4F8624EB 435B838C CA77B2D0 347E65D5 E4696441 2A096F41 50D8C5ED E5440DDF
         0656FCB6 63D24731 E8029218 8A2471B8 B68AA993 89926849 9D23C897 55A1A897
         44643CEA D40F0965 F28E1CD2 895C3D11 8E4F65C9 A0E3E741 B6DD52C0 EE2D25F5
         898D6084 8026B7EF B8FCC1B2 442ECF07 95F8A81C EE99A624 8F294C82 C90D26BD
         6A814AAF 475F128A EF43A128 E37F8015 4AE6CB92 CAD7D150 1BAE30F7 50B3A9BD
         1F96B08E 97997363 91131470 5BFB9A9D BB97F755 53EC90FB B2DDAE53 C8F68E42",
    );

    assert_eq!(fp12_to_reference_bytes(&g), expected);
}
