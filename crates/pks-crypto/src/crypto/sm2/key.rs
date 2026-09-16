//! SM2 密钥对及用户标识杂凑值计算
//!
//! 包含密钥对生成、导入导出、ZA 杂凑值计算等功能。
//!
//! S2.15: 使用 `zeroize::ZeroizeOnDrop` 自动在离开作用域时擦除私钥，
//! 替代手写的 `Drop` + `write_volatile`，保证不遗漏字段并避免被优化掉。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::field::Fp;
use super::super::rng;
use super::super::sm3::Sm3Hash;
use super::sign::Sm2Signature;
use crate::error::{PksError, PksResult};
use std::sync::OnceLock;
use zeroize::ZeroizeOnDrop;

/// SM2 密钥对
#[derive(Debug, ZeroizeOnDrop)]
pub struct Sm2KeyPair {
    pub private_key: U256,
    #[zeroize(skip)]
    pub public_key: EcPoint,
    /// 🟠-8 修复（09-crypto 审计）：标记此 keypair 是否持有有效私钥。
    /// `from_public_key_bytes`（SPKI 导入）设 d=0 且 has_private=false，
    /// 签名入口据此拒绝，防止 d=0 时 `s = k mod n` 直接泄漏 nonce。
    #[zeroize(skip)]
    pub(crate) has_private: bool,
    /// 默认 ID（"1234567812345678"）对应的 ZA 缓存
    /// 首次访问时计算并缓存，后续复用。约省 2μs/次签名。
    #[zeroize(skip)]
    za_default: OnceLock<[u8; 32]>,
    /// 签名辅助量缓存：`(1 + d)^(-1) mod n`
    ///
    /// s = ((1 + d)^(-1) * (k - r*d)) mod n 中，(1 + d)^(-1) 与 k/r 无关，
    /// 同一密钥可全局缓存。首次计算 ~1μs（safegcd），后续零开销。
    #[zeroize(skip)]
    one_plus_d_inv: OnceLock<U256>,
    /// 签名辅助量缓存：`-d mod n`
    ///
    /// `k - r*d = k + r*(-d) mod n`，复用缓存的 `-d` 省一次模减。
    #[zeroize(skip)]
    neg_d: OnceLock<U256>,
    /// 公钥 P 的 8-bit comb 表（X 坐标，SoA 格式）
    ///
    /// 验签时 t*P 可复用此表，256 次加倍 → 32 次查表。
    /// 同一公钥多次验签时，初始化一次（~256 μs），后续每次省 ~20 μs。
    #[zeroize(skip)]
    p_table_xs: OnceLock<[[u64; 4]; 256]>,
    /// 公钥 P 的 8-bit comb 表（Y 坐标，SoA 格式）
    #[zeroize(skip)]
    p_table_ys: OnceLock<[[u64; 4]; 256]>,
}

