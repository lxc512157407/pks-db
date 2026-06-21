//! SM2 数字签名（签名与验签）
//!
//! 基于 GB/T 32918.2-2016 国家标准。
//!
//! 实现成熟度: [Full]

use super::super::big_int::U256;
use super::super::constant_time::{constant_time_eq, crypto_retry_backoff};
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::sm3::Sm3Hash;
use super::key::Sm2KeyPair;
use super::key::{compute_za, DEFAULT_ID};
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
    /// 添加最大重试次数防止随机源异常导致无限循环。
    pub fn sign_with_id(keypair: &Sm2KeyPair, message: &[u8], id: &[u8]) -> PksResult<Self> {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        // ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
        let za = compute_za(&keypair.public_key, id)?;

        // e = SM3(ZA || M)，截断到曲线阶 n 对应位宽后约减
        let e = Self::compute_e(&za, message)?;

        // H48 修复：最大重试次数 100，防止 CSPRNG 故障时无限循环
        const MAX_RETRIES: usize = 100;
        for retry in 0..MAX_RETRIES {
            // S2.9：指数退避，避免随机源异常时高频忙等
            crypto_retry_backoff(retry);

            // S14.3：hedged nonce（确定性前缀 + 随机扰动）
            // 抗 bad RNG：即使 CSPRNG 失效，确定性前缀仍提供熵
            // 抗故障注入：每次签名 k 不同（aux_random 每次刷新）
            let k = crate::crypto::hedged_nonce::generate_hedged_nonce(
                &keypair.private_key,
                message,
            )?;

            // 计算签名核心数学；r/s 任一为 0 或 r+d=0 时重试
            if let Some((r, s)) = Self::compute_r_s(&e, &keypair.private_key, &k, &curve, &g) {
                return Ok(Self { r, s });
            }
        }
        Err(crate::error::PksError::CryptoError(
            "SM2 签名随机数生成失败（超过最大重试次数）".into(),
        ))
    }

    /// 用指定的随机数 k 进行签名（确定性签名，仅供 KAT 测试）
    ///
    /// GB/T 32918.5-2012 附录 A.2 给出了完整的签名示例，要求对照固定
    /// (dA, k, M, IDA) → (r, s) 向量逐字节验证。生产代码必须使用
    /// [`sign`](Self::sign) / [`sign_with_id`](Self::sign_with_id)，
    /// 它们用 hedged nonce 生成 k，禁止复用。
    ///
    /// 标记为 `#[doc(hidden)]` 是因为该接口仅供 KAT 测试调用，不应出现在
    /// rustdoc 公开文档中（铁律 17 私有函数测试策略方案 2）。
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

        // 标准测试向量按 GB/T 32918.5-2012 A.2 选定合法 k，单次调用必然成功；
        // 若失败说明实现与标准不一致，必须立即报错而非重试。
        let (r, s) =
            Self::compute_r_s(&e, &keypair.private_key, k, &curve, &g).ok_or_else(|| {
                crate::error::PksError::CryptoError(
                    "确定性签名 k 不合法（k=0 / k≥n / r=0 / r+d=0 / s=0）".into(),
                )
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
    fn compute_r_s(
        e: &U256,
        d: &U256,
        k: &U256,
        curve: &Sm2Curve,
        g: &EcPoint,
    ) -> Option<(U256, U256)> {
        // 合法性检查：k ∈ [1, n-1]
        if k.is_zero() || !k.lt(&curve.n) {
            return None;
        }

        // (x1, y1) = kG
        let point = curve.scalar_mul(k, g);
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

        // s = ((1 + d)^(-1) * (k - r*d)) mod n
        let one_plus_d = U256::ONE.add_mod(d, &curve.n);
        let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
        let r_times_d = r.mul_mod(d, &curve.n);
        let k_minus_rd = k.sub_mod(&r_times_d, &curve.n);
        let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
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
        let curve = Sm2Curve::params();

        // 检查 r, s ∈ [1, n-1]
        if sig.r.is_zero() || sig.s.is_zero() {
            return false;
        }
        if !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
            return false;
        }

        // ZA
        let za = match compute_za(public_key, id) {
            Ok(za) => za,
            Err(_) => return false,
        };

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(&za);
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
        let g = curve.generator();
        let sg = curve.scalar_mul(&sig.s, &g);
        let tp = curve.scalar_mul(&t, public_key);
        let point = curve.add(&sg, &tp);

        if point.is_infinity() {
            return false;
        }

        // 验证 r == (e + x1) mod n
        // S2.2: 使用常量时间比较，防止时序侧信道攻击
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

    /// 批量验证 SM2 签名（GPU 加速）
    #[allow(dead_code)]
    #[cfg(feature = "gpu")]
    pub fn batch_verify_signatures(
        public_keys: &[EcPoint],
        messages: &[&[u8]],
        signatures: &[Sm2Signature],
    ) -> Vec<bool> {
        super::encrypt::gpu_batch_verify(public_keys, messages, signatures)
    }
}
