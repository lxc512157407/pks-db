//! safegcd 模逆（Bernstein-Yang 2019，eprint 2019/266）。
//!
//! 基于 RustCrypto **crypto-bigint 0.7** 的已知正确实现（常量时间），
//! 替代自研 safegcd（铁律：禁止重复造轮子）。
//!
//! 比 Fermat `pow(p-2)` 快约 4×，且天然常量时间。
//!
//! ## 设计决策（2026-06-21）
//!
//! 原 Plan 14 §S14.6 设计为"自研 safegcd"。实现过程中发现：
//! - crypto-bigint 0.7.3 已在依赖树中
//! - 它包含经审计的 safegcd 实现（源自 halo2curves / secp256k1）
//! - 自研高风险密码学算法违反"禁止重复造轮子"且有铁律 9 假修复风险
//!
//! 因此改用 crypto-bigint thin wrapper，零额外编译成本（Plan 15 已移除 gmcrypto-core，crypto-bigint 为直接依赖）。
//!
//! 参考：
//! - Bernstein-Yang 论文：<https://eprint.iacr.org/2019/266>
//! - crypto-bigint 实现：`src/modular/safegcd.rs`
//! - 设计文档：[docs/safegcd-design.md](../../docs/safegcd-design.md)

use crate::crypto::big_int::U256;
use crypto_bigint::{Odd, Uint};

/// safegcd 模逆：计算 a^(-1) mod p。
///
/// 基于 Bernstein-Yang 2019 算法（常量时间），由 crypto-bigint 0.7 提供。
///
/// # 参数
///
/// - `a`：被求逆的数（必须非零且与 p 互素）
/// - `p`：奇素数模数（必须为奇数，如 SM2 的 p / n）
///
/// # 返回
///
/// - `Some(result)`：a^(-1) mod p，结果在 [0, p) 范围
/// - `None`：a 为零、a 与 p 不互素、或 p 为偶数
///
/// # 常量时间性
///
/// 算法本身常量时间（不依赖 a 的具体值），但 `None` 路径会提前返回——
/// 这在密码学场景中是安全的（调用方保证 a 非零且与 p 互素）。
///
/// # 示例
///
/// ```
/// use pks_crypto::crypto::safegcd::safegcd_modinv;
/// use pks_crypto::crypto::big_int::U256;
///
/// let p = U256::new(0xFFFFFFFFFFFFFFFF, 0xFFFFFFFF00000000, 0xFFFFFFFFFFFFFFFF, 0xFFFFFFFEFFFFFFFF);
/// let a = U256::new(0x123456789ABCDEF0, 0, 0, 0);
/// let inv = safegcd_modinv(&a, &p).expect("a 与奇素数 p 互素时应有逆元");
/// // inv * a ≡ 1 (mod p)
/// ```
pub fn safegcd_modinv(a: &U256, p: &U256) -> Option<U256> {
    // U256(words: [u64;4] 小端) → crypto-bigint Uint<4>（同为小端 limbs）
    let a_uint = Uint::<4>::from_words(a.words);
    let p_uint = Uint::<4>::from_words(p.words);

    // 构造 Odd<Uint<4>>：SM2 的 p/n 都是奇素数，正常路径必然成功
    // 如果 p 为偶数（非法输入），返回 None
    let p_odd = Odd::new(p_uint).into_option()?;

    // Bernstein-Yang safegcd 模逆（常量时间，Uint 方法封装 VARTIME=false）
    let result_ct = a_uint.invert_odd_mod(&p_odd);

    // CtOption → Option：a 为零或与 p 不互素时返回 None
    let inv_uint = result_ct.into_option();

    // Uint<4> → U256
    inv_uint.map(|u| U256 {
        words: u.to_words(),
    })
}
