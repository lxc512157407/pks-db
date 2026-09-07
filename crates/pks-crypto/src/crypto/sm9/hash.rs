//! SM9 哈希函数扩展（Plan 16 S16.1）
//!
//! 实现 H1/H2 哈希（GB/T 38635.1-2020 §5.4.2.1），
//! 严格符合国家标准。
//!
//! ## 标准依据
//!
//! - GB/T 38635.1-2020 §5.4.2.1：H1(Z) / H2(Z) 输出范围 [1, n-1]，不能为 0
//! - 公式：h = (Ha mod (n-1)) + 1
//! - 哈希结构：T = SM3(mode || Z || C)，C 从 1 递增，输出为 T0 || T1 || ...，取前 40 字节
//! - 参考实现：openHiTLS ISO 19790 Level 2 认证
//!
//! ## 常量时间属性
//!
//! - SM3 压缩函数：固定步数（64 轮），无秘密依赖分支
//! - `mod_reduce`（u512_div.rs）：S14.5 overflow_sub + mask-select，已常量时间
//! - `sub_mod256` / `add_mod256`：固定指令序列
//! - **无需 `subtle::ConstantTimeLess`**：mask-select 等价于常量时间比较，零额外成本
//!
//! 整条 `hash_to_scalar` 路径所有秘密依赖操作均常量时间。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use crate::crypto::Sm3Hash;
use crate::crypto::big_int::{U256, U512};

#[derive(Clone, Copy)]
pub enum HashMode {
    H1 = 0x01,
    H2 = 0x02,
}

/// SM9 H1/H2 哈希函数
///
/// 按 GB/T 38635.1-2020 §5.4.2.1：
/// T = SM3(mode || Z || C)，C 从 1 开始递增
pub fn hash(z: &[u8], mode: HashMode) -> Vec<u8> {
    let hlen = 32;
    let mut output = Vec::with_capacity(64);
    let mut counter: u32 = 1;

    while output.len() < 64 {
        let mut hasher = Sm3Hash::new();
        hasher.update(&[mode as u8]);
        hasher.update(z);
        hasher.update(&counter.to_be_bytes());
        let t = hasher.finalize();

        let needed = 64 - output.len();
        let take = std::cmp::min(needed, hlen);
        output.extend_from_slice(&t[..take]);

        counter = counter.wrapping_add(1);
    }

    output
}

/// 核心：将数据哈希为标量，严格符合 GB/T 38635.1-2020 §5.4.2.1
///
/// **国标公式**：h = (Ha mod (n-1)) + 1
/// - 输出范围 [1, n-1]，保证不为 0
/// - Ha = 前 40 字节构造的整数
fn hash_to_scalar_internal(data: &[u8], n: &U256, mode: HashMode) -> crate::PksResult<U256> {
    let h = hash(data, mode);
    let h_int = U512::from_bytes_be(&h[..40])?;

    let n_minus_1 = n.sub_mod256(&U256::ONE);
    let h_mod = h_int.mod_reduce(&n_minus_1);
    let h_final = h_mod.add_mod256(&U256::ONE);

    Ok(h_final)
}

/// 将数据哈希为标量（使用 H1 模式）
///
/// 为兼容现有调用而保留，等价于 [`h1`]。
pub fn hash_to_scalar(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    hash_to_scalar_internal(data, n, HashMode::H1)
}

/// H1 哈希：H1(ID || hid)，严格符合 GB/T 38635.1-2020 §5.4.2.1
///
/// **国标要求**：输出范围 h1 ∈ [1, n-1]，不能为 0
pub fn h1(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    hash_to_scalar_internal(data, n, HashMode::H1)
}

/// H2 哈希：H2(M || ID || w)，严格符合 GB/T 38635.1-2020 §5.4.2.1
///
/// **国标要求**：输出范围 h2 ∈ [1, n-1]，不能为 0
pub fn h2(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    hash_to_scalar_internal(data, n, HashMode::H2)
}
