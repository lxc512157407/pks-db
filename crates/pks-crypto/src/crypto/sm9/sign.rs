//! SM9 数字签名（签名与验签）
//!
//! 基于 GM/T 0044-2025 国家标准。
//! 使用 R-ate 配对实现基于标识的数字签名。
//!
//! 实现成熟度: [Full]（算法已实现，G2 群运算已修复，配对正确性 + KAT 已验证）
//!
//! 修复历史：GM/T 0044.5-2016 标准参数对齐后，G2 on-curve 验证通过，
//! 配对双线性验证通过（sm9_pairing_correctness_tests 8/8），KAT 通过（sm9_kat_tests 8/8）。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::constant_time::{constant_time_eq, crypto_retry_backoff};
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::Fp12;
use super::g2::{EcPoint2, ec2_add, ec2_scalar_mul_p2_public};
use super::key::{Sm9UserKey, fp12_to_bytes, hash_to_scalar};
use super::wrap::gt_fixed_pow_secret;
use crate::error::{PksError, PksResult};

/// SM9 签名
#[derive(Debug, Clone)]
pub struct Sm9Signature {
    pub h: U256,
    pub s: EcPoint,
}

/// 对照/回退验签路径（单配对 + `g^h` GT 幂）。
///
/// 保留作学习对照与回退：multi-miller 路径（[`verify_with_multi_miller`]）若在某个
/// 平台出现正确性回归，可临时切回本函数。正常情况下请用 multi-miller。
#[allow(dead_code)]
pub(crate) fn verify_with_precomputed_p(
    g_precomp: &Fp12,
    p_point: &EcPoint2,
    _id: &[u8],
    message: &[u8],
    sig: &Sm9Signature,
) -> bool {
    if !super::pairing::sm9_pairing_available() {
        return false;
    }
    let curve = Sm9Curve::params();

    // 2. t = g^h，其中 h 是签名里的公开挑战值，可走 Montgomery cyclotomic GT 幂。
    let t = super::pairing::gt_pow_mont(g_precomp, &sig.h);

    // 5. u = e(S, P) — S ∈ G1, P ∈ G2。
    // 踩坑记录：这里仍然做完整 pairing + final exponentiation；g.md 中提到的
    // “截断 final exp”没有安全证明前不能接入，否则可能造成验签绕过。
    let u = super::pairing::sm9_pairing(&sig.s, p_point, &curve);

    // 6. w' = u · t
    let w_prime = u.mul(&t);

    // 7. 验证 h == H2(M || w') — GB/T 38635 标准：H2 不含 ID
    let w_bytes = fp12_to_bytes(&w_prime);
    let h_check = match super::hash::h2(&[message, w_bytes.as_slice()].concat(), &curve.n) {
        Ok(h) => h,
        Err(_) => return false,
    };

    // S2.3: 使用常量时间比较，防止时序侧信道攻击
    constant_time_eq(&sig.h.to_bytes_be(), &h_check.to_bytes_be())
}

/// Multi-Miller 合并验签（捷径 A，顶论 ePrint 2024/640 (c)）。
///
/// 把验签等式 `w' = e(S,P)·e(P1,Ppub)^h` 用双线性性改写为
/// `w' = e(S,P)·e([h]P1,Ppub)`，两个 G1×G2 配对合并进一次 multi-miller +
/// 一次 final exponentiation（[`super::pairing::multi_miller_pairing`]）。
///
/// 相比 [`verify_with_precomputed_p`]，本路径：
/// - **省掉**昂贵的 256-bit Fp12 幂 `g^h`（≈3ms），代之以一次 G1 标量乘 `[h]P1`
///   + 一个额外 Miller loop；
/// - **不再依赖** `g_precomp` 缓存（验签自洽，sign/wrap 仍用缓存）。
///
/// 踩坑记录：第一版把 `h` 乘到 G2 主公钥上（`e(P1,[h]Ppub)`），数学也对，
/// 但 G2 标量乘明显比 G1 重，几乎抵消了省掉 `g^h` 的收益。SM9 配对双线性允许
/// 把同一个标量移到任一参数上；这里选择 `[h]P1` 是更低成本路径。
///
/// 参数：`ppub`=主公钥 P_pub∈G2，`p_point`=P=[H1(ID)]P2+Ppub∈G2。
pub(crate) fn verify_with_multi_miller(
    ppub: &EcPoint2,
    p_point: &EcPoint2,
    _id: &[u8],
    message: &[u8],
    sig: &Sm9Signature,
) -> bool {
    if !super::pairing::sm9_pairing_available() {
        return false;
    }
    let curve = Sm9Curve::params();

    // [h]P1 ∈ G1（双线性性：e(P1,Ppub)^h = e([h]P1,Ppub)）。
    // h 是签名里的公开挑战值，可安全使用 P1 fixed-base 窗口表；秘密标量不要走这条路径。
    let h_p1 = super::pairing::scalar_mul_p1_public(&sig.h, &curve);

    // Ppub 是 master key 生命周期内固定 G2 点，使用 line 表缓存跳过第二条 Miller 的
    // G2 Jacobian 点运算与 line 生成，只保留 f.sqr + sparse line multiply。
    let ppub_lines = super::pairing::cached_miller_lines(ppub, &curve);

    // w' = e(S, P) · e([h]P1, Ppub) —— 一次 multi-miller + 一次 final exp。
    let w_prime = super::pairing::multi_miller_pairing_with_precomputed_second(
        &sig.s,
        p_point,
        &h_p1,
        &ppub_lines,
        &curve,
    );

    // 验证 h == H2(M || w') — GB/T 38635 标准：H2 不含 ID
    let w_bytes = fp12_to_bytes(&w_prime);
    let h_check = match super::hash::h2(&[message, w_bytes.as_slice()].concat(), &curve.n) {
        Ok(h) => h,
        Err(_) => return false,
    };

    // 常量时间比较，防止时序侧信道攻击
    constant_time_eq(&sig.h.to_bytes_be(), &h_check.to_bytes_be())
}

