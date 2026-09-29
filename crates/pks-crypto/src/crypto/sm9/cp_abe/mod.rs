//! SM9-CP-ABE 密文策略属性基加密（CP-ABE）简化实现
//!
//! 基于 SM9 Type-3 配对（G1×G2→GT），采用 BSW 构造的简化版。
//! 设计文档：`docs/sm9_cp_abe_research.md` §4.3
//!
//! ## 构造概述
//!
//! - **Setup**：主密钥 α，公钥 `Y = e(P1,P2)^α`
//! - **KeyGen(S)**：随机 r；`D = [r]·P1`，`D_i = [(α+r)·H1(i)⁻¹]·P1`
//! - **Encrypt(AND 策略 P, K)**：随机 s；`C̃ = Y^s`，`C_0 = [s]·P2`，`C_j = [s·H1(p_j)]·P2`
//! - **Decrypt(S ⊇ P)**：`Y^s = e(D_{p_1}, C_{p_1}) / e(D, C_0)`
//!
//! ## 成熟度边界 [Partial]
//!
//! - 仅支持 AND 门（属性全集满足），不支持任意门限 t-of-n
//! - CPA 安全，非 CCA 安全
//! - 无属性撤销、无多权威、属性宇宙小（≤64）
//! - 不应用于生产环境加密，仅供等保合规演示与算法研究

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::Fp12;
use super::super::rng;
use super::g2::{EcPoint2, ec2_scalar_mul_p2_ct};
use super::hash::hash_to_scalar;
use super::pairing::{g1_generator, scalar_mul_p1_secret_window, sm9_pairing};
use crate::error::{PksError, PksResult};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// 属性哈希到标量的前缀，确保与 SM9 标准 H1 域隔离
const ATTR_H1_PREFIX: &[u8] = b"cp_abe_attr:";

/// 将属性字符串哈希为 [1, n-1] 标量
fn attr_to_scalar(attr: &str, n: &U256) -> PksResult<U256> {
    let mut input = ATTR_H1_PREFIX.to_vec();
    input.extend_from_slice(attr.as_bytes());
    hash_to_scalar(&input, n)
}

// ============================================================================
// Setup
// ============================================================================

/// CP-ABE 主密钥（KGC）
///
/// 离开作用域时擦除主私钥 α。
/// 成熟度：[Partial]（简化实现，AND 门）
#[derive(ZeroizeOnDrop)]
pub struct CpAbeMasterKey {
    /// 主私钥 α ∈ [1, n-1]
    master_secret: U256,
    /// 主公钥（G2 点），P_pub = [α]·P2
    #[zeroize(skip)]
    master_public_g2: EcPoint2,
    /// 预计算 g = e(P1, [α]·P2) = e(P1,P2)^α（GT，公开）
    #[zeroize(skip)]
    pub g_alpha: Fp12,
}

/// CP-ABE 公开参数（可自由分发）
#[derive(Clone)]
pub struct CpAbePublicKey {
    /// g = e(P1,P2)^α（GT，公开主公钥）
    pub g_alpha: Fp12,
}

impl CpAbeMasterKey {
    /// 生成 CP-ABE 主密钥
    ///
    /// 随机选 α ∈ [1, n-1]，计算 P_pub = [α]·P2，g = e(P1, P_pub)。
    pub fn setup() -> PksResult<Self> {
        let curve = Sm9Curve::params();
        let p1 = g1_generator(&curve);

        loop {
            let mut alpha_bytes = [0u8; 32];
            rng::fill_random(&mut alpha_bytes)?;
            let alpha = U256::from_bytes_be(&alpha_bytes)?;
            if alpha.is_zero() || !alpha.lt(&curve.n) {
                continue;
            }

            // 主公钥 P_pub = [α]·P2（🟠-3：α 是主密钥，P2 固定基，走 CT 固定基路径）
            let master_public_g2 = ec2_scalar_mul_p2_ct(&alpha, &curve);
            // g = e(P1, P_pub) = e(P1, [α]·P2)
            let g_alpha = sm9_pairing(&p1, &master_public_g2, &curve);

            return Ok(Self {
                master_secret: alpha,
                master_public_g2,
                g_alpha,
            });
        }
    }

