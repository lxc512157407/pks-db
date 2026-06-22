//! SM9 哈希函数扩展（Plan 16 S16.1）
//!
//! 实现 MGF1-SM3（RFC 8017 B.2.1 + GB/T 38635.1-2020 §5.4.2.1），
//! 用于 H1/H2 的合规哈希构造。
//!
//! ## 标准依据
//!
//! - GB/T 38635.1-2020 §5.4.2.1：H1(Z) = [MGF1(Z, klen)] mod n，MGF1 使用 SM3
//! - RFC 8017 B.2.1：MGF1(seed, maskLen) 结构
//!   T = SM3(seed || C)，C 从 0 递增，输出为 T0 || T1 || ...
//!
//! ## 与 KDF 的区别
//!
//! `crypto::kdf` 基于 GM/T 0009 的计数器模式 KDF（counter 从 1 开始），
//! 用于 SM2 加密和 SM9 密钥封装。MGF1（counter 从 0 开始）是独立算法，
//! 两者不可混用。

use crate::crypto::big_int::U256;
use crate::crypto::Sm3Hash;

/// MGF1-SM3：基于 SM3 的 MGF1 掩码生成函数
///
/// 按 RFC 8017 B.2.1 结构，使用 SM3 作为底层哈希。
///
/// # 参数
/// - `seed`：输入种子（对 H1 为 Z = ID || hid；对 H2 为 M || ID || w）
/// - `output_len`：期望的输出长度（字节数）
///
/// # 返回
/// 长度为 `output_len` 的字节序列，由 T0 || T1 || ... 拼接后截断。
pub fn mgf1_sm3(seed: &[u8], output_len: usize) -> Vec<u8> {
    let hlen = 32; // SM3 输出 32 字节
    let mut output = Vec::with_capacity(output_len);
    let mut counter: u32 = 0;

    while output.len() < output_len {
        // T = SM3(seed || C)，C 为 4 字节大端序计数器
        let mut hasher = Sm3Hash::new();
        hasher.update(seed);
        hasher.update(&counter.to_be_bytes());
        let t = hasher.finalize();

        let needed = output_len - output.len();
        let take = std::cmp::min(needed, hlen);
        output.extend_from_slice(&t[..take]);

        // counter 递增，MGF1 中 counter 不会溢出 u32（output_len 合理时）
        counter = counter.wrapping_add(1);
    }

    output
}

/// 常量时间 256-bit 减法（返回 (diff, borrow)）
/// 与 [`U256::sub_words`] 相同逻辑，但公开供本模块使用。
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
///
/// 使用 mask-select 策略避免基于 `h < n` 的分支泄露时序。
///
/// 最多执行 2 次减法（h ∈ [0, 2^256)，n 约 2^255），
/// 两次减法保证结果 ∈ [0, n)。
pub fn ct_mod_reduce_u256(h: &U256, n: &U256) -> U256 {
    // 第一次减法：diff1 = h - n
    let (diff1, borrow1) = sub_words(&h.words, &n.words);

    // 第二次减法：diff2 = diff1 - n（仅当 h ≥ 2n 时有效）
    let (diff2, borrow2) = sub_words(&diff1, &n.words);

    // 选择逻辑（常量时间）：
    //   borrow1 = 1 → h < n          → 选 h
    //   borrow1 = 0, borrow2 = 1 → n ≤ h < 2n → 选 diff1
    //   borrow2 = 0                → h ≥ 2n     → 选 diff2
    //
    // mask1: borrow1=1 → all 1s → 选 h（保留原始值）
    // mask2: borrow2=1 → all 1s → 对 diff1/diff2 选择 diff1
    let mask1 = 0u64.wrapping_sub(borrow1);
    // first = mask1 ? h : diff1
    let first = U256 {
        words: [
            (h.words[0] & mask1) | (diff1[0] & !mask1),
            (h.words[1] & mask1) | (diff1[1] & !mask1),
            (h.words[2] & mask1) | (diff1[2] & !mask1),
            (h.words[3] & mask1) | (diff1[3] & !mask1),
        ],
    };

    // mask2: borrow2=1 → all 1s → 选 first（=diff1，此时 h 已排除）
    //        borrow2=0 → all 0s → 选 diff2
    // 但 borrow1=1 时，first=h，borrow2 无意义（不会到达此分支）
    // 逻辑上：如果 already_reduced (borrow1=1) 则取 first(=h)，
    //         否则取 (borrow2 ? diff1 : diff2)
    //         = mask1 ? h : (mask2 ? diff1 : diff2)
    // 当前 first = mask1 ? h : diff1，所以：
    //   结果 = mask1 ? first : (mask2 ? first : diff2) = mask1 ? first : (mask2 ? first : diff2)
    //        = (mask1 | mask2) ? first : diff2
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

/// 将数据哈希为标量（mod n），使用 MGF1-SM3
///
/// 对 GB/T 38635.1-2020 §5.4.2.1：
/// H1(ID || hid) 和 H2(M || ID || w) 使用 MGF1-SM3 产生足够位串，
/// 取高 32 字节构造整数后做常量时间模约简。
pub fn hash_to_scalar(data: &[u8], n: &U256) -> crate::PksResult<U256> {
    // MGF1-SM3：5 轮产生 160 字节，远大于 32 字节 U256 所需
    let mgf_output = mgf1_sm3(data, 160);
    let bytes: [u8; 32] = (&mgf_output[..32])
        .try_into()
        .map_err(|_| crate::PksError::Internal("MGF1 output too short".into()))?;
    let h = U256::from_bytes_be(&bytes)?;
    Ok(ct_mod_reduce_u256(&h, n))
}
