//! SM9 密钥生成模块
//!
//! 包含主密钥（KGC）生成和用户私钥生成。
//! SM9 是基于标识的密码算法，无需数字证书。
//!
//! S2.15/S2.16: 主密钥与用户私钥离开作用域时自动清零（使用 `zeroize`）。
//!
//! 实现成熟度: [Partial]（主密钥生成不依赖配对已可用；用户私钥生成依赖 G2 标量乘法，配对链路完整但 KAT 仅覆盖错误路径）

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::Fp12;
use super::super::rng;
use super::g2::{EcPoint2, ec2_scalar_mul_p2_ct};
use super::pairing::g1_generator;
use crate::error::{PksError, PksResult};
use std::sync::{Mutex, OnceLock};
use zeroize::{Zeroize, ZeroizeOnDrop};

const G_PRECOMP_CACHE_CAP: usize = 8;
type GPrecompCacheKey = [u64; 16];

static G_PRECOMP_CACHE: OnceLock<Mutex<Vec<(GPrecompCacheKey, Fp12)>>> = OnceLock::new();

fn g_precomp_cache_key(master_public: &EcPoint2) -> GPrecompCacheKey {
    let x = &master_public.x;
    let y = &master_public.y;
    [
        x.a.v.words[0],
        x.a.v.words[1],
        x.a.v.words[2],
        x.a.v.words[3],
        x.b.v.words[0],
        x.b.v.words[1],
        x.b.v.words[2],
        x.b.v.words[3],
        y.a.v.words[0],
        y.a.v.words[1],
        y.a.v.words[2],
        y.a.v.words[3],
        y.b.v.words[0],
        y.b.v.words[1],
        y.b.v.words[2],
        y.b.v.words[3],
    ]
}

/// 计算预计算配对值 g = e(P₁, P_pub)，用于签名加速。
///
/// P₁ 是 G1 生成元（固定值），P_pub 是主公钥（G2 点）。
/// Phase 3E 增加了进程级小缓存：缓存键只包含公开主公钥坐标，不包含随机数、
/// 密文、会话密钥或用户私钥材料。
///
/// 踩坑记录：SM9 加密/签名协议本身含随机数，不能缓存最终签名、密文或 KDF 会话密钥；
/// 这里只缓存确定性的公开 pairing 中间值 `e(P₁, P_pub)`，和 Phase 2 的 master-key
/// 生命周期缓存语义一致，用于避免 `from_private_key()` / `verify()` / `wrap()` 重复计算同一值。
pub(crate) fn compute_g_precomp(curve: &Sm9Curve, master_public: &EcPoint2) -> Fp12 {
    let key = g_precomp_cache_key(master_public);
    let cache = G_PRECOMP_CACHE.get_or_init(|| Mutex::new(Vec::new()));

    if let Ok(mut entries) = cache.lock()
        && let Some(pos) = entries
            .iter()
            .position(|(cached_key, _)| *cached_key == key)
    {
        let (_, value) = entries.remove(pos);
        entries.insert(0, (key, value));
        return value;
    }

    let g1 = g1_generator(curve);
    let value = super::pairing::sm9_pairing(&g1, master_public, curve);

    if let Ok(mut entries) = cache.lock() {
        entries.insert(0, (key, value));
        entries.truncate(G_PRECOMP_CACHE_CAP);
    }

    value
}

/// SM9 主密钥（KGC — 密钥生成中心）
///
/// H49: master_public 改为 G2 点（EcPoint2），符合 SM9 标准。
/// Ppub = [ks]·P2，其中 P2 是 G2 生成元。
///
/// S2.15: 使用 `ZeroizeOnDrop` 在 Drop 时擦除主私钥 ks。
///
/// `g_precomp` = e(P₁, P_pub) 是预计算的配对值，用于签名加速。
/// 在 `generate()` 时计算一次，后续签名跳过配对运算（1.2s → 0.05s）。
///
/// 🟡-8 修复：移除 `#[derive(Debug)]`，手写 Debug 把 master_private 脱敏为 `<redacted>`，
/// 防止日志/调试输出意外泄露主私钥。
#[derive(ZeroizeOnDrop)]
pub struct Sm9MasterKey {
    #[zeroize(skip)]
    pub master_public: EcPoint2,
    pub master_private: U256,
    #[zeroize(skip)]
    pub(crate) curve: Sm9Curve,
    /// 预计算配对值 g = e(P₁, P_pub)，公开参数无需清零
    #[zeroize(skip)]
    pub(crate) g_precomp: Fp12,
}