    /// 返回公开参数（可分发给加密方）
    pub fn public_key(&self) -> CpAbePublicKey {
        CpAbePublicKey {
            g_alpha: self.g_alpha,
        }
    }

    /// 为用户属性集 S 生成私钥
    ///
    /// 步骤：
    /// 1. 随机 r ∈ [1, n-1]
    /// 2. D = [r]·P1（G1，盲化份，不含 α）
    /// 3. 对每个 i ∈ S：D_i = [(α+r)·H1(i)⁻¹ mod n]·P1（G1，含 α+r 绑定主密钥）
    ///
    /// 解密时：e(D_i, C_j) / e(D, C_0) = e(P1,P2)^(s(α+r)·H1⁻¹·H1 - rs) = e(P1,P2)^(sα)
    pub fn keygen(&self, attributes: &[String]) -> PksResult<CpAbeUserKey> {
        let curve = Sm9Curve::params();

        // 1. 随机 r ∈ [1, n-1]
        let r = loop {
            let mut r_bytes = [0u8; 32];
            rng::fill_random(&mut r_bytes)?;
            let r = U256::from_bytes_be(&r_bytes)?;
            if r.is_zero() || !r.lt(&curve.n) {
                continue;
            }
            break r;
        };

        // 2. α + r mod n
        let alpha_plus_r = self.master_secret.add_mod(&r, &curve.n);

        // 3. D = [r]·P1（盲化份，🟠-3：r 是秘密标量，P1 固定基，走 CT 固定基路径）
        let d_blind = scalar_mul_p1_secret_window(&r, &curve);

        // 4. 对每个属性 i：D_i = [(α+r)·H1(i)⁻¹]·P1
        let mut attr_keys = Vec::with_capacity(attributes.len());
        for attr in attributes {
            let h_i = attr_to_scalar(attr, &curve.n)?;
            // H1(i)⁻¹ mod n（H1 ∈ [1,n-1]，可逆）
            let h_inv = h_i.inv_mod(&curve.n);
            let exp = alpha_plus_r.mul_mod(&h_inv, &curve.n);
            // 🟠-3：exp 含主密钥 α+r，是秘密标量，P1 固定基，走 CT 固定基路径
            let d_i = scalar_mul_p1_secret_window(&exp, &curve);
            attr_keys.push((attr.clone(), d_i));
        }

        Ok(CpAbeUserKey {
            attributes: attributes.to_vec(),
            d_blind,
            attr_keys,
        })
    }
}

// ============================================================================
// KeyGen 结果
// ============================================================================

/// CP-ABE 用户私钥
///
/// 包含盲化份 D 和每属性份 D_i，离开作用域时擦除。
/// 成熟度：[Partial]
#[derive(Clone)]
pub struct CpAbeUserKey {
    /// 用户拥有的属性集
    pub attributes: Vec<String>,
    /// 盲化份 D = [r]·P1（G1）
    pub(crate) d_blind: EcPoint,
    /// 属性私钥列表：(attr, D_i = [(α+r)·H1(i)⁻¹]·P1)
    pub(crate) attr_keys: Vec<(String, EcPoint)>,
}

impl Drop for CpAbeUserKey {
    fn drop(&mut self) {
        self.d_blind.x.v.zeroize();
        self.d_blind.y.v.zeroize();
        for (_, pt) in &mut self.attr_keys {
            pt.x.v.zeroize();
            pt.y.v.zeroize();
        }
    }
}

// ============================================================================
// Encrypt
// ============================================================================

/// CP-ABE 密文
///
/// 成熟度：[Partial]
#[derive(Clone)]
pub struct CpAbeCiphertext {
    /// 策略属性集（AND 门：需全部满足）
    pub policy: Vec<String>,
    /// 锚点 C_0 = [s]·P2（G2）
    pub c0: EcPoint2,
    /// 每属性密文份：(attr, C_j = [s·H1(attr)]·P2)
    pub c_components: Vec<(String, EcPoint2)>,
}