impl Sm9Signature {
    /// 序列化为定长字节：`h(32) || s_uncompressed(65)` = 97 字节。
    ///
    /// 用于 HTTP 头（base64）/ 节点间消息（postcard）/ 持久化等场景的紧凑编码。
    /// 与 [`from_bytes`] 对称。
    pub fn to_bytes(&self) -> [u8; 97] {
        let mut out = [0u8; 97];
        out[..32].copy_from_slice(&self.h.to_bytes_be());
        let s_bytes = self.s.to_uncompressed_bytes();
        out[32..97].copy_from_slice(&s_bytes);
        out
    }

    /// 从 97 字节还原（`to_bytes` 的逆运算）。
    ///
    /// 用 SM9 曲线（G1）参数还原点，并校验点在曲线上，防注入非法点导致验签异常。
    pub fn from_bytes(bytes: &[u8]) -> PksResult<Self> {
        if bytes.len() != 97 {
            return Err(PksError::ValidationError(format!(
                "Sm9Signature 编码必须 97 字节，实际 {}",
                bytes.len()
            )));
        }
        let h = U256::from_bytes_be(&bytes[..32])?;
        let curve = Sm9Curve::params();
        let s = EcPoint::from_uncompressed_bytes(&bytes[32..97], curve.p)?;
        // 校验还原的点在 SM9 G1 曲线上（防注入）
        if !super::super::ec::is_on_curve_sm9_g1(&s, &curve) {
            return Err(PksError::ValidationError(
                "Sm9Signature 的 S 点不在 SM9 G1 曲线上".into(),
            ));
        }
        Ok(Self { h, s })
    }

