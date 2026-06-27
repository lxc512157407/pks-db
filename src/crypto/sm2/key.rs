//! SM2 密钥对及用户标识杂凑值计算
//!
//! 包含密钥对生成、导入导出、ZA 杂凑值计算等功能。
//!
//! S2.15: 使用 `zeroize::ZeroizeOnDrop` 自动在离开作用域时擦除私钥，
//! 替代手写的 `Drop` + `write_volatile`，保证不遗漏字段并避免被优化掉。
//!
//! 实现成熟度: [Full]

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::field::Fp;
use super::super::rng;
use super::super::sm3::Sm3Hash;
use crate::error::{PksError, PksResult};
use zeroize::ZeroizeOnDrop;

/// SM2 密钥对
#[derive(Debug, ZeroizeOnDrop)]
pub struct Sm2KeyPair {
    pub private_key: U256,
    #[zeroize(skip)]
    pub public_key: EcPoint,
}

impl Sm2KeyPair {
    /// 生成新的 SM2 密钥对
    pub fn generate() -> PksResult<Self> {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        // 生成随机私钥 d ∈ [1, n-1]
        let mut key_bytes = [0u8; 32];
        loop {
            rng::fill_random(&mut key_bytes)?;
            let d = U256::from_bytes_be(&key_bytes)?;
            if !d.is_zero() && d.lt(&curve.n) {
                let pk = curve.scalar_mul(&d, &g);
                return Ok(Self {
                    private_key: d,
                    public_key: pk,
                });
            }
        }
    }

    /// 从私钥字节恢复密钥对
    ///
    /// H51 修复：验证私钥 d ∈ [1, n-1]，d=0 或 d≥n 时返回错误。
    pub fn from_private_key(bytes: &[u8]) -> PksResult<Self> {
        let curve = Sm2Curve::params();
        let d = U256::from_bytes_be(bytes)?;
        if d.is_zero() || !d.lt(&curve.n) {
            return Err(PksError::ValidationError(
                "SM2 私钥不在有效范围 [1, n-1]".into(),
            ));
        }
        let pk = curve.scalar_mul(&d, &curve.generator());
        Ok(Self {
            private_key: d,
            public_key: pk,
        })
    }

    /// 导出私钥（32 字节）
    pub fn export_private_key(&self) -> [u8; 32] {
        self.private_key.to_bytes_be()
    }

    /// 导出公钥（65 字节：04 || x || y）
    pub fn export_public_key(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(65);
        out.push(0x04); // 非压缩格式
        out.extend_from_slice(&self.public_key.x.v.to_bytes_be());
        out.extend_from_slice(&self.public_key.y.v.to_bytes_be());
        out
    }

    /// 从公钥字节恢复密钥对（仅含公钥，私钥为 0）
    ///
    /// SPKI 导入时使用，返回的 `Sm2KeyPair` 不包含有效私钥。
    pub fn from_public_key_bytes(pub_bytes: &[u8]) -> PksResult<Self> {
        if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
            return Err(PksError::ValidationError(format!(
                "SM2 公钥必须为 65 字节非压缩格式（首字节 0x04），实际 {} 字节",
                pub_bytes.len()
            )));
        }
        let curve = Sm2Curve::params();
        let p = curve.p;
        let x = U256::from_bytes_be(&pub_bytes[1..33])?;
        let y = U256::from_bytes_be(&pub_bytes[33..65])?;
        let x_fp = Fp::new(x, p);
        let y_fp = Fp::new(y, p);
        let pk = EcPoint::new(x_fp, y_fp);
        // 验证点在曲线上
        if !curve.is_on_curve(&pk) {
            return Err(PksError::ValidationError(
                "SM2 公钥点不在椭圆曲线上".into(),
            ));
        }
        Ok(Self {
            private_key: U256::ZERO,
            public_key: pk,
        })
    }
}

/// L35 修复：SM2 标准 (GB/T 32918.2-2016) 默认用户标识
pub const DEFAULT_ID: &[u8] = b"1234567812345678";

/// 计算用户标识杂凑值 ZA
/// ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
pub fn compute_za(public_key: &EcPoint, id: &[u8]) -> PksResult<[u8; 32]> {
    let curve = Sm2Curve::params();
    let id_bits = id
        .len()
        .checked_mul(8)
        .ok_or_else(|| PksError::ValidationError("ID 长度溢出".into()))?;
    if id_bits > u16::MAX as usize {
        return Err(PksError::ValidationError(format!(
            "ID 长度 {} 超过 SM2 上限 {} 字节",
            id.len(),
            8191
        )));
    }
    let entl = (id_bits as u16).to_be_bytes();

    let mut hasher = Sm3Hash::new();
    hasher.update(&entl);
    hasher.update(id);
    hasher.update(&curve.a.to_bytes_be());
    hasher.update(&curve.b.to_bytes_be());
    hasher.update(&curve.gx.to_bytes_be());
    hasher.update(&curve.gy.to_bytes_be());
    hasher.update(&public_key.x.v.to_bytes_be());
    hasher.update(&public_key.y.v.to_bytes_be());
    Ok(hasher.finalize())
}
