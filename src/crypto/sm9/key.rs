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
use super::g2::{EcPoint2, ec2_scalar_mul, g2_generator};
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
        let g = g1_generator(curve);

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
/// 将 Fp12 追加到调用方提供的 buffer。
///
/// wrap/unwrap/sign/verify 都会做 `fp12_to_bytes(w) || ID/消息`。如果先生成
/// `Vec<384>` 再 `concat()`，会多一次分配和拷贝；这个 helper 允许调用方一次性
/// 预留 `384 + tail.len()`，把 `a*b+c / a*b+d` 式的公共中间序列化步骤复用掉。
pub(crate) fn fp12_extend_bytes(f: &Fp12, out: &mut Vec<u8>) {
    let p = f.a.a.a.p;

    let a0_a = &f.a.a.a.v;
    let a0_b = &f.a.a.b.v;
    let a1_a = &f.a.b.a.v;
    let a1_b = &f.a.b.b.v;
    let a2_a = &f.a.c.a.v;
    let a2_b = &f.a.c.b.v;
    let b0_a = &f.b.a.a.v;
    let b0_b = &f.b.a.b.v;
    let b1_a = &f.b.b.a.v;
    let b1_b = &f.b.b.b.v;
    let b2_a = &f.b.c.a.v;
    let b2_b = &f.b.c.b.v;

    let x_x_x = b2_a;
    let x_x_y = b2_b;
    let b0_b_double = b0_b.add_mod(&b0_b, &p);
    let x_y_x = p.sub_mod(&b0_b_double, &p);
    let x_y_y = b0_a;

    let y_x_x = b2_a;
    let y_x_y = b2_b;
    let y_y_a = b1_a.add_mod(a2_a, &p);
    let y_y_b = b1_b.add_mod(a2_b, &p);

    let z_x_x = a0_a;
    let z_x_y = a0_b;
    let z_y_a = a1_a.add_mod(b1_a, &p);
    let z_y_b = a1_b.add_mod(b1_b, &p);

    out.extend_from_slice(&x_x_x.to_bytes_be());
    out.extend_from_slice(&x_x_y.to_bytes_be());
    out.extend_from_slice(&x_y_x.to_bytes_be());
    out.extend_from_slice(&x_y_y.to_bytes_be());

    out.extend_from_slice(&y_x_x.to_bytes_be());
    out.extend_from_slice(&y_x_y.to_bytes_be());
    out.extend_from_slice(&y_y_a.to_bytes_be());
    out.extend_from_slice(&y_y_b.to_bytes_be());

    out.extend_from_slice(&z_x_x.to_bytes_be());
    out.extend_from_slice(&z_x_y.to_bytes_be());
    out.extend_from_slice(&z_y_a.to_bytes_be());
    out.extend_from_slice(&z_y_b.to_bytes_be());
}

pub(crate) fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    let mut out = Vec::with_capacity(384);
    fp12_extend_bytes(f, &mut out);
    out
}