    /// 签名（GM/T 0044 标准算法）
    ///
    /// 步骤：
    /// 1. 计算 g = e(P1, Ppub) ∈ GT
    /// 2. 生成随机 r，计算 w = g^r ∈ GT
    /// 3. h = H2(M || ID || w)
    /// 4. l = (r - h) mod n
    /// 5. S = [l] · dB
    pub fn sign(user_key: &Sm9UserKey, message: &[u8]) -> PksResult<Self> {
        if !super::pairing::sm9_pairing_available() {
            return Err(PksError::InvalidOperation(
                "SM9 签名需要标准 G1×G2 非退化配对，当前构建未实现 G2/Fp2 点模型".into(),
            ));
        }
        let curve = Sm9Curve::params();

        // 1. g = e(P1, Ppub) — 使用预计算值（generate_user_key 时已计算），跳过配对
        let g_gt = user_key.g_precomp;

        // H53 修复：添加最大重试次数，防止无限循环
        const MAX_RETRIES: usize = 100;
        for retry in 0..MAX_RETRIES {
            // S2.10: 重试添加指数退避，避免随机源异常时高频忙等
            crypto_retry_backoff(retry);

            // S14.3：hedged nonce（确定性前缀 + 随机扰动）
            // 种子为用户私钥标量 t2 = (ks + h1)^{-1} mod n（dB 的离散对数）
            // 抗 bad RNG / 抗故障注入，与 SM2 sign 保持一致（铁律 8 全局修复）
            let r = crate::crypto::hedged_nonce::generate_hedged_nonce(
                &user_key.private_scalar,
                message,
            )?;
            if r.is_zero() || !r.lt(&curve.n) {
                continue;
            }

            // 3. w = g^r（GT 中的元素）
            //
            // S14.6 优化：g 是 master 生命周期固定的，走 4-bit 固定基窗口表；
            // r 是秘密随机数，走 mask 扫描选择（恒时不泄露下标）。
            // 相比 naive Fp12::pow：~4x 加速（256→64 次 mul）
            // 相比 2-bit Montgomery cyclotomic：~2x 加速
            let w = gt_fixed_pow_secret(&g_gt, &r);

            // 3. h = H2(M || w) — GB/T 38635 标准：H2 不含 ID
            let w_bytes = fp12_to_bytes(&w);
            let h = super::hash::h2(&[message, w_bytes.as_slice()].concat(), &curve.n)?;

            // 4. l = r - h mod n
            let l = r.sub_mod(&h, &curve.n);
            if l.is_zero() {
                continue;
            }

            // 5. S = [l] · dB（GB/T 38635 标准：S = [r-h]·dB，无需取逆）
            // l 是签名 nonce 秘密，dB 变基点，走常量时间 Montgomery ladder（CRYPTO-002 变基路径修复）
            let s = super::pairing::scalar_mul_g1_var_ct(&l, &user_key.private_key, curve.p);

            return Ok(Self { h, s });
        }
        Err(PksError::CryptoError(
            "SM9 签名随机数生成失败（超过最大重试次数）".into(),
        ))
    }

    /// 验签（GM/T 0044 标准算法）
    ///
    /// H49: master_public 改为 EcPoint2（G2 点），使用标准 G1×G2 配对。
    ///
    /// 步骤：
    /// 1. g = e(P1, Ppub)         — P1 ∈ G1, Ppub ∈ G2
    /// 2. t = g^h
    /// 3. h1 = H1(ID)
    /// 4. P = [h1]·P2 + Ppub      — P2, Ppub 都在 G2 上
    /// 5. u = e(S, P)              — S ∈ G1, P ∈ G2
    /// 6. w' = u · t
    /// 7. 验证 h == H2(M || w')
    pub fn verify(master_public: &EcPoint2, id: &[u8], message: &[u8], sig: &Sm9Signature) -> bool {
        if !super::pairing::sm9_pairing_available() {
            return false;
        }
        let curve = Sm9Curve::params();

        // 3-4. H1(ID || hid) 与 P = [H1]P2 + Ppub，hid=0x01 为签名场景
        let mut h1_input = id.to_vec();
        h1_input.push(0x01);
        let h1 = match hash_to_scalar(&h1_input, &curve.n) {
            Ok(h) => h,
            Err(_) => return false,
        };
        // H1(ID) 是公开标量，固定基 P2 可走窗口预计算表；不要把该路径用于 master secret。
        let h1_p2 = ec2_scalar_mul_p2_public(&h1, &curve);
        let p_point = ec2_add(&h1_p2, master_public, &curve);

        // 🟠-4 修复（09-crypto 审计）：sig.s 是攻击者可控的 G1 点，验签前必须验证 on-curve。
        // 反证：❌ pairing 内部不做点验证，对任意 G1/G2 点都执行 Miller loop。
        if sig.s.is_infinity() || !crate::crypto::ec::is_on_curve_sm9_g1(&sig.s, &curve) {
            return false;
        }

        // 🟠-17.19 修复：sig.h 是攻击者可控标量，必须验证在 [1, n-1] 范围内。
        // 反证：sig.h=0 时 verify_with_multi_miller 中 gt_pow_mont(g, 0)=单位元，
        // 可导致配对等式退化为恒等式，绕过验签伪造签名。
        if sig.h.is_zero() || !sig.h.lt(&curve.n) {
            return false;
        }

        // 捷径 A：multi-miller 合并验签（不再需要 g_precomp）。
        verify_with_multi_miller(master_public, &p_point, id, message, sig)
    }

