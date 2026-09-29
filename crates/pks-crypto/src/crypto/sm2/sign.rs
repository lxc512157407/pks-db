//! SM2 数字签名（签名与验签）
//!
//! 基于 GB/T 32918.2-2016 国家标准。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::constant_time::constant_time_eq;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::sm3::Sm3Hash;
use super::key::Sm2KeyPair;
use super::key::{DEFAULT_ID, compute_za};
use crate::error::PksResult;

/// SM2 数字签名
#[derive(Debug, Clone)]
pub struct Sm2Signature {
    pub r: U256,
    pub s: U256,
}

impl Sm2Signature {
    /// 签名
    pub fn sign(keypair: &Sm2KeyPair, message: &[u8]) -> PksResult<Self> {
        Self::sign_with_id(keypair, message, DEFAULT_ID)
    }

    /// 带用户标识的签名
    ///
    /// 使用 hedged nonce 生成随机数 k，按 GB/T 32918.2-2016 第 6.2 节生成签名。
    ///
    /// 重抽策略：当 r=0 / r+d≡0 / s=0（概率约 2^-256）时按国标要求重抽 k，
    /// 与 OpenSSL / BoringSSL / BouncyCastle 一致。重抽计数器上限为 16，
    /// 仅作为反死循环保险；正常情况下单次即可成功。
    ///
    /// 性能优化（CSE 公共子表达式消除）：
    /// - 默认 ID 走 ZA 缓存，省 ~2μs/次
    /// - (1+d)^(-1) 和 -d 走 keypair 级缓存，省 ~1μs/次
    pub fn sign_with_id(keypair: &Sm2KeyPair, message: &[u8], id: &[u8]) -> PksResult<Self> {
        // 🟠-8 修复（09-crypto 审计）：拒绝无私钥的 keypair 签名。
        // from_public_key_bytes（SPKI 导入）设 private_key=U256::ZERO；
        // d=0 时 s = k mod n 直接泄漏 nonce k（两个方程两个未知数 d,k → 私钥恢复）。
        if keypair.private_key.is_zero() {
            return Err(crate::error::PksError::CryptoError(pks_common::i18n::msg(
                "SM2 signing failed: keypair has no private key (public-only keypair from SPKI cannot sign)",
                &[],
            )));
        }

        let curve = Sm2Curve::params();
        let g = curve.generator();

        // ZA 缓存优化：默认 ID 走缓存，省 ~2μs/次
        let za = if id == DEFAULT_ID {
            *keypair.za_default()?
        } else {
            compute_za(&keypair.public_key, id)?
        };

        // e = SM3(ZA || M)，截断到曲线阶 n 对应位宽后约减
        let e = Self::compute_e(&za, message)?;

        // 签名辅助量缓存：首次计算 ~1μs，后续零开销
        let one_plus_d_inv = keypair.one_plus_d_inv();
        let neg_d = keypair.neg_d();

        // 单轮+重抽：成功立即返回，r=0/s=0 按 GB/T 32918.2 要求重抽 k。
        // 重抽概率约 2^-256（宇宙寿命内不会触发），上限 16 轮仅为反死循环保险。
        for _ in 0..16 {
            // S14.3：hedged nonce（确定性前缀 + 随机扰动）
            // 抗 bad RNG：即使 CSPRNG 失效，确定性前缀仍提供熵
            // 抗故障注入：每次签名 k 不同（aux_random 每次刷新）
            let k =
                crate::crypto::hedged_nonce::generate_hedged_nonce(&keypair.private_key, message)?;

            if let Some((r, s)) = Self::compute_r_s(
                &e,
                &keypair.private_key,
                &k,
                one_plus_d_inv,
                neg_d,
                &curve,
                &g,
            ) {
                return Ok(Self { r, s });
            }
        }

        Err(crate::error::PksError::CryptoError(pks_common::i18n::msg(
            "SM2 signing failed: 16 consecutive invalid k (probability ≈ 2^-4096, suspected RNG failure)",
            &[],
        )))
    }