/// CP-ABE 加密（KEM 模式）
///
/// 给定策略属性集（AND 门），生成对称密钥和密文。
///
/// # 参数
/// - `public_key`：CP-ABE 公开参数
/// - `policy`：策略属性集（解密者需拥有全部属性）
/// - `key_length`：派生对称密钥长度（字节）
///
/// # 返回
/// - `(对称密钥, 密文)`
///
/// # 步骤（见 docs/sm9_cp_abe_research.md §4.3）
/// 1. 随机 s ∈ [1, n-1]
/// 2. Y^s = g_alpha^s（GT，封装因子）
/// 3. 对称密钥 K = KDF(Y^s_bytes || policy_bytes)
/// 4. C_0 = [s]·P2，C_j = [s·H1(p_j)]·P2
pub fn cp_abe_encrypt(
    public_key: &CpAbePublicKey,
    policy: &[String],
    key_length: usize,
) -> PksResult<(Vec<u8>, CpAbeCiphertext)> {
    if policy.is_empty() {
        return Err(PksError::InvalidOperation(
            pks_common::i18n::msg("CP-ABE encryption: policy attribute set must not be empty", &[]),
        ));
    }
    let curve = Sm9Curve::params();

    // 1. 随机 s ∈ [1, n-1]
    let s = loop {
        let mut s_bytes = [0u8; 32];
        rng::fill_random(&mut s_bytes)?;
        let s = U256::from_bytes_be(&s_bytes)?;
        if s.is_zero() || !s.lt(&curve.n) {
            continue;
        }
        break s;
    };

    // 2. Y^s = g_alpha^s（GT 幂运算）
    let gt_blinder = public_key.g_alpha.pow(&s);

    // 3. 对称密钥 K = KDF(Y^s || policy)
    let mut kdf_input = fp12_to_bytes(&gt_blinder);
    for attr in policy {
        kdf_input.extend_from_slice(attr.as_bytes());
    }
    let sym_key = crate::crypto::kdf::kdf(&kdf_input, key_length)?;

    // 4. C_0 = [s]·P2（锚点，🟠-3：s 是秘密随机数，P2 固定基，走 CT 固定基路径）
    let c0 = ec2_scalar_mul_p2_ct(&s, &curve);

    // 5. 每属性 C_j = [s·H1(p_j)]·P2（标量结合律：先合并标量，再 fixed-base CT 乘法）
    //
    //    原写法：[s]·([H1(p_j)]·P2) = [s]·h_pt（可变基，非 CT）
    //    改写后：combined = s·H1(p_j) mod n，c_j = [combined]·P2（固定基 CT）
    //    数学等价（标量乘法结合律），但后者走 ec2_scalar_mul_p2_ct 消除 timing 泄漏。
    let mut c_components = Vec::with_capacity(policy.len());
    for attr in policy {
        let h_i = attr_to_scalar(attr, &curve.n)?;
        let combined = s.mul_mod(&h_i, &curve.n);
        let c_j = ec2_scalar_mul_p2_ct(&combined, &curve);
        c_components.push((attr.clone(), c_j));
    }

    Ok((
        sym_key,
        CpAbeCiphertext {
            policy: policy.to_vec(),
            c0,
            c_components,
        },
    ))
}

// ============================================================================
// Decrypt
// ============================================================================

