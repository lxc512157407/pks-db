//! Bloom 位图构建（plan46 §4.4 + 附录 D.2 输入口径）
//!
//! 参数（batch-1 钉死，spec 勘误注）：
//! - bits_per_key = 10（误判率 ≈1% 口径，§4.4）
//! - hash 函数个数 k = 7（ln2 × 10 ≈ 6.93 取整；spec 未写死 k——实现钉死）
//! - 哈希 = SipHash-1-3 双哈希 KM 组合：h1 = Sip(seed,0)、h2 = Sip(!seed,-1)，
//!   位索引 i_k = (h1 + k·h2) mod total_bits
//! - 位序 LSB-first（全格式口径）：字节 b 的 bit i = 行/元素位 b×8+i
//!
//! 跨实现承诺：同数据 + 同 hash_seed → 同位图（确定性，§4.4 重建确定性条款）。

use crate::siphash::double_hash;

/// 默认每键位数（§4.4：误判率 ≈1%）
pub const BLOOM_BITS_PER_KEY: u16 = 10;
/// 哈希函数个数 k（ln2 × 10 ≈ 6.93 → 7；spec 未写死——batch-1 钉死）
pub const BLOOM_HASH_COUNT: u8 = 7;

/// 构建 bloom 位图。
/// `items` = 索引列各非 null 值的哈希输入字节（附录 D.2 口径：
/// 定宽 = 帧内存储字节原样 LE；STR/BYTES = 原始字节；F32/F64 = IEEE 位模式，
/// NaN 规范化 quiet NaN）。
/// 返回位图字节数 = ⌈n × bits_per_key / 8⌉（≥1，空集也占 1B——全零位图）。
pub fn build_bloom_bitmap(items: &[&[u8]], bits_per_key: u16, seed: u64) -> Vec<u8> {
    let bytes = (items.len().saturating_mul(bits_per_key as usize)).div_ceil(8).max(1);
    let total_bits = bytes * 8;
    let mut bm = vec![0u8; bytes];
    for it in items {
        let (h1, h2) = double_hash(seed, it);
        for k in 0..BLOOM_HASH_COUNT {
            let idx = (h1.wrapping_add((k as u64).wrapping_mul(h2))) as usize % total_bits;
            bm[idx / 8] |= 1 << (idx % 8);
        }
    }
    bm
}

/// bloom 成员判定（读侧验证/测试用；生产扫描走 idx 位图直接置位查询）
pub fn bloom_contains(bitmap: &[u8], item: &[u8], bits_per_key: u16, seed: u64) -> bool {
    let total_bits = bitmap.len() * 8;
    if total_bits == 0 {
        return false;
    }
    let (h1, h2) = double_hash(seed, item);
    for k in 0..BLOOM_HASH_COUNT {
        let idx = (h1.wrapping_add((k as u64).wrapping_mul(h2))) as usize % total_bits;
        if bitmap[idx / 8] & (1 << (idx % 8)) == 0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_bytes(k: i64) -> Vec<u8> {
        k.to_le_bytes().to_vec()
    }

    /// 确定性：同数据 + 同 seed → 同位图（§4.4 重建确定性承诺）
    #[test]
    fn deterministic_same_seed() {
        let items: Vec<Vec<u8>> = (0..1000).map(key_bytes).collect();
        let refs: Vec<&[u8]> = items.iter().map(|v| v.as_slice()).collect();
        let a = build_bloom_bitmap(&refs, 10, 42);
        let b = build_bloom_bitmap(&refs, 10, 42);
        assert_eq!(a, b);
        // 不同 seed → 不同位图
        let c = build_bloom_bitmap(&refs, 10, 43);
        assert_ne!(a, c);
    }

    /// 成员零漏检（false negative 恒 0——bloom 正确性底线）
    #[test]
    fn no_false_negatives() {
        let items: Vec<Vec<u8>> = (0..10000).map(key_bytes).collect();
        let refs: Vec<&[u8]> = items.iter().map(|v| v.as_slice()).collect();
        let bm = build_bloom_bitmap(&refs, 10, 42);
        assert_eq!(bm.len(), 10000 * 10 / 8);
        for it in &refs {
            assert!(bloom_contains(&bm, it, 10, 42), "bloom 漏检成员——正确性破坏");
        }
    }

    /// 误判率 sanity：bits_per_key=10 理论 FP ≈0.82%（k=7），实测 <2%
    #[test]
    fn false_positive_rate_within_baseline() {
        let items: Vec<Vec<u8>> = (0..10000).map(key_bytes).collect();
        let refs: Vec<&[u8]> = items.iter().map(|v| v.as_slice()).collect();
        let bm = build_bloom_bitmap(&refs, 10, 42);
        // 非成员探针：与成员集不重叠的 1 万键（同域偏移）
        let mut fp = 0u32;
        let probes = 10000u32;
        for i in 0..probes {
            let probe = key_bytes(1_000_000 + i as i64);
            if bloom_contains(&bm, &probe, 10, 42) {
                fp += 1;
            }
        }
        let rate = fp as f64 / probes as f64;
        assert!(rate < 0.02, "FP {rate:.4} 超出 bits_per_key=10 基线（<2%）");
    }
}