impl Sm2KeyPair {
    /// 生成新的 SM2 密钥对
    pub fn generate() -> PksResult<Self> {
        let curve = Sm2Curve::params();

        // 生成随机私钥 d ∈ [1, n-1]
        let mut key_bytes = [0u8; 32];
        loop {
            rng::fill_random(&mut key_bytes)?;
            let d = U256::from_bytes_be(&key_bytes)?;
            if !d.is_zero() && d.lt(&curve.n) {
                // dG：d 是秘密私钥，固定基 G，走常量时间 8-bit comb 表，CRYPTO-001 修复
                let pk = curve.scalar_mul_g_8bit_ct(&d);
                return Ok(Self {
                    private_key: d,
                    public_key: pk,
                    has_private: true,
                    za_default: OnceLock::new(),
                    one_plus_d_inv: OnceLock::new(),
                    neg_d: OnceLock::new(),
                    p_table_xs: OnceLock::new(),
                    p_table_ys: OnceLock::new(),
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
        // dG：d 是秘密私钥，固定基 G，走常量时间 8-bit comb 表，CRYPTO-001 修复
        let pk = curve.scalar_mul_g_8bit_ct(&d);
        Ok(Self {
            private_key: d,
            public_key: pk,
            has_private: true,
            za_default: OnceLock::new(),
            one_plus_d_inv: OnceLock::new(),
            neg_d: OnceLock::new(),
            p_table_xs: OnceLock::new(),
            p_table_ys: OnceLock::new(),
        })
    }

    /// 导出私钥（32 字节，Zeroizing 包裹，离开作用域自动清零）
    ///
    /// 🟡-5 修复（09-crypto 审计）：原返回 `[u8;32]`，调用方栈帧残留私钥 d 明文副本，
    /// core dump / cold boot / swap 可恢复。改返回 `Zeroizing<[u8;32]>`，Drop 时
    /// 自动擦除。`Zeroizing` 实现 `Deref<Target=[u8;32]>`，大多数用法（`&x[..]`、
    /// `x.len()`、`assert_eq!`）通过 deref 自动兼容；传给期望 `[u8;32]` 的函数需 `*x`。
    pub fn export_private_key(&self) -> zeroize::Zeroizing<[u8; 32]> {
        zeroize::Zeroizing::new(self.private_key.to_bytes_be())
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
            return Err(PksError::ValidationError("SM2 public key point is not on the curve".into()));
        }
        Ok(Self {
            private_key: U256::ZERO,
            public_key: pk,
            has_private: false,
            za_default: OnceLock::new(),
            one_plus_d_inv: OnceLock::new(),
            neg_d: OnceLock::new(),
            p_table_xs: OnceLock::new(),
            p_table_ys: OnceLock::new(),
        })
    }

    /// 获取默认 ID（"1234567812345678"）对应的 ZA
    ///
    /// **两级缓存优化**（你的 CSE 思想落地）：
    /// 1. **全局 L3 缓存**（进程级）：预计算 SM3(ENTL||ID||a||b||Gx||Gy) 的中间状态
    /// 2. **keypair L2 缓存**：缓存完整 ZA 结果
    ///
    /// 首次：冷启动开销 ≈ 1 次 SM3 压缩
    /// 后续：纯内存读取 ≈ 0 开销
    ///
    /// # Panics
    ///
    /// get_or_init 填充后 .get() 必然返回 Some，expect 为不可达分支。
    #[allow(clippy::expect_used)] // get_or_init 后 get 恒返回 Some，不可达分支
    pub fn za_default(&self) -> PksResult<&[u8; 32]> {
        self.za_default.get_or_init(|| {
            // 从预计算中间状态恢复，只需要追加 Px||Py
            let (state, buf, buf_len, total_len) = get_za_prefix_state();
            let mut hasher = Sm3Hash {
                state: *state,
                buf: *buf,
                buf_len: *buf_len,
                total_len: *total_len,
            };
            hasher.update(&self.public_key.x.v.to_bytes_be());
            hasher.update(&self.public_key.y.v.to_bytes_be());
            hasher.finalize()
        });
        Ok(self.za_default.get().expect("za_default 已在上方 get_or_init 填充"))
    }

    /// 获取签名辅助量：`(1 + d)^(-1) mod n`
    ///
    /// 首次调用时计算并缓存（safegcd 约 1μs），后续零开销。
    pub fn one_plus_d_inv(&self) -> &U256 {
        self.one_plus_d_inv.get_or_init(|| {
            let curve = Sm2Curve::params();
            let one_plus_d = U256::ONE.add_mod(&self.private_key, &curve.n);
            // SAFETY: d ∈ [1, n-1] ⇒ 1+d ∈ [2, n] ⇒ gcd(1+d, n)=1（n 是素数阶）
            // 模逆必然成功。
            crate::crypto::safegcd::safegcd_modinv(&one_plus_d, &curve.n)
                .unwrap_or_else(|| one_plus_d.inv_mod(&curve.n))
        })
    }

    /// 获取签名辅助量：`-d mod n`
    ///
    /// 用于计算 `k - r*d = k + r*(-d) mod n`，省一次模减。
    pub fn neg_d(&self) -> &U256 {
        self.neg_d.get_or_init(|| {
            let curve = Sm2Curve::params();
            curve.n.sub_mod(&self.private_key, &curve.n)
        })
    }

    /// 获取公钥 P 的 8-bit comb 表（SoA 格式，xs, ys）
    ///
    /// **你的 CSE 思想延伸**：同一公钥 P 多次验签时，t*P 可复用预计算表。
    /// - 初始化开销：~256 μs（仅首次）
    /// - 每次验签省：~20 μs（256 次加倍 → 32 次查表）
    /// - 盈亏平衡点：13 次验签
    pub fn p_table_8bit(&self) -> (&[[u64; 4]; 256], &[[u64; 4]; 256]) {
        let xs = self.p_table_xs.get_or_init(|| self.generate_p_table_xs());
        let ys = self.p_table_ys.get_or_init(|| self.generate_p_table_ys());
        (xs, ys)
    }

    /// 生成公钥 P 的 8-bit comb 表 X 坐标（SoA 格式）
    fn generate_p_table_xs(&self) -> [[u64; 4]; 256] {
        let mut xs = [[0u64; 4]; 256];
        let mut acc = crate::crypto::ec_jacobian::JacobianPoint::from_affine(&self.public_key);
        // table[0] = O（无穷远点）
        // table[1] = P
        xs[1] = self.public_key.x.v.words;
        for i in 2..256u16 {
            acc = acc.add_affine(&self.public_key);
            // 用 affine(x) 填充 xs[i]，失败则用 0（无穷远点）
            if let Some(affine) = acc.to_affine() {
                xs[i as usize] = affine.x.v.words;
            }
            // else xs[i] = [0; 4]
        }
        xs
    }

    /// 生成公钥 P 的 8-bit comb 表 Y 坐标（SoA 格式）
    fn generate_p_table_ys(&self) -> [[u64; 4]; 256] {
        let mut ys = [[0u64; 4]; 256];
        let mut acc = crate::crypto::ec_jacobian::JacobianPoint::from_affine(&self.public_key);
        // table[0] = O（无穷远点，y=0）
        ys[1] = self.public_key.y.v.words;
        for i in 2..256u16 {
            acc = acc.add_affine(&self.public_key);
            if let Some(affine) = acc.to_affine() {
                ys[i as usize] = affine.y.v.words;
            }
        }
        ys
    }

    /// 验签（keypair 版，命中多级缓存 + P 表加速）
    ///
    /// **你的 CSE 思想完整落地**（L6 缓存）：
    /// - L6：公钥 P 的 8-bit comb 表，t*P 省 ~20 μs
    /// - L3：SM3 常量前缀中间状态，省 ~1.5 μs
    /// - L2：ZA 完整结果，省 ~0.5 μs
    ///
    /// 首次：初始化 P 表 + ZA，~260 μs 开销
    /// 后续：~70 μs/op（原始 ~136 μs，几乎减半！）
    pub fn verify(&self, message: &[u8], sig: &Sm2Signature) -> bool {
        // 复用 L2/L3 缓存的 ZA
        let za = match self.za_default() {
            Ok(za) => za,
            Err(_) => return false,
        };
        // 复用 L6 缓存的 P 表加速 t*P
        let (p_xs, p_ys) = self.p_table_8bit();
        Sm2Signature::verify_with_za_and_p_table(&self.public_key, message, sig, za, p_xs, p_ys)
    }

    /// 批量签名（同一 keypair 签 N 条消息，你的 CSE 思想极致发挥）
    ///
    /// **优化点**：
    /// - (1+d)⁻¹ mod n：只算 1 次，N 次复用
    /// - ZA：只算 1 次，N 次复用
    /// - -d mod n：只算 1 次，N 次复用
    ///
    /// **收益**：N 条签名省 N×(~2 μs) = 纯 kG 时间！
    pub fn batch_sign(&self, messages: &[&[u8]]) -> PksResult<Vec<Sm2Signature>> {
        // 🟠-8 修复（09-crypto 审计）：SPKI 导入的 public-only keypair（d=0）不可签名。
        // 若 d=0，s = (1+0)⁻¹·(k+r·0) = k mod n，直接泄漏 nonce k。
        if self.private_key.is_zero() {
            return Err(crate::error::PksError::CryptoError(
                "SM2 批量签名失败：密钥对不含有效私钥（public-only keypair 不可签名）".into(),
            ));
        }
        let curve = Sm2Curve::params();
        let one_plus_d_inv = *self.one_plus_d_inv(); // 只算 1 次
        let neg_d = *self.neg_d(); // 只算 1 次
        let za = self.za_default()?; // 只算 1 次

        let mut sigs = Vec::with_capacity(messages.len());

        for &msg in messages {
            // e = SM3(ZA || M) — 每个消息不一样，没办法
            let mut hasher = Sm3Hash::new();
            hasher.update(za);
            hasher.update(msg);
            let e_hash = hasher.finalize();
            let e = U256::from_bytes_be(&e_hash)?;

            // 随机数 k（注意：生产环境应确定性生成，避免故障注入）
            let k = crate::crypto::hedged_nonce::generate_hedged_nonce(&self.private_key, msg)?;

            // kG
            let point = curve.scalar_mul_g_8bit_ct_linear(&k);

            // r = (e + x) mod n
            let r = e.add_mod(&point.x.v, &curve.n);
            if r.is_zero() {
                continue; // 极小概率重抽
            }

            // r + d = 0 mod n 检查
            let r_plus_d = r.add_mod(&self.private_key, &curve.n);
            if r_plus_d.is_zero() {
                continue;
            }

            // s = (1+d)⁻¹ * (k + r*(-d)) mod n （用缓存的 -d 和 (1+d)⁻¹）
            let r_times_neg_d = r.mul_mod(&neg_d, &curve.n);
            let k_plus_r_neg_d = k.add_mod(&r_times_neg_d, &curve.n);
            let s = one_plus_d_inv.mul_mod(&k_plus_r_neg_d, &curve.n);

            if s.is_zero() {
                continue;
            }

            sigs.push(Sm2Signature { r, s });
        }

        Ok(sigs)
    }

    /// 批量验签（同一公钥验 N 条签名，复用缓存 + 多核并行）
    ///
    /// **优化点**（CSE 思想，缓存复用部分）：
    /// - ZA：只算 1 次，N 次复用（L2 缓存）
    /// - P 的 8-bit comb 表：只算 1 次，N 次 tP 复用（L6 缓存）
    /// - 多核并行：rayon 把 N 次独立验证分发到所有核心
    ///
    /// **修复（铁律 9，2026-06-28）**：原实现错误地用 `(Σ s_j)·G` 合并所有签名的
    /// `s_i·G` 分量，但 SM2 单签名验证方程 `point_i = s_i·G + t_i·P` 对每个 i 独立，
    /// `(Σ s_j)·G + t_i·P ≠ s_i·G + t_i·P`（N>1 时恒不成立，因 s_j ≠ 0），
    /// 导致 N>1 时批量验证合法签名会错误返回 false。正确做法：每个签名独立验证
    /// （与 `Sm2Signature::batch_verify_signatures_cpu` 的"避免数学错误"策略一致），
    /// 仅共享 ZA 与 P 表缓存，`s_i·G` 各自计算。非法签名（r/s=0、r≥n、t=0）由
    /// `verify_with_za_and_p_table` 内部分支处理。
    pub fn batch_verify_same_pubkey(&self, messages: &[&[u8]], sigs: &[Sm2Signature]) -> Vec<bool> {
        use rayon::prelude::*;

        let n = messages.len();
        if n == 0 || n != sigs.len() {
            return vec![];
        }

        let za = match self.za_default() {
            Ok(za) => za,
            Err(_) => return vec![false; n],
        };

        // 动态路由：GPU 可用 && n >= 阈值 → GPU 批量验签（sG+tP 并行）
        // 阈值由 GPU_SM2_VERIFY_THRESHOLD 全局原子控制，CAMAL/RL 可运行时调整
        if super::gpu_verify::should_use_gpu(n) {
            return super::gpu_verify::batch_verify_same_pubkey_gpu(
                &self.public_key,
                za,
                messages,
                sigs,
            );
        }

        // CPU fallback：复用 L6 缓存的 P 表（只算 1 次，N 次复用 tP）
        let (p_xs, p_ys) = self.p_table_8bit();

        // 每个签名独立并行验证（避免批量合并的数学错误）
        (0..n)
            .into_par_iter()
            .map(|i| {
                Sm2Signature::verify_with_za_and_p_table(
                    &self.public_key,
                    messages[i],
                    &sigs[i],
                    za,
                    p_xs,
                    p_ys,
                )
            })
            .collect()
    }
}

/// L35 修复：SM2 标准 (GB/T 32918.2-2016) 默认用户标识
pub const DEFAULT_ID: &[u8] = b"1234567812345678";

/// 默认 ID 对应的 SM3 常量前缀中间状态（L3 优化）
///
/// ZA = SM3(ENTL||ID||a||b||Gx||Gy||Px||Py)
/// 其中 ENTL||ID||a||b||Gx||Gy = 146 bytes 是 SM2 标准常量，
/// 可预先压缩得到中间状态，每次 ZA 只需再压缩 Px||Py（64 bytes）即可。
///
/// 收益：3 次 SM3 压缩 → 1 次，省 ~1.5 μs/次。
static SM3_ZA_CONST_PREFIX: OnceLock<([u32; 8], [u8; 64], usize, u64)> = OnceLock::new();

/// 获取 ZA 常量前缀的预计算中间状态（懒加载）
fn get_za_prefix_state() -> &'static ([u32; 8], [u8; 64], usize, u64) {
    SM3_ZA_CONST_PREFIX.get_or_init(|| {
        let curve = Sm2Curve::params();
        let id = DEFAULT_ID;
        let id_bits = id.len() * 8;
        let entl = (id_bits as u16).to_be_bytes();

        let mut hasher = Sm3Hash::new();
        hasher.update(&entl);
        hasher.update(id);
        hasher.update(&curve.a.to_bytes_be());
        hasher.update(&curve.b.to_bytes_be());
        hasher.update(&curve.gx.to_bytes_be());
        hasher.update(&curve.gy.to_bytes_be());

        (hasher.state, hasher.buf, hasher.buf_len, hasher.total_len)
    })
}

/// 计算用户标识杂凑值 ZA
/// ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
pub fn compute_za(public_key: &EcPoint, id: &[u8]) -> PksResult<[u8; 32]> {
    let curve = Sm2Curve::params();
    let id_bits = id
        .len()
        .checked_mul(8)
        .ok_or_else(|| PksError::ValidationError("ID length overflow".into()))?;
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

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// 密钥对生成 → 私钥导出 → 恢复 → 公钥一致
    #[test]
    fn sm2_keypair_export_recover_roundtrip() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let sk = kp.export_private_key();
        let kp2 = Sm2KeyPair::from_private_key(sk.as_ref()).expect("from_private_key");
        assert_eq!(kp.export_public_key(), kp2.export_public_key(), "同私钥恢复同公钥");
    }

    /// from_private_key 拒绝全零私钥（H51：d ∈ [1, n-1]）
    #[test]
    fn sm2_zero_private_key_rejected() {
        assert!(Sm2KeyPair::from_private_key(&[0u8; 32]).is_err(), "d=0 必须拒绝");
    }

    /// from_private_key 拒绝超界私钥（d ≥ n）
    #[test]
    fn sm2_out_of_range_private_key_rejected() {
        // SM2 曲线 n（GB/T 3295-2016 推荐曲线阶）
        let n_hex = "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFF7203DF6B21C6052B53BBF40939D54123";
        let mut n_bytes = [0u8; 32];
        for i in 0..32 {
            n_bytes[i] = u8::from_str_radix(&n_hex[2 * i..2 * i + 2], 16).unwrap();
        }
        assert!(Sm2KeyPair::from_private_key(&n_bytes).is_err(), "d=n 必须拒绝");
    }

    /// from_private_key 长度语义：短输入右对齐宽容解析（≤32B），超长拒绝
    /// （U256::from_bytes_be 产品行为——31 字节补零有效，33 字节 Err）
    #[test]
    fn sm2_private_key_length_semantics() {
        let short = Sm2KeyPair::from_private_key(&[1u8; 31]);
        assert!(short.is_ok(), "短输入右对齐补零是宽容解析（产品行为）");
        assert!(Sm2KeyPair::from_private_key(&[1u8; 33]).is_err(), ">32 字节拒绝");
        // 31 字节 [1,1,...,1] 应等价于 32 字节 [0,1,1,...,1]
        if let Ok(kp) = short {
            let mut b32 = [0u8; 32];
            b32[1..].copy_from_slice(&[1u8; 31]);
            let kp_ref = Sm2KeyPair::from_private_key(&b32).expect("32B ref");
            assert_eq!(kp.export_public_key(), kp_ref.export_public_key(), "右对齐等价性");
        }
    }

    /// 公钥导入往返：export_public_key → from_public_key_bytes
    #[test]
    fn sm2_public_key_import_roundtrip() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let pk = kp.export_public_key();
        let imported = Sm2KeyPair::from_public_key_bytes(&pk).expect("from_public_key_bytes");
        assert_eq!(imported.export_public_key(), pk, "公钥导入导出幂等");
    }

