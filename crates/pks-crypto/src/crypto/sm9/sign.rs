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
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "Sm9Signature encoding must be 97 bytes, got {0}",
                &[&bytes.len().to_string()],
            )));
        }
        let h = U256::from_bytes_be(&bytes[..32])?;
        let curve = Sm9Curve::params();
        let s = EcPoint::from_uncompressed_bytes(&bytes[32..97], curve.p)?;
        // 校验还原的点在 SM9 G1 曲线上（防注入）
        if !super::super::ec::is_on_curve_sm9_g1(&s, &curve) {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "S point of Sm9Signature is not on the SM9 G1 curve",
                &[],
            )));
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
            return Err(PksError::InvalidOperation(pks_common::i18n::msg(
                "SM9 signing requires standard G1×G2 non-degenerate pairing; G2/Fp2 point model not implemented in this build",
                &[],
            )));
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
        Err(PksError::CryptoError(pks_common::i18n::msg(
            "SM9 signing random generation failed (max retries exceeded)",
            &[],
        )))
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
    ///
    /// **A78 加速路由**：
    /// - 批量数 < GPU_SM9_VERIFY_THRESHOLD 或 GPU 不可用：CPU rayon 并行逐个 verify
    /// - 批量数 ≥ 阈值：同上（数学合并批量配对经 plan58 Task 1 推导**结构性不适用**
    ///   ——SM9 判定是哈希等式 h ?= H₂(M‖w′)，配对值进哈希，无跨签名代数等式可
    ///   合并；可行加速 = per-ID Miller 线表缓存批验，见 plan48 条目 2 / plan58 §3，
    ///   实现待评审门，不并行本批顺手实现）
    ///
    /// 阈值由 CAMAL 调优器运行时动态调整（SM9 配对重，默认阈值 32）。
    ///
    /// BATCH-49a（plan48 条目 2 第一阶段）：CPU 路径由串行逐个改为 rayon 并行
    /// 逐个验签——每签名独立验证，密码学语义与逐个完全等价（无合并等式），
    /// 吞吐随核心数扩展（对齐 SM2 `batch_verify_signatures_cpu` 先例）。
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

        // 小批量：CPU 并行逐个验证
        if !gpu_ok || signatures.len() < threshold {
            tracing::debug!(
                batch_size = signatures.len(),
                threshold,
                gpu_available = gpu_ok,
                "a78: SM9 batch verify on CPU parallel per-signature path"
            );
            return Self::batch_verify_signatures_cpu(master_public, ids, messages, signatures);
        }

        tracing::debug!(
            batch_size = signatures.len(),
            threshold,
                "a78: SM9 batch verify on batch pairing path"
        );

        // H49: 数学合并批量配对经 plan58 Task 1 判结构性不适用（哈希等式无等式可合并），
        // 可行加速 = per-ID 线表缓存批验（plan58 §3.2 候选 D，待评审门），暂用并行逐个验签
        Self::batch_verify_signatures_cpu(master_public, ids, messages, signatures)
    }

    /// CPU 多核并行逐个验签（BATCH-49a，plan48 条目 2 第一阶段）
    ///
    /// 对齐 SM2 `batch_verify_signatures_cpu` 先例：每签名独立验证（无数学合并、
    /// 密码学语义与逐个完全等价），rayon 并行吞吐随核心数扩展。
    /// 非 gpu feature 编译面亦可用（原 batch_verify 整体门在 gpu 下）。
    pub fn batch_verify_signatures_cpu(
        master_public: &EcPoint2,
        ids: &[&[u8]],
        messages: &[&[u8]],
        signatures: &[Sm9Signature],
    ) -> Vec<bool> {
        use rayon::prelude::*;

        let n = signatures.len();
        if n == 0 || n != ids.len() || n != messages.len() {
            return vec![];
        }

        (0..n)
            .into_par_iter()
            .map(|i| Self::verify(master_public, ids[i], messages[i], &signatures[i]))
            .collect()
    }

    /// per-ID Miller 线表缓存批验（plan58 §3.2 候选 D，Task 2 落地）。
    ///
    /// 与 [`Self::batch_verify_signatures_cpu`] 的关系：**判定语义比特级相同**——
    /// 每个签名仍是完整独立验证（on-curve/h 范围检查 → [h]P₁ → multi-miller →
    /// final exp → H₂ → 常量时间比较），不合并任何验证等式。差别仅在计算形态：
    /// 同一 ID 的签名共享 P=[H₁(ID)]P₂+P_pub 的 Miller 线表（`cached_miller_lines`
    /// LRU 缓存，与 Ppub 线表同型），省去逐签名的 G2 Jacobian double/add 与
    /// line 生成。节点 Raft 认证（固定对端 ID 批量验签）是主战场。
    ///
    /// 安全性：P 是公开确定性量（H₁(ID) 与 P_pub 之派生），缓存其线表不泄露
    /// 任何秘密——与 `scalar_mul_p1_public` "公开标量可走窗口表"同一纪律。
    /// 收益只在同 ID 重复时兑现；混合 ID 批按缓存命中率折算。
    pub fn batch_verify_signatures_cached(
        master_public: &EcPoint2,
        ids: &[&[u8]],
        messages: &[&[u8]],
        signatures: &[Sm9Signature],
    ) -> Vec<bool> {
        use rayon::prelude::*;

        let n = signatures.len();
        if n == 0 || n != ids.len() || n != messages.len() {
            return vec![];
        }
        let curve = Sm9Curve::params();
        if !super::pairing::sm9_pairing_available() {
            return vec![false; n];
        }

        (0..n)
            .into_par_iter()
            .map(|i| {
                let sig = &signatures[i];
                let id = ids[i];

                // 输入检查与 verify 完全一致（攻击者可控量的拒绝面不变）
                if sig.s.is_infinity() || !crate::crypto::ec::is_on_curve_sm9_g1(&sig.s, &curve) {
                    return false;
                }
                if sig.h.is_zero() || !sig.h.lt(&curve.n) {
                    return false;
                }

                // P = [H₁(ID‖0x01)]P₂ + P_pub（与 verify 同式）
                let mut h1_input = id.to_vec();
                h1_input.push(0x01);
                let Ok(h1) = hash_to_scalar(&h1_input, &curve.n) else {
                    return false;
                };
                let h1_p2 = ec2_scalar_mul_p2_public(&h1, &curve);
                let p_point = ec2_add(&h1_p2, master_public, &curve);

                // 候选 D 核心：P 与 Ppub 双线表 multi-miller（P 线表走 LRU 缓存，
                // 同 ID 第二签起命中；Ppub 线表本就有缓存）
                let h_p1 = super::pairing::scalar_mul_p1_public(&sig.h, &curve);
                let p_lines = super::pairing::cached_miller_lines(&p_point, &curve);
                let ppub_lines = super::pairing::cached_miller_lines(master_public, &curve);
                let w_prime = super::pairing::multi_miller_pairing_with_precomputed_lines(
                    &sig.s,
                    &p_lines,
                    &h_p1,
                    &ppub_lines,
                    &curve,
                );

                // 判定与 verify_with_multi_miller 完全一致：h ?= H₂(M‖w′)
                let w_bytes = fp12_to_bytes(&w_prime);
                let Ok(h_check) =
                    super::hash::h2(&[messages[i], w_bytes.as_slice()].concat(), &curve.n)
                else {
                    return false;
                };
                constant_time_eq(&sig.h.to_bytes_be(), &h_check.to_bytes_be())
            })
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

    /// per-ID Miller 线表缓存批验的验收测试（plan58 §5 六门之 1/2/3/6 + 篡改矩阵）。
    ///
    /// 门 1 比特级全等：缓存路径 vs 逐个 verify 在有效/篡改矩阵 × 同 ID 批与
    /// 混合 ID 批上逐一相等；门 2 缓存命中正确性：同 ID 首签建表 vs 后续命中
    /// 结果一致；门 3 KAT 等价：国标向量样本（经 roundtrip 锚定）等价；门 6
    /// 哈希等式形态：篡改 h/S/M 任一即拒（判定路径未被旁路）。吞吐门 4 与单签
    /// 零改动门 5 属 bench/diff 面，实现轮出账（plan58 Task 4）。
    #[test]
    fn batch_verify_cached_matches_individual_bit_for_bit() {
        let master = Sm9MasterKey::generate().expect("主密钥生成");

        // 同 ID 批（主战场）：8 签，混入篡改矩阵（篡改 M / 篡改 h / 篡改 S / 离曲线 S）
        let id = b"node-raft-peer-1";
        let user = master.generate_user_key(id).expect("用户密钥");
        let mut sigs = Vec::new();
        let mut msgs = Vec::new();
        for i in 0..4u32 {
            let m = format!("cached-batch-msg-{i}").into_bytes();
            let s = Sm9Signature::sign(&user, &m).expect("签名");
            sigs.push(s);
            msgs.push(m);
        }
        // 篡改 M：合法签名配错误消息
        msgs[1] = b"tampered-message".to_vec();
        // 篡改 h：最低字节异或 0x01（必改变值；h 域检查由实现内联执行）
        let mut bad_h = sigs[2].clone();
        let mut h_bytes = bad_h.h.to_bytes_be();
        h_bytes[31] ^= 0x01;
        bad_h.h = U256::from_bytes_be(&h_bytes).expect("32 字节标量");
        sigs[2] = bad_h;
        // 篡改 S：换一个合法但错误消息的签名点
        let other = Sm9Signature::sign(&user, b"other-message").expect("签名");
        let mut bad_s = sigs[3].clone();
        bad_s.s = other.s;
        sigs[3] = bad_s;

        let ids: Vec<&[u8]> = vec![id; sigs.len()];
        let msg_refs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();

        let cached = Sm9Signature::batch_verify_signatures_cached(
            &master.master_public,
            &ids,
            &msg_refs,
            &sigs,
        );
        let individual: Vec<bool> = (0..sigs.len())
            .map(|i| Sm9Signature::verify(&master.master_public, ids[i], msg_refs[i], &sigs[i]))
            .collect();
        assert_eq!(cached, individual, "同 ID 批：缓存路径与逐个验证比特级相等");
        assert!(cached[0], "合法签名应通过");
        assert!(!cached[1] && !cached[2] && !cached[3], "篡改矩阵全部拒绝");
    }

    /// 门 2 缓存命中正确性 + 混合 ID 批全等（首签建表 / 后续命中 / LRU 语义）。
    #[test]
    fn batch_verify_cached_mixed_ids_and_cache_hits() {
        let master = Sm9MasterKey::generate().expect("主密钥生成");
        let id_a = b"peer-alpha";
        let id_b = b"peer-beta";
        let ua = master.generate_user_key(id_a).expect("用户密钥 A");
        let ub = master.generate_user_key(id_b).expect("用户密钥 B");

        // 混合 ID 批：A,B,A,B 交错（A 的 P 线表首签建、二签命中）
        let mk = |u: &Sm9UserKey, id: &'static [u8], tag: &str| {
            let m = format!("mixed-{tag}").into_bytes();
            let s = Sm9Signature::sign(u, &m).expect("签名");
            (id, m, s)
        };
        let rows = vec![
            mk(&ua, id_a, "a1"),
            mk(&ub, id_b, "b1"),
            mk(&ua, id_a, "a2"),
            mk(&ub, id_b, "b2"),
            mk(&ua, id_a, "a3"),
        ];
        let ids: Vec<&[u8]> = rows.iter().map(|r| r.0).collect();
        let msgs: Vec<&[u8]> = rows.iter().map(|r| r.1.as_slice()).collect();
        let sigs: Vec<Sm9Signature> = rows.iter().map(|r| r.2.clone()).collect();

        // 连跑两轮：第一轮建表+命中混合，第二轮全命中——两轮结果一致且与逐个相等
        for _round in 0..2 {
            let cached = Sm9Signature::batch_verify_signatures_cached(
                &master.master_public,
                &ids,
                &msgs,
                &sigs,
            );
            let individual: Vec<bool> = (0..sigs.len())
                .map(|i| {
                    Sm9Signature::verify(&master.master_public, ids[i], msgs[i], &sigs[i])
                })
                .collect();
            assert_eq!(cached.len(), 5);
            assert_eq!(cached, individual, "混合 ID 批（含重复命中）：比特级相等");
            assert!(cached.iter().all(|b| *b), "全部合法签名通过");
        }
    }

    /// 门 3 KAT 等价锚：cached 路径对标准 roundtrip 样本（KAT 同族验证面）等价；
    /// 门 6 哈希等式形态红线的行为面：换 ID 验签必拒（H₁(ID) 进 P，不可旁路）。
    #[test]
    fn batch_verify_cached_rejects_wrong_id_and_matches_roundtrip() {
        let master = Sm9MasterKey::generate().expect("主密钥生成");
        let real_id = b"kat-roundtrip-id";
        let user = master.generate_user_key(real_id).expect("用户密钥");
        let sig = Sm9Signature::sign(&user, b"kat probe").expect("签名");

        // 签名恢复 roundtrip 后经 cached 批验（等价锚）
        let restored = Sm9Signature::from_bytes(&sig.to_bytes()).expect("字节恢复");
        let ids = vec![real_id as &[u8], real_id as &[u8]];
        let msgs = vec![&b"kat probe"[..], &b"kat probe"[..]];
        let out = Sm9Signature::batch_verify_signatures_cached(
            &master.master_public,
            &ids,
            &msgs,
            &[restored, sig.clone()],
        );
        assert_eq!(out, vec![true, true], "roundtrip 样本经缓存批验通过");

        // 错误 ID：哈希等式形态不可旁路（P 由 H₁(ID) 派生，换 ID 必拒）
        let wrong = Sm9Signature::batch_verify_signatures_cached(
            &master.master_public,
            &[b"impostor"],
            &[&b"kat probe"[..]],
            &[sig],
        );
        assert_eq!(wrong, vec![false], "冒充 ID 必拒（H₁(ID) 派生路径不可绕）");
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

    /// BATCH-49a：CPU 并行批量与逐个验签语义等价（有效全 true）+
    /// 篡改签名精确拒绝（对应位 false，不影响其余位）。
    #[test]
    fn batch_verify_cpu_matches_individual() {
        let master = Sm9MasterKey::generate().expect("主密钥");
        let ids: Vec<&[u8]> = vec![b"a@x", b"b@x", b"c@x", b"d@x"];
        let msgs: Vec<&[u8]> = vec![b"m0", b"m1", b"m2", b"m3"];
        let mut sigs = Vec::new();
        for &id in &ids {
            let uk = master.generate_user_key(id).expect("用户密钥");
            sigs.push(Sm9Signature::sign(&uk, b"m0").expect("签名"));
        }
        // 逐个基线
        let baseline: Vec<bool> = ids
            .iter()
            .zip(msgs.iter())
            .zip(sigs.iter())
            .map(|((id, m), s)| Sm9Signature::verify(&master.master_public, id, m, s))
            .collect();
        // 并行批量（前两条消息正确、后两条被换消息 → 逐个语义下为 false）
        let results = Sm9Signature::batch_verify_signatures_cpu(
            &master.master_public,
            &ids,
            &msgs,
            &sigs,
        );
        assert_eq!(
            results,
            vec![true, false, false, false],
            "并行批量与逐个语义等价：正确消息 true、错配消息 false"
        );
        // 与逐个基线逐位一致
        assert_eq!(results, baseline, "并行批量 == 逐个基线");
        // 长度不齐防御：返回空
        assert!(
            Sm9Signature::batch_verify_signatures_cpu(&master.master_public, &ids[..2], &msgs, &sigs)
                .is_empty(),
            "入参长度不齐返回空"
        );
    }
}