    /// 用指定的随机数 k 进行签名（确定性签名，仅供 KAT 测试）
    ///
    /// GB/T 32918.5-2012 附录 A.2 给出了完整的签名示例，要求对照固定
    /// (dA, k, M, IDA) → (r, s) 向量逐字节验证。生产代码必须使用
    /// [`sign`](Self::sign) / [`sign_with_id`](Self::sign_with_id)，
    /// 它们用 hedged nonce 生成 k，禁止复用。
    ///
    /// 🟠-2 修复（09-crypto 审计）：gate 到 `test-vectors` feature，
    /// 防止生产代码误用此函数（调用方控制 k → nonce 重用 → 私钥泄露）。
    #[cfg(any(test, feature = "test-vectors"))]
    #[doc(hidden)]
    pub fn sign_deterministic(
        keypair: &Sm2KeyPair,
        message: &[u8],
        k: &U256,
        id: &[u8],
    ) -> PksResult<Self> {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        let za = compute_za(&keypair.public_key, id)?;
        let e = Self::compute_e(&za, message)?;

        // KAT 测试用，不使用缓存（每次独立计算保证与标准向量严格对齐）
        let one_plus_d = U256::ONE.add_mod(&keypair.private_key, &curve.n);
        let one_plus_d_inv = crate::crypto::safegcd::safegcd_modinv(&one_plus_d, &curve.n)
            .unwrap_or_else(|| one_plus_d.inv_mod(&curve.n));
        let neg_d = curve.n.sub_mod(&keypair.private_key, &curve.n);

        // 标准测试向量按 GB/T 32918.5-2012 A.2 选定合法 k，单次调用必然成功；
        // 若失败说明实现与标准不一致，必须立即报错而非重试。
        let (r, s) = Self::compute_r_s(
            &e,
            &keypair.private_key,
            k,
            &one_plus_d_inv,
            &neg_d,
            &curve,
            &g,
        )
        .ok_or_else(|| {
            crate::error::PksError::CryptoError(pks_common::i18n::msg(
                "deterministic signing k invalid (k=0 / k≥n / r=0 / r+d=0 / s=0)",
                &[],
            ))
        })?;
        Ok(Self { r, s })
    }