impl std::fmt::Debug for Sm9MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sm9MasterKey")
            .field("master_public", &self.master_public)
            .field("master_private", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Sm9MasterKey {
    /// 生成新的 SM9 主密钥对
    pub fn generate() -> PksResult<Self> {
        let curve = Sm9Curve::params();

        loop {
            let mut ks_bytes = [0u8; 32];
            rng::fill_random(&mut ks_bytes)?;
            let ks = U256::from_bytes_be(&ks_bytes)?;
            if ks.is_zero() || !ks.lt(&curve.n) {
                continue;
            }

            // 主公钥 Ppub = [ks]·P2（G2 上的点，ks 主密钥走常量时间窗口标量乘，CRYPTO-003 修复）
            let ppub = ec2_scalar_mul_p2_ct(&ks, &curve);

            // 预计算 g = e(P₁, P_pub)，签名时跳过配对
            let g_precomp = compute_g_precomp(&curve, &ppub);

            return Ok(Self {
                master_public: ppub,
                master_private: ks,
                curve: Sm9Curve::params(),
                g_precomp,
            });
        }
    }

    /// 使用预计算配对值进行 SM9 密钥封装
    pub fn wrap_key(&self, id: &[u8], key_length: usize) -> PksResult<(Vec<u8>, Vec<u8>)> {
        super::wrap::sm9_wrap_with_g_precomp(&self.g_precomp, id, key_length)
    }

    /// 为用户标识生成私钥
    /// dB = [(ks + h1)^{-1} mod n] · G
    ///
    /// 国标要求 h1 = H1(ID || hid)，hid=0x01 为签名标识（GB/T 38635.1-2020 §6.2）
    pub fn generate_user_key(&self, id: &[u8]) -> PksResult<Sm9UserKey> {
        let curve = &self.curve;

        // h1 = H1(ID || hid)，hid=0x01 为签名场景标识
        let mut h1_input = id.to_vec();
        h1_input.push(0x01);
        let h1 = hash_to_scalar(&h1_input, &curve.n)?;

        // t1 = ks + h1 mod n
        let t1 = self.master_private.add_mod(&h1, &curve.n);
        if t1.is_zero() {
            return Err(PksError::InvalidOperation(
                "SM9: ks + h1 == 0, choose different ID".to_string(),
            ));
        }

        // t2 = ks * t1^{-1} mod n（GB/T 38635：dB = [ks/(ks+h1)]·P1）
        let t2 = self.master_private.mul_mod(&t1.inv_mod(&curve.n), &curve.n);

        // dB = [t2]·P1（t2 是秘密用户私钥标量，P1 固定基，走常量时间窗口标量乘，CRYPTO-002 修复）
        let private_point = super::pairing::scalar_mul_p1_secret_window(&t2, curve);

        Ok(Sm9UserKey {
            user_id: id.to_vec(),
            private_key: private_point,
            private_scalar: t2,
            master_public: self.master_public,
            g_precomp: self.g_precomp,
        })
    }

    /// 从字节恢复主密钥
    ///
    /// 安全检查：
    /// - 拒绝空字节输入（会导致零私钥）
    /// - 拒绝短于 32 字节的输入（左侧填充零会导致弱私钥）
    /// - 拒绝零私钥（会导致恒等点主公钥，破坏安全性）
    /// - 拒绝大于或等于曲线阶数的私钥（不在有效范围内）
    pub fn from_private_key(bytes: &[u8]) -> PksResult<Self> {
        // 安全检查 1：拒绝空字节输入
        if bytes.is_empty() {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "SM9: from_private_key rejects empty input (would yield zero private key)",
                &[],
            )));
        }

        // 安全检查 2：拒绝短于 32 字节的输入（左侧填充零会导致弱私钥）
        if bytes.len() < 32 {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "SM9: from_private_key rejects short input ({0} bytes < 32, would yield weak private key)",
                &[&bytes.len().to_string()],
            )));
        }

        let curve = Sm9Curve::params();
        let ks = U256::from_bytes_be(bytes)?;

        // 安全检查 3：拒绝零私钥（会导致恒等点主公钥，破坏安全性）
        if ks.is_zero() {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "SM9: from_private_key rejects zero private key (would yield identity-point master public key)",
                &[],
            )));
        }

        // 安全检查 4：拒绝大于或等于曲线阶数的私钥（不在有效范围内）
        if !ks.lt(&curve.n) {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "SM9: from_private_key rejects invalid private key (must be below curve order n)",
                &[],
            )));
        }

        // Ppub = [ks]·P2（G2 上的点，ks 主密钥走常量时间窗口标量乘，CRYPTO-003 修复）
        let ppub = ec2_scalar_mul_p2_ct(&ks, &curve);
        let g_precomp = compute_g_precomp(&curve, &ppub);
        Ok(Self {
            master_public: ppub,
            master_private: ks,
            curve,
            g_precomp,
        })
    }
}