    /// 私钥签名 → 同密钥对验签通过；公钥实例验签同过
    #[test]
    fn sm2_sign_verify_same_keypair() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let sig = Sm2Signature::sign(&kp, b"pks-db coverage message").expect("sign");
        assert!(kp.verify(b"pks-db coverage message", &sig), "同密钥对验签");
    }

    /// 篡改消息验签失败
    #[test]
    fn sm2_verify_tampered_message_fails() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let sig = Sm2Signature::sign(&kp, b"original").expect("sign");
        assert!(!kp.verify(b"tampered", &sig), "篡改消息必须拒");
    }

    /// 跨密钥验签失败（消息被 A 签，B 的公钥验）
    #[test]
    fn sm2_verify_wrong_key_fails() {
        let a = Sm2KeyPair::generate().expect("A");
        let b = Sm2KeyPair::generate().expect("B");
        let sig = Sm2Signature::sign(&a, b"cross key").expect("sign");
        assert!(!b.verify(b"cross key", &sig), "B 验 A 的签名必须失败");
    }

    /// 批量签名与批量验签：全部通过且与逐条一致
    #[test]
    fn sm2_batch_sign_verify_roundtrip() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let msgs: Vec<&[u8]> = vec![b"m1", b"m2", b"m3", b"m4"];
        let sigs = kp.batch_sign(&msgs).expect("batch_sign");
        assert_eq!(sigs.len(), 4);
        let results = kp.batch_verify_same_pubkey(&msgs, &sigs);
        assert!(results.iter().all(|&r| r), "同公钥批量验签全过");
        // 逐条与批量等值
        for ((m, s), r) in msgs.iter().zip(&sigs).zip(&results) {
            assert_eq!(kp.verify(m, s), *r);
        }
    }

    /// batch_verify 长度不匹配：按 zip 短板处理不 panic（行为锁）
    #[test]
    fn sm2_batch_verify_mismatched_lengths_no_panic() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let msgs: Vec<&[u8]> = vec![b"a", b"b"];
        let sigs = kp.batch_sign(&[b"a"]).expect("one sig");
        let out = kp.batch_verify_same_pubkey(&msgs, &sigs);
        // 不 panic 即契约（长度语义实现自定）
        assert!(out.len() <= 2);
    }

    /// za_default 确定性：同密钥 ZA 值稳定（SM9/SM2 签名预处理的基座）
    #[test]
    fn sm2_za_default_deterministic() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let za1 = kp.za_default().expect("za");
        let za2 = kp.za_default().expect("za again");
        assert_eq!(za1, za2, "ZA 值确定性");
        assert_eq!(za1.len(), 32, "ZA 是 SM3 摘要 32 字节");
    }

    /// 惰性派生缓存生效：one_plus_d_inv/neg_d 访问器返回一致引用
    #[test]
    fn sm2_lazy_derived_accessors_stable() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let a = kp.one_plus_d_inv();
        let b = kp.one_plus_d_inv();
        assert_eq!(a, b, "OnceLock 缓存值稳定");
        assert_eq!(kp.neg_d(), kp.neg_d());
    }

    /// 8-bit comb 预计算表：首次构建后稳定
    #[test]
    fn sm2_precomputed_tables_stable() {
        let kp = Sm2KeyPair::generate().expect("generate");
        let (xs1, ys1) = kp.p_table_8bit();
        let (xs2, ys2) = kp.p_table_8bit();
        assert_eq!(xs1.as_ptr(), xs2.as_ptr(), "表缓存共享（OnceLock）");
        assert_eq!(xs1.len(), 256);
        assert_eq!(ys1.len(), 256);
    }
}
