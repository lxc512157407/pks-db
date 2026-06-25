//! SM9 哈希函数扩展（Plan 16 S16.1）
//!
//! 实现 H1/H2 哈希（GB/T 38635.1-2020 §5.4.2.1），
//! 与 gmsm/emmansun 标准向量对齐。
//!
//! ## 标准依据
//!
//! - GB/T 38635.1-2020 §5.4.2.1：H1(Z) = [hash(Z, 0x01)] mod n，H2(Z) = [hash(Z, 0x02)] mod n
//! - 哈希结构：T = SM3(mode || Z || C)，C 从 1 递增，输出为 T0 || T1 || ...，取前 40 字节

use crate::crypto::Sm3Hash;
use crate::crypto::big_int::{U256, U512};

#[derive(Clone, Copy)]
pub enum HashMode {
    H1 = 0x01,
    H2 = 0x02,
}

/// SM9 H1/H2 哈希函数
///
/// 按 GB/T 38635.1-2020 §5.4.2.1 和 gmsm 实现：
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

/// 常量时间 256-bit 减法（返回 (diff, borrow)）
pub fn sub_words(a: &[u64; 4], b: &[u64; 4]) -> ([u64; 4], u64) {
    let mut borrow = 0u64;
    let mut result = [0u64; 4];
    for i in 0..4 {
        let (diff1, b1) = a[i].overflowing_sub(b[i]);
        let (diff2, b2) = diff1.overflowing_sub(borrow);
        result[i] = diff2;
        borrow = (b1 as u64) | (b2 as u64);
    }
    (result, borrow)
}

/// 常量时间模约简：h mod n
pub fn ct_mod_reduce_u256(h: &U256, n: &U256) -> U256 {
    let (diff1, borrow1) = sub_words(&h.words, &n.words);
    let (diff2, borrow2) = sub_words(&diff1, &n.words);

    let mask1 = 0u64.wrapping_sub(borrow1);
    let first = U256 {
        words: [
            (h.words[0] & mask1) | (diff1[0] & !mask1),
            (h.words[1] & mask1) | (diff1[1] & !mask1),
            (h.words[2] & mask1) | (diff1[2] & !mask1),
            (h.words[3] & mask1) | (diff1[3] & !mask1),
        ],
    };

    let combined_mask = mask1 | 0u64.wrapping_sub(borrow2);

    U256 {
        words: [
            (first.words[0] & combined_mask) | (diff2[0] & !combined_mask),
            (first.words[1] & combined_mask) | (diff2[1] & !combined_mask),
            (first.words[2] & combined_mask) | (diff2[2] & !combined_mask),
            (first.words[3] & combined_mask) | (diff2[3] & !combined_mask),
        ],
    }
}

/// 将数据哈希为标量（mod n），严格符合 GB/T 38635.1-2020 §5.4.2.1
///
/// **国标要求**：输出范围 h ∈ [1, n-1]，不能为 0
///
/// **公式**：h = (Ha mod (n-1)) + 1
/// - Ha = 前 40 字节构造的整数
/// - n-1 = 阶的减一
/// - 最终结果保证在 [1, n-1] 范围内
///
/// 参考：openHiTLS ISO 19790 Level 2 认证实现
pub fn hash_to_scalar(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    let h = hash(data, HashMode::H1);
    let h_int = U512::from_bytes_be(&h[..40])?;

    // 国标公式：h = (Ha mod (n-1)) + 1
    let n_minus_1 = n.sub_mod256(&U256::ONE);
    let h_mod = h_int.mod_reduce(&n_minus_1);
    let h_final = h_mod.add_mod256(&U256::ONE);

    Ok(h_final)
}

/// H1 哈希：H1(ID || hid)，严格符合 GB/T 38635.1-2020 §5.4.2.1
///
/// **国标要求**：输出范围 h1 ∈ [1, n-1]，不能为 0
///
/// **公式**：h1 = (Ha mod (n-1)) + 1
pub fn h1(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    let h = hash(data, HashMode::H1);
    let h_int = U512::from_bytes_be(&h[..40])?;

    // 国标公式：h1 = (Ha mod (n-1)) + 1
    let n_minus_1 = n.sub_mod256(&U256::ONE);
    let h_mod = h_int.mod_reduce(&n_minus_1);
    let h_final = h_mod.add_mod256(&U256::ONE);

    Ok(h_final)
}

/// H2 哈希：H2(M || ID || w)，严格符合 GB/T 38635.1-2020 §5.4.2.1
///
/// **国标要求**：输出范围 h2 ∈ [1, n-1]，不能为 0
///
/// **公式**：h2 = (Ha mod (n-1)) + 1
pub fn h2(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    let h = hash(data, HashMode::H2);
    let h_int = U512::from_bytes_be(&h[..40])?;

    // 国标公式：h2 = (Ha mod (n-1)) + 1
    let n_minus_1 = n.sub_mod256(&U256::ONE);
    let h_mod = h_int.mod_reduce(&n_minus_1);
    let h_final = h_mod.add_mod256(&U256::ONE);

    Ok(h_final)
}