    /// 计算 e = SM3(ZA || M) 约减到 U256
    ///
    /// SM3 输出 256 位，刚好与 U256 同位宽；高位天然为 0 时直接用，
    /// 否则截断/约减。SM2 规范要求 e 视为整数参与后续运算。
    fn compute_e(za: &[u8], message: &[u8]) -> PksResult<U256> {
        let mut hasher = Sm3Hash::new();
        hasher.update(za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        U256::from_bytes_be(&e_hash)
    }

    /// 签名核心数学：由 (e, d, k) 计算 (r, s)
    ///
    /// 纯函数，无副作用。返回 None 表示当前 k 不合法（r=0 或 r+d=0 或 s=0
    /// 或 k 不在 [1, n-1]），按 GB/T 32918.2-2016 要求重新选 k。
    ///
    /// 优化（CSE 公共子表达式消除）：接收预计算的 `(1+d)^(-1)` 和 `-d`，
    /// 同一密钥多次签名时复用，省 ~1μs/次模逆 + ~0.1μs/次模减。
    fn compute_r_s(
        e: &U256,
        d: &U256,
        k: &U256,
        one_plus_d_inv: &U256,
        neg_d: &U256,
        curve: &Sm2Curve,
        _g: &EcPoint,
    ) -> Option<(U256, U256)> {
        // 合法性检查：k ∈ [1, n-1]
        if k.is_zero() || !k.lt(&curve.n) {
            return None;
        }

        // (x1, y1) = kG
        // plan21 §6½ R7：k 是秘密随机数，走常量时间 8-bit 线性 CT comb 表。
        // 实测线性 SoA（112μs）比二分树（129μs）和 4-bit（130μs）都快 ~17μs。
        // 线性版无栈分配 + 总 XOR 操作少 50%（256 vs 510 次 ct_select）。
        let point = curve.scalar_mul_g_8bit_ct_linear(k);
        let x1 = point.x.v;

        // r = (e + x1) mod n
        let r = e.add_mod(&x1, &curve.n);
        if r.is_zero() {
            return None;
        }

        // r + d 必须 ≠ 0 mod n，否则泄露 s 的结构
        let r_plus_d = r.add_mod(d, &curve.n);
        if r_plus_d.is_zero() {
            return None;
        }

        // s = ((1 + d)^(-1) * (k + r*(-d))) mod n
        //
        // 优化（代数重构）：k - r*d = k + r*(-d) mod n
        // 用预计算的 `-d` 替代 `d`，省去一次 `r*d mod n` 后的模减。
        // `(1+d)^(-1)` 也来自 keypair 级缓存，省 safegcd ~1μs。
        let r_times_neg_d = r.mul_mod(neg_d, &curve.n);
        let k_plus_r_neg_d = k.add_mod(&r_times_neg_d, &curve.n);
        let s = one_plus_d_inv.mul_mod(&k_plus_r_neg_d, &curve.n);
        if s.is_zero() {
            return None;
        }

        Some((r, s))
    }

    /// 验签
    pub fn verify(public_key: &EcPoint, message: &[u8], sig: &Sm2Signature) -> bool {
        Self::verify_with_id(public_key, message, sig, DEFAULT_ID)
    }

    /// 带用户标识的验签
    pub fn verify_with_id(
        public_key: &EcPoint,
        message: &[u8],
        sig: &Sm2Signature,
        id: &[u8],
    ) -> bool {
        // ZA
        let za = match compute_za(public_key, id) {
            Ok(za) => za,
            Err(_) => return false,
        };
        Self::verify_with_za(public_key, message, sig, &za)
    }

    /// 用预计算的 ZA 验签（CSE 优化版，省 SM3 计算）
    ///
    /// **你的 CSE 思想落地**：同一公钥多次验签时，提前计算好 ZA 缓存起来，
    /// 每次验签只需要 SM3(ZA || M) 即可，省掉 SM3(ENTL||ID||a||b||Gx||Gy||Px||Py)。
    pub(crate) fn verify_with_za(
        public_key: &EcPoint,
        message: &[u8],
        sig: &Sm2Signature,
        za: &[u8; 32],
    ) -> bool {
        let curve = Sm2Curve::params();

        // 检查 r, s ∈ [1, n-1]
        if sig.r.is_zero() || sig.s.is_zero() {
            return false;
        }
        if !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
            return false;
        }

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        let e = match U256::from_bytes_be(&e_hash) {
            Ok(e) => e,
            Err(_) => return false,
        };

        // t = (r + s) mod n
        let t = sig.r.add_mod(&sig.s, &curve.n);
        if t.is_zero() {
            return false;
        }

        // (x1, y1) = sG + tP
        // plan21 接入：s、t 均为公开值（来自签名），用 Shamir's trick 共享 double 循环，
        // 一次调用完成 sG+tP，比分开算两次标量乘再点加快约 1.5x。
        let point = curve.scalar_mul_shamir_pub(&sig.s, &t, public_key);

        if point.is_infinity() {
            return false;
        }

        // 验证 r == (e + x1) mod n
        // S2.2: 使用常量时间比较，防止时序侧信道攻击
        let expected_r = e.add_mod(&point.x.v, &curve.n);
        constant_time_eq(&sig.r.to_bytes_be(), &expected_r.to_bytes_be())
    }

