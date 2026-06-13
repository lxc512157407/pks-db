/// SM9 密钥生成模块
///
/// 包含主密钥（KGC）生成和用户私钥生成。
/// SM9 是基于标识的密码算法，无需数字证书。

use super::super::big_int::{U256, U512};
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::{Fp, Fp12, Fp2, Fp6};
use super::super::rng;
use super::super::sm3::Sm3Hash;
use crate::error::{PksError, PksResult};

/// SM9 主密钥（KGC — 密钥生成中心）
#[derive(Debug)]
pub struct Sm9MasterKey {
    pub master_public: EcPoint,
    pub master_private: U256,
    pub(crate) curve: Sm9Curve,
}

impl Sm9MasterKey {
    /// 生成新的 SM9 主密钥对
    pub fn generate() -> PksResult<Self> {
        let curve = Sm9Curve::params();
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        loop {
            let mut ks_bytes = [0u8; 32];
            rng::fill_random(&mut ks_bytes)?;
            let ks = U256::from_bytes_be(&ks_bytes);
            if ks.is_zero() || !ks.lt(&curve.n) {
                continue;
            }

            // 主公钥 Ppub = [ks]·G
            let ppub = super::pairing::scalar_mul_ec(&ks, &g, &curve);

            return Ok(Self {
                master_public: ppub,
                master_private: ks,
                curve: Sm9Curve::params(),
            });
        }
    }

    /// 为用户标识生成私钥
    /// dB = [(ks + h1)^{-1} mod n] · G
    pub fn generate_user_key(&self, id: &[u8]) -> PksResult<Sm9UserKey> {
        let curve = &self.curve;
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // h1 = H1(ID)
        let h1 = hash_to_scalar(id, &curve.n);

        // t1 = ks + h1 mod n
        let t1 = self.master_private.add_mod(&h1, &curve.n);
        if t1.is_zero() {
            return Err(PksError::InvalidOperation(
                "SM9: ks + h1 == 0, choose different ID".to_string()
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
        })
    }

    /// 从字节恢复主密钥
    pub fn from_private_key(bytes: &[u8]) -> Self {
        let curve = Sm9Curve::params();
        let ks = U256::from_bytes_be(bytes);
        let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
        let ppub = super::pairing::scalar_mul_ec(&ks, &g, &curve);
        Self {
            master_public: ppub,
            master_private: ks,
            curve,
        }
    }
}

/// SM9 用户私钥
#[derive(Debug, Clone)]
pub struct Sm9UserKey {
    pub user_id: Vec<u8>,
    /// 私钥点 dB（椭圆曲线上的点）
    pub private_key: EcPoint,
    /// 私钥标量 t2 = (ks + h1)^{-1} mod n（用于密钥解封等运算）
    #[allow(dead_code)]
    pub(crate) private_scalar: U256,
    /// 主公钥引用
    pub master_public: EcPoint,
}

/// 将数据哈希为标量（mod n），使用 SM3
pub(crate) fn hash_to_scalar(data: &[u8], n: &U256) -> U256 {
    let hash = Sm3Hash::hash(data);
    let h = U256::from_bytes_be(&hash);
    // h mod n：使用 U512 mod_reduce
    h.mul_wide(&U256::ONE).mod_reduce(n)
}

/// KDF（密钥派生函数，基于 SM3，符合 GM/T 0044 标准）
pub(crate) fn kdf(z: &[u8], klen: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(klen);
    let mut ct: u32 = 1;
    while output.len() < klen {
        let mut hasher = Sm3Hash::new();
        hasher.update(z);
        hasher.update(&ct.to_be_bytes());
        let hash = hasher.finalize();
        let take = (klen - output.len()).min(32);
        output.extend_from_slice(&hash[..take]);
        ct += 1;
    }
    output
}

/// 将 Fp12 元素转为字节序列（取 a.a.a 分量，即最低层 Fp 值）
pub(crate) fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    f.a.a.a.v.to_bytes_be().to_vec()
}