/// SM9 用户私钥
///
/// H49: master_public 改为 EcPoint2（G2 点）。
///
/// S2.16: 离开作用域时擦除私钥点与标量，防止用户私钥残留。
#[derive(Debug, Clone)]
pub struct Sm9UserKey {
    pub user_id: Vec<u8>,
    /// 私钥点 dB（G1 椭圆曲线上的点）
    pub private_key: EcPoint,
    /// 私钥标量 t2 = (ks + h1)^{-1} mod n（S14.3 hedged nonce 种子 + 密钥解封运算）
    pub(crate) private_scalar: U256,
    /// 主公钥（G2 点）
    pub master_public: EcPoint2,
    /// 预计算配对值 g = e(P₁, P_pub)，签名时跳过配对运算
    pub(crate) g_precomp: Fp12,
}

/// S2.16: 用户私钥离开作用域时清零。
///
/// 同时清零私钥点（x、y 坐标）与私钥标量，避免敏感数据残留。
impl Drop for Sm9UserKey {
    fn drop(&mut self) {
        self.private_key.x.v.zeroize();
        self.private_key.y.v.zeroize();
        self.private_scalar.zeroize();
    }
}

/// 将数据哈希为标量（mod n），使用 MGF1-SM3
///
/// 委托给 [`super::hash::hash_to_scalar`]。
///
/// # BREAKING CHANGE（Plan 16 S16.1）
///
/// 旧版使用单次 SM3 + 非常时 mod-reduce。
/// 新版使用 MGF1-SM3（GB/T 38635.1-2020 §5.4.2.1）+ 常量时模约简。
pub(crate) use super::hash::hash_to_scalar;

/// KDF 已迁移至 crypto::kdf（H50 消除与 SM2 的重复实现）
pub(crate) use super::super::kdf::kdf;

/// H52 + S15.4：Fp12 内部塔结构 → 国标兼容字节序的系数排列。
///
/// **内部塔**（PKS-DB 计算用）：`Fp12 = Fp6[w]/(w²-v)`，`Fp6 = Fp2[v]/(v³-u)`。
/// **国标塔**（GB/T 38635 序列化用）：`Fp12 = Fp4[ω]/(ω³-γ)`，`Fp4 = Fp2[γ]/(γ²-u)`。
///
/// 同构映射：`γ = v·w`，`ω = w`。由此导出 Fp2 级排列：
///
/// ```text
/// [g₀, g₁, g₂, g₃, g₄, g₅] = [a₀, b₁, b₀, a₂, a₁, b₂]
///  1   γ   ω  γω  ω² γω²
/// ```
///
/// 国标序列化顺序（Fp12→Fp4→Fp2 逐层，每层高位系数在前）：
/// `c2(ω²) → c1(ω) → c0(1)`；Fp4 内 `γ系数 → 常数`；Fp2 内 `u系数 → 常数`。
///
/// 返回 12 个 Fp 系数（U256 值拷贝），排列顺序与 [`fp12_extend_bytes`] 一致。
fn fp12_gb_coefficients(f: &Fp12) -> [U256; 12] {
    // Fp12 { a: Fp6 { a:a0, b:a1, c:a2 }, b: Fp6 { a:b0, b:b1, c:b2 } }
    // Fp2 { a: real(1系数), b: imag(u系数) }
    let a0_re = f.a.a.a.v;
    let a0_im = f.a.a.b.v;
    let a1_re = f.a.b.a.v;
    let a1_im = f.a.b.b.v;
    let a2_re = f.a.c.a.v;
    let a2_im = f.a.c.b.v;
    let b0_re = f.b.a.a.v;
    let b0_im = f.b.a.b.v;
    let b1_re = f.b.b.a.v;
    let b1_im = f.b.b.b.v;
    let b2_re = f.b.c.a.v;
    let b2_im = f.b.c.b.v;

    // c2 = a1 + b2·γ  (ω² 系数)
    // c1 = b0 + a2·γ  (ω 系数)
    // c0 = a0 + b1·γ  (常数)
    [
        b2_im, b2_re, // γω²·u, γω²
        a1_im, a1_re, //  ω²·u,  ω²
        a2_im, a2_re, //  γω·u,   γω
        b0_im, b0_re, //   ω·u,    ω
        b1_im, b1_re, //   γ·u,    γ
        a0_im, a0_re, //     u,    1
    ]
}

/// H52 + S15.4：将 Fp12 元素转为 GB/T 38635 兼容字节序列（12 个 Fp 分量，共 384 字节）。
///
/// 调用 [`fp12_gb_coefficients`] 做基底变换，再按国标顺序序列化。
/// wrap/unwrap/sign/verify 都用到此函数。如果先生成 `Vec<384>` 再 `concat()`
/// 会多一次分配和拷贝；此 helper 允许调用方一次性预留 `384 + tail.len()`。
pub(crate) fn fp12_extend_bytes(f: &Fp12, out: &mut Vec<u8>) {
    let coefs = fp12_gb_coefficients(f);
    // 输出顺序：x 块 → y 块 → z 块，每块内先实部后虚部
    for c in &coefs {
        out.extend_from_slice(&c.to_bytes_be());
    }
}

pub(crate) fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    let mut out = Vec::with_capacity(384);
    fp12_extend_bytes(f, &mut out);
    out
}