    /// 用预计算的 ZA + P 表验签（L6 缓存终极版）
    ///
    /// **你的 CSE 思想完整落地**：
    /// - sG: 用全局 G 表（L1）加速
    /// - tP: 用 keypair 缓存的 P 表（L6）加速
    ///
    /// 两次固定基标量乘（各 32 次查表），省 Shamir trick 中的通用标量乘。
    /// 预期：验签 ~136 μs → ~70 μs
    #[allow(dead_code)]
    pub(crate) fn verify_with_za_and_p_table(
        _public_key: &EcPoint,
        message: &[u8],
        sig: &Sm2Signature,
        za: &[u8; 32],
        p_xs: &[[u64; 4]; 256],
        p_ys: &[[u64; 4]; 256],
    ) -> bool {
        let curve = Sm2Curve::params();

        if sig.r.is_zero() || sig.s.is_zero() {
            return false;
        }
        if !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
            return false;
        }

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        let e = match U256::from_bytes_be(&e_hash) {
            Ok(e) => e,
            Err(_) => return false,
        };

        // t = (r + s) mod n
        let t = sig.r.add_mod(&sig.s, &curve.n);
        if t.is_zero() {
            return false;
        }

        // (x1, y1) = sG + tP
        // sG: L1 全局 G 表加速
        // tP: L6 keypair P 表加速
        let s_g = crate::crypto::ec_ct::scalar_mul_fixed_g_8bit_ct_linear(&sig.s);
        let t_p = crate::crypto::ec_ct::scalar_mul_fixed_8bit_pub(p_xs, p_ys, &t);
        let point = curve.add(&s_g, &t_p);

        if point.is_infinity() {
            return false;
        }

