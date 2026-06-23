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
use super::super::field::{Fp, Fp12};
use super::super::rng;
use super::g2::{ec2_scalar_mul, g2_generator, EcPoint2};
use crate::error::{PksError, PksResult};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// 计算预计算配对值 g = e(P₁, P_pub)，用于签名加速
///
/// P₁ 是 G1 生成元（固定值），P_pub 是主公钥（G2 点）。
/// 预计算后签名不再需要运行配对运算（1.2s → 0.05s）。
fn compute_g_precomp(curve: &Sm9Curve, master_public: &EcPoint2) -> Fp12 {
    let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    super::pairing::sm9_pairing(&g1, master_public, curve)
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
#[derive(Debug, ZeroizeOnDrop)]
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

impl Sm9MasterKey {
    /// 生成新的 SM9 主密钥对
    pub fn generate() -> PksResult<Self> {
        let curve = Sm9Curve::params();
        let p2 = g2_generator(&curve);

        loop {
            let mut ks_bytes = [0u8; 32];
            rng::fill_random(&mut ks_bytes)?;
            let ks = U256::from_bytes_be(&ks_bytes)?;
            if ks.is_zero() || !ks.lt(&curve.n) {
                continue;
            }

            // 主公钥 Ppub = [ks]·P2（G2 上的点）
            let ppub = ec2_scalar_mul(&ks, &p2, &curve);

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

    /// 为用户标识生成私钥
    /// dB = [(ks + h1)^{-1} mod n] · G
    pub fn generate_user_key(&self, id: &[u8]) -> PksResult<Sm9UserKey> {
        let curve = &self.curve;
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // h1 = H1(ID)
        let h1 = hash_to_scalar(id, &curve.n)?;

        // t1 = ks + h1 mod n
        let t1 = self.master_private.add_mod(&h1, &curve.n);
        if t1.is_zero() {
            return Err(PksError::InvalidOperation(
                "SM9: ks + h1 == 0, choose different ID".to_string(),
            ));
        }

        // t2 = t1^{-1} mod n
        let t2 = t1.inv_mod(&curve.n);

        // dB = [t2]·G
        let private_point = super::pairing::scalar_mul_ec(&t2, &g, curve);

        Ok(Sm9UserKey {
            user_id: id.to_vec(),
            private_key: private_point,
            private_scalar: t2,
            master_public: self.master_public,
            g_precomp: self.g_precomp,
        })
    }

    /// 从字节恢复主密钥
    pub fn from_private_key(bytes: &[u8]) -> PksResult<Self> {
        let curve = Sm9Curve::params();
        let ks = U256::from_bytes_be(bytes)?;
        let p2 = g2_generator(&curve);
        // Ppub = [ks]·P2（G2 上的点）
        let ppub = ec2_scalar_mul(&ks, &p2, &curve);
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

/// H52 修复：将 Fp12 元素转为完整字节序列（12 个 Fp 分量，共 384 字节）。
///
/// Fp12 = Fp6[w]/(w²-v)，Fp6 = Fp2[v]/(v³-i)，Fp2 = Fp[i]/(i²+1)。
/// 序列化顺序：a.a.a, a.a.b, a.b.a, a.b.b, a.c.a, a.c.b,
///             b.a.a, b.a.b, b.b.a, b.b.b, b.c.a, b.c.b
pub(crate) fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    let mut out = Vec::with_capacity(384);
    // Fp6 a
    out.extend_from_slice(&f.a.a.a.v.to_bytes_be());
    out.extend_from_slice(&f.a.a.b.v.to_bytes_be());
    out.extend_from_slice(&f.a.b.a.v.to_bytes_be());
    out.extend_from_slice(&f.a.b.b.v.to_bytes_be());
    out.extend_from_slice(&f.a.c.a.v.to_bytes_be());
    out.extend_from_slice(&f.a.c.b.v.to_bytes_be());
    // Fp6 b
    out.extend_from_slice(&f.b.a.a.v.to_bytes_be());
    out.extend_from_slice(&f.b.a.b.v.to_bytes_be());
    out.extend_from_slice(&f.b.b.a.v.to_bytes_be());
    out.extend_from_slice(&f.b.b.b.v.to_bytes_be());
    out.extend_from_slice(&f.b.c.a.v.to_bytes_be());
    out.extend_from_slice(&f.b.c.b.v.to_bytes_be());
    out
}