    /// 批量验证 SM9 签名（自适应 GPU/CPU 路由，A78 修复 B56）
    ///
    /// H49: master_public 改为 EcPoint2（G2 点），使用标准 G1×G2 配对。
    /// 批量路径暂简化为逐个验签（G2 批量配对待优化）。
    ///
    /// **A78 加速路由**：
    /// - 批量数 < GPU_SM9_VERIFY_THRESHOLD 或 GPU 不可用：CPU 逐个 verify
    /// - 批量数 ≥ 阈值：CPU 逐个 verify（G2 批量配对待实现）
    ///
    /// 阈值由 CAMAL 调优器运行时动态调整（SM9 配对重，默认阈值 32）。
    #[cfg(feature = "gpu")]
    pub fn batch_verify(
        master_public: &EcPoint2,
        ids: &[&[u8]],
        messages: &[&[u8]],
        signatures: &[Sm9Signature],
    ) -> Vec<bool> {
        if !super::pairing::sm9_pairing_available() {
            return vec![false; signatures.len()];
        }

        use std::sync::atomic::Ordering;
        let threshold = pks_gpu::gpu::GPU_SM9_VERIFY_THRESHOLD.load(Ordering::Relaxed);
        let gpu_ok = pks_gpu::gpu::is_gpu_available();

        // 小批量：直接 CPU 逐个验证
        if !gpu_ok || signatures.len() < threshold {
            tracing::debug!(
                batch_size = signatures.len(),
                threshold,
                gpu_available = gpu_ok,
                "A78: SM9 批量验签走 CPU 逐个路径"
            );
            return ids
                .iter()
                .zip(messages.iter())
                .zip(signatures.iter())
                .map(|((id, msg), sig)| Self::verify(master_public, id, msg, sig))
                .collect();
        }

        tracing::debug!(
            batch_size = signatures.len(),
            threshold,
            "A78: SM9 批量验签走批量配对路径"
        );

        // H49: G2 批量配对待实现，暂用逐个验签
        ids.iter()
            .zip(messages.iter())
            .zip(signatures.iter())
            .map(|((id, msg), sig)| Self::verify(master_public, id, msg, sig))
            .collect()
    }
}

#[cfg(all(test, feature = "crypto-gm"))]
mod sm9_sign_roundtrip_tests {
    use super::*;
    use crate::crypto::sm9::key::Sm9MasterKey;

    #[test]
    fn sign_verify_roundtrip() {
        let master = Sm9MasterKey::generate().expect("主密钥生成");
        let user = master.generate_user_key(b"alice@example.com").expect("用户密钥");
        let msg = b"sm9 sign roundtrip probe";
        let sig = Sm9Signature::sign(&user, msg).expect("签名");
        assert!(Sm9Signature::verify(&master.master_public, b"alice@example.com", msg, &sig), "验证通过");
    }

    #[test]
    fn verify_rejects_wrong_message() {
        let master = Sm9MasterKey::generate().expect("主密钥");
        let user = master.generate_user_key(b"bob").expect("用户密钥");
        let sig = Sm9Signature::sign(&user, b"original").expect("签名");
        assert!(
            !Sm9Signature::verify(&master.master_public, b"bob", b"tampered", &sig),
            "篡改消息验证失败"
        );
    }

    #[test]
    fn verify_rejects_wrong_id() {
        let master = Sm9MasterKey::generate().expect("主密钥");
        let user = master.generate_user_key(b"real_id").expect("用户密钥");
        let sig = Sm9Signature::sign(&user, b"msg").expect("签名");
        assert!(
            !Sm9Signature::verify(&master.master_public, b"other_id", b"msg", &sig),
            "冒充身份验证失败"
        );
    }

    #[test]
    fn signature_bytes_roundtrip() {
        let master = Sm9MasterKey::generate().expect("主密钥");
        let user = master.generate_user_key(b"carol").expect("用户密钥");
        let sig = Sm9Signature::sign(&user, b"bytes probe").expect("签名");
        let bytes = sig.to_bytes();
        let restored = Sm9Signature::from_bytes(&bytes).expect("字节恢复");
        assert!(
            Sm9Signature::verify(&master.master_public, b"carol", b"bytes probe", &restored),
            "恢复后签名仍有效"
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn batch_verify_all_valid() {
        let master = Sm9MasterKey::generate().expect("主密钥");
        let ids: Vec<&[u8]> = vec![b"u1", b"u2", b"u3"];
        let mut sigs = Vec::new();
        let mut keys = Vec::new();
        for &id in &ids {
            let uk = master.generate_user_key(id).expect("用户密钥");
            sigs.push(Sm9Signature::sign(&uk, b"batch msg").expect("签名"));
            keys.push(uk);
        }
        let _ = keys;
        // batch_verify 是自由函数，messages 为切片数组，返回逐条 bool
        let msgs: Vec<&[u8]> = vec![b"batch msg"; ids.len()];
        let results = Sm9Signature::batch_verify(&master.master_public, &ids, &msgs, &sigs);
        assert!(results.len() == 3 && results.iter().all(|&ok| ok), "全有效批量验证通过: {results:?}");
    }
}
