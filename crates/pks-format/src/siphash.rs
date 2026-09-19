//! SipHash-1-3（plan46 §4.4 algo=0：双哈希 SipHash-1-3 的哈希函数）
//!
//! 零依赖自实现（pks-format 零外部依赖纪律）。参数：c=1 轮压缩、d=3 轮终结
//! （SipHash 论文的 c-d 参数化）；64 位输出；128 位 key (k0, k1)。
//!
//! 对拍锚：`std::collections::hash_map::DefaultHasher::new()` 即 SipHash-1-3
//! key=(0,0)——本实现的向量测试用它交叉验证（权威第三方一致性）。

/// SipHash-1-3 压缩（完整消息 + 终结）。
/// 输入任意长度字节流，输出 64 位摘要。
pub fn siphash_1_3(k0: u64, k1: u64, data: &[u8]) -> u64 {
    let mut v0: u64 = k0 ^ 0x736f_6d65_7073_6575; // "somepseu"
    let mut v1: u64 = k1 ^ 0x646f_7261_6e64_6f6d; // "dorandom"
    let mut v2: u64 = k0 ^ 0x6c79_6765_6e65_7261; // "lygenera"
    let mut v3: u64 = k1 ^ 0x7465_6462_7974_6573; // "testing!"

    let len = data.len();
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        let m = u64::from_le_bytes(c.try_into().unwrap());
        v3 ^= m;
        sipround(&mut v0, &mut v1, &mut v2, &mut v3); // c=1
        v0 ^= m;
    }
    // 尾块：剩余字节 + 长度高字节（SipHash 规范）
    let mut last = [0u8; 8];
    let rem = chunks.remainder();
    last[..rem.len()].copy_from_slice(rem);
    last[7] = len as u8; // 规范：尾块高字节 = (len & 0xFF) << 56（LE 数组的第 7 字节即位 56-63）
    let m = u64::from_le_bytes(last);
    v3 ^= m;
    sipround(&mut v0, &mut v1, &mut v2, &mut v3);
    v0 ^= m;

    // 终结 d=3
    v2 ^= 0xff;
    sipround(&mut v0, &mut v1, &mut v2, &mut v3);
    sipround(&mut v0, &mut v1, &mut v2, &mut v3);
    sipround(&mut v0, &mut v1, &mut v2, &mut v3);
    v0 ^ v1 ^ v2 ^ v3
}

#[inline]
fn sipround(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
    *v0 = v0.wrapping_add(*v1);
    *v1 = v1.rotate_left(13);
    *v1 ^= *v0;
    *v0 = v0.rotate_left(32);
    *v2 = v2.wrapping_add(*v3);
    *v3 = v3.rotate_left(16);
    *v3 ^= *v2;
    *v0 = v0.wrapping_add(*v3);
    *v3 = v3.rotate_left(21);
    *v3 ^= *v0;
    *v2 = v2.wrapping_add(*v1);
    *v1 = v1.rotate_left(17);
    *v1 ^= *v2;
    *v2 = v2.rotate_left(32);
}

/// plan46 §4.4 双哈希（algo=0）：Kirsch-Mitzenmacher 双模拟。
/// h1 = SipHash-1-3(seed, 0)、h2 = SipHash-1-3(!seed, 0xFFFF_FFFF_FFFF_FFFF)。
/// bloom 位索引 i = (h1 + k·h2) mod bits（k = 0..hash_count）。
///
/// **spec 勘误注（batch-1 实现钉死）**：§4.4 只写了"双哈希 SipHash-1-3"，
/// 未定义 seed→key 映射与双哈希组合公式——实现钉死如上（k1 固定常数、
/// KM 组合），写入附录 D.2 勘误后方可冻结 bloom 位图的跨实现一致性。
pub fn double_hash(seed: u64, data: &[u8]) -> (u64, u64) {
    (
        siphash_1_3(seed, 0, data),
        siphash_1_3(!seed, 0xFFFF_FFFF_FFFF_FFFF, data),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    /// 与 std DefaultHasher（SipHash-1-3，key=(0,0)）交叉验证——权威一致性
    #[test]
    fn matches_std_default_hasher() {
        let cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"a".to_vec(),
            b"hello".to_vec(),
            b"0123456789abcdef".to_vec(),
            vec![0u8; 7],   // 尾块短
            vec![0u8; 8],   // 恰好整块
            vec![0xAB; 9],  // 整块 + 尾块
            (0u8..=255).collect(), // 全字节域
        ];
        for data in cases {
            // 用 write 原语裸喂字节——Hash::hash 对切片会写长度前缀（非裸数据）
            let mut h = DefaultHasher::new();
            h.write(&data);
            let expect = h.finish();
            let got = siphash_1_3(0, 0, &data);
            assert_eq!(got, expect, "SipHash-1-3 对拍失败: {:?}", data);
        }
    }

    /// 双哈希两路独立（同输入不同 key → 不同摘要）
    #[test]
    fn double_hash_paths_independent() {
        let (h1, h2) = double_hash(42, b"nation");
        assert_ne!(h1, h2);
        let (h1b, h2b) = double_hash(42, b"nation");
        assert_eq!((h1, h2), (h1b, h2b), "确定性：同 seed 同数据 → 同哈希");
    }
}