/// CP-ABE 解密
///
/// 用户属性集 S 需满足策略 P（AND 门：S ⊇ P）。
///
/// # 步骤（见 docs/sm9_cp_abe_research.md §4.3）
/// 1. 检查 user_key.attributes ⊇ ciphertext.policy
/// 2. 取第一个策略属性 p_1：
///    - e(D_{p_1}, C_{p_1}) = e(P1,P2)^(s(α+r))（属性哈希消去）
///    - e(D, C_0) = e(P1,P2)^(rs)（盲化份配对）
///    - 商 = e(P1,P2)^(sα) = Y^s
/// 3. 对称密钥 K = KDF(Y^s || policy)
pub fn cp_abe_decrypt(
    user_key: &CpAbeUserKey,
    ciphertext: &CpAbeCiphertext,
    key_length: usize,
) -> PksResult<Vec<u8>> {
    let curve = Sm9Curve::params();

    // 1. 检查用户属性集满足策略（AND 门：全部策略属性必须存在）
    for policy_attr in &ciphertext.policy {
        if !user_key.attributes.contains(policy_attr) {
            return Err(PksError::CryptoError(pks_common::i18n::msg(
                "CP-ABE decryption failed: user lacks policy attribute '{0}'",
                &[policy_attr],
            )));
        }
    }

    // 2. 对每个策略属性计算配对，验证一致性并恢复 Y^s
    // AND 门：每个属性都需验证。取第一个策略属性恢复 Y^s。
    let first_policy = &ciphertext.policy[0];

    // 找用户密钥中对应属性份 D_{p_1}
    let d_attr = user_key
        .attr_keys
        .iter()
        .find(|(a, _)| a == first_policy)
        .map(|(_, pt)| pt)
        .ok_or_else(|| {
            PksError::CryptoError(pks_common::i18n::msg("CP-ABE decryption: internal error — user key lacks policy attribute share", &[]))
        })?;

    // 找密文中对应 C_{p_1}
    let c_attr = ciphertext
        .c_components
        .iter()
        .find(|(a, _)| a == first_policy)
        .map(|(_, pt)| pt)
        .ok_or_else(|| PksError::CryptoError(pks_common::i18n::msg("CP-ABE decryption: internal error — ciphertext lacks policy attribute share", &[])))?;

    // 3. 配对计算（🟠-4：攻击者可控的密文点必须先验证 on-curve）
    // e(D_{p_1}, C_{p_1}) = e([(α+r)·H1⁻¹]·P1, [s·H1]·P2) = e(P1,P2)^(s(α+r))
    // c_attr 和 c0 来自密文，攻击者可构造任意 G2 点喂入 pairing
    if !super::g2::ec2_is_on_curve(c_attr, &curve) {
        return Err(PksError::CryptoError(
            pks_common::i18n::msg("CP-ABE decryption failed: C_{p_1} is not a valid SM9 G2 curve point", &[]),
        ));
    }
    if !super::g2::ec2_is_on_curve(&ciphertext.c0, &curve) {
        return Err(PksError::CryptoError(
            pks_common::i18n::msg("CP-ABE decryption failed: C_0 is not a valid SM9 G2 curve point", &[]),
        ));
    }
    let num = sm9_pairing(d_attr, c_attr, &curve);
    let den = sm9_pairing(&user_key.d_blind, &ciphertext.c0, &curve);

    // 4. 商 = num / den = e(P1,P2)^(s(α+r) - rs) = e(P1,P2)^(sα) = Y^s
    let den_inv = den.inv();
    let gt_blinder = num.mul(&den_inv);

    // 5. 验证：对剩余策略属性，检查 e(D_{p_j}, C_{p_j}) / e(D, C_0) == Y^s
    // AND 门语义——全部属性须验证一致
    for policy_attr in ciphertext.policy.iter().skip(1) {
        let d_j = user_key
            .attr_keys
            .iter()
            .find(|(a, _)| a == policy_attr)
            .map(|(_, pt)| pt);
        let c_j = ciphertext
            .c_components
            .iter()
            .find(|(a, _)| a == policy_attr)
            .map(|(_, pt)| pt);

        if let (Some(d_j), Some(c_j)) = (d_j, c_j) {
            // 🟠-4：c_j 来自密文（攻击者可控），配对前验证 on-curve
            if !super::g2::ec2_is_on_curve(c_j, &curve) {
                return Err(PksError::CryptoError(
                    pks_common::i18n::msg("CP-ABE decryption failed: C_{p_j} is not a valid SM9 G2 curve point", &[]),
                ));
            }
            let num_j = sm9_pairing(d_j, c_j, &curve);
            let ratio_j = num_j.mul(&den_inv);
            if ratio_j != gt_blinder {
                return Err(PksError::CryptoError(
                    pks_common::i18n::msg("CP-ABE decryption failed: attribute pairing verification inconsistent; ciphertext or key corrupt", &[]),
                ));
            }
        }
    }

    // 6. 派生对称密钥 K = KDF(Y^s || policy)
    let mut kdf_input = fp12_to_bytes(&gt_blinder);
    for attr in &ciphertext.policy {
        kdf_input.extend_from_slice(attr.as_bytes());
    }
    crate::crypto::kdf::kdf(&kdf_input, key_length)
}

// ============================================================================
// 辅助：Fp12 → bytes（与 SM9 wrap 一致的国标字节序）
// ============================================================================

/// Fp12 转国标字节序（384 字节），复用 SM9 key 模块的排列
fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    // 委托 SM9 key 模块的 pub(crate) 函数
    super::key::fp12_to_bytes(f)
}