        let expected_r = e.add_mod(&point.x.v, &curve.n);
        constant_time_eq(&sig.r.to_bytes_be(), &expected_r.to_bytes_be())
    }

    /// 转为字节（r || s，各 32 字节）
    pub fn to_bytes(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[..32].copy_from_slice(&self.r.to_bytes_be());
        out[32..].copy_from_slice(&self.s.to_bytes_be());
        out
    }

    /// 从字节解析
    pub fn from_bytes(bytes: &[u8; 64]) -> PksResult<Self> {
        Ok(Self {
            r: U256::from_bytes_be(&bytes[..32])?,
            s: U256::from_bytes_be(&bytes[32..])?,
        })
    }

    /// 批量验证 SM2 签名（CPU 多核并行版）
    ///
    /// **简单高效改法**：用 rayon 把 N 个验签并行化，吞吐直接乘核心数！
    ///
    /// 每个签名独立验证（避免数学错误），利用 CPU 所有核心：
    /// - 8 核：≈ 7-8x 加速
    /// - 16 核：≈ 12-14x 加速
    ///
    /// 你的 CSE 思想依然发挥作用：每个签名内部仍复用 L1/L3 缓存！
    pub fn batch_verify_signatures_cpu(
        public_keys: &[EcPoint],
        messages: &[&[u8]],
        signatures: &[Sm2Signature],
    ) -> Vec<bool> {
        use rayon::prelude::*;

        let n = public_keys.len();
        if n == 0 || n != messages.len() || n != signatures.len() {
            return vec![];
        }

        // 每个签名独立并行验证
        (0..n)
            .into_par_iter()
            .map(|i| Self::verify(&public_keys[i], messages[i], &signatures[i]))
            .collect()
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 19：sm2/sign.rs 首覆盖——签名验签往返/确定性签名/序列化/篡改拒绝。

    use super::*;
    use crate::crypto::sm2::key::Sm2KeyPair;

    #[test]
    fn sign_verify_roundtrip() {
        let kp = Sm2KeyPair::generate().unwrap();
        let msg = b"plan41 batch19 sm2 sign roundtrip";
        let sig = Sm2Signature::sign(&kp, msg).unwrap();
        assert!(Sm2Signature::verify(&kp.public_key, msg, &sig), "正确签名验证通过");
    }

    #[test]
    fn verify_rejects_tampered_message() {
        let kp = Sm2KeyPair::generate().unwrap();
        let sig = Sm2Signature::sign(&kp, b"original").unwrap();
        assert!(!Sm2Signature::verify(&kp.public_key, b"tampered", &sig), "篡改消息拒绝");
    }

    #[test]
    fn verify_rejects_wrong_key() {
        let kp1 = Sm2KeyPair::generate().unwrap();
        let kp2 = Sm2KeyPair::generate().unwrap();
        let sig = Sm2Signature::sign(&kp1, b"msg").unwrap();
        assert!(!Sm2Signature::verify(&kp2.public_key, b"msg", &sig), "他人公钥拒绝");
    }

    #[test]
    fn sign_with_id_custom_id_changes_signature() {
        let kp = Sm2KeyPair::generate().unwrap();
        let msg = b"msg";
        let sig_default = Sm2Signature::sign_with_id(&kp, msg, b"1234567812345678").unwrap();
        assert!(Sm2Signature::verify_with_id(&kp.public_key, msg, &sig_default, b"1234567812345678"));
        // 换 ID 验证失败（ID 参与 ZA 计算）
        assert!(
            !Sm2Signature::verify_with_id(&kp.public_key, msg, &sig_default, b"8888888888888888"),
            "不同 ID 验证拒绝"
        );
    }

    #[test]
    fn deterministic_signature_same_input_same_output() {
        let kp = Sm2KeyPair::generate().unwrap();
        let msg = b"deterministic test";
        let fixed_k = U256::new(0x1234567890abcdef, 42, 7, 0xfeedface);
        let s1 = Sm2Signature::sign_deterministic(&kp, msg, &fixed_k, b"1234567812345678").unwrap();
        let s2 = Sm2Signature::sign_deterministic(&kp, msg, &fixed_k, b"1234567812345678").unwrap();
        assert_eq!(s1.to_bytes(), s2.to_bytes(), "RFC 6979 式确定性签名：同输入同输出");
        assert!(Sm2Signature::verify(&kp.public_key, msg, &s1));
    }

    #[test]
    fn signature_bytes_roundtrip() {
        let kp = Sm2KeyPair::generate().unwrap();
        let sig = Sm2Signature::sign(&kp, b"serial").unwrap();
        let bytes = sig.to_bytes();
        assert_eq!(bytes.len(), 64, "r||s 各 32 字节");
        let back = Sm2Signature::from_bytes(&bytes).unwrap();
        assert_eq!(back.to_bytes(), bytes, "序列化往返");
        assert!(Sm2Signature::verify(&kp.public_key, b"serial", &back), "往返后仍可验证");
    }

    #[test]
    fn batch_verify_cpu_matches_individual() {
        let kps: Vec<Sm2KeyPair> = (0..4).map(|_| Sm2KeyPair::generate().unwrap()).collect();
        let msgs: Vec<&[u8]> = vec![b"m0", b"m1", b"m2", b"m3"];
        let sigs: Vec<Sm2Signature> = kps
            .iter()
            .zip(&msgs)
            .map(|(kp, m)| Sm2Signature::sign(kp, m).unwrap())
            .collect();
        let pks: Vec<EcPoint> = kps.iter().map(|kp| kp.public_key).collect();
        let results = Sm2Signature::batch_verify_signatures_cpu(&pks, &msgs, &sigs);
        assert!(results.iter().all(|&r| r), "批量验证与逐个一致全过");

        // 篡改一条 → 该条 false
        let bad_pks: Vec<EcPoint> = {
            let mut v = pks.clone();
            v[1] = Sm2KeyPair::generate().unwrap().public_key;
            v
        };
        let results = Sm2Signature::batch_verify_signatures_cpu(&bad_pks, &msgs, &sigs);
        assert!(results[0] && !results[1] && results[2] && results[3], "仅篡改项失败");
    }
}
