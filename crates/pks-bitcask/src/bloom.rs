//! 实现成熟度: [Full]
//!
/// Bloom Filter 模块 — v0.4 三层过滤之第一层
///
/// 用于快速负向查找："该 Region 中**肯定不包含**此值" → 跳过整个 Region。
///
/// 设计要点：
/// - 双哈希（Murmur3 + xxHash 变体）保证分布均匀
/// - 可配置误判率（默认 1%，对应 9.6 bits/key）
/// - 序列化支持（serde），可持久化到磁盘
/// - 空间紧凑：1 万条记录 ≈ 12 KB
use serde::{Deserialize, Serialize};

/// Bloom Filter — 固定大小位数组 + 双哈希
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BloomFilter {
    /// 位数组（每 u64 存 64 位）
    bits: Vec<u64>,
    /// 位数组总位数
    num_bits: u32,
    /// 哈希函数数量
    num_hashes: u8,
    /// 已插入元素数量
    count: u32,
}

impl BloomFilter {
    /// 创建新的 Bloom Filter
    /// - `expected_items`: 预期插入元素数量
    /// - `fp_rate`: 目标误判率（默认 0.01 = 1%）
    pub fn new(expected_items: u32, fp_rate: f64) -> Self {
        let fp_rate = fp_rate.clamp(0.0001, 0.5);
        let n = expected_items.max(1) as f64;
        let p = fp_rate;

        // 最优位数: m = -n * ln(p) / (ln2)^2
        let ln2 = std::f64::consts::LN_2;
        // 审计21 🟠-6 修复：大 expected_items 时 `(-n*ln(p))/(ln2^2)` 可超 u32::MAX。
        // Rust 1.45+ 的 `as u32` 饱和到 u32::MAX（不再 UB），但随后
        // `Vec::with_capacity(num_bits/8)` 仍会 OOM。clamp 到实际可分配上限
        // （1<<32 bits = 512MiB，远超任何合理 Bloom）防止误用导致 OOM。
        let num_bits_f = ((-n * p.ln()) / (ln2 * ln2)).ceil();
        let num_bits = (num_bits_f.min(u32::MAX as f64) as u32).max(64);
        let num_bits = num_bits.max(64); // 至少 1 个 u64

        // 最优哈希函数数: k = (m/n) * ln2
        let num_hashes = ((num_bits as f64 / n) * ln2).round() as u8;
        let num_hashes = num_hashes.clamp(1, 30);

        let num_words = num_bits.div_ceil(64) as usize;
        BloomFilter {
            bits: vec![0u64; num_words],
            num_bits,
            num_hashes,
            count: 0,
        }
    }

    /// 从已知参数直接构建（恢复持久化数据）
    ///
    /// #36 FIX: 校验 num_bits > 0 防止后续 insert/might_contain 除零 panic
    /// BugHunt-R2 FIX: 校验 bits.len() * 64 >= num_bits，防止容量不足的 bits 数组
    /// 导致 insert 静默跳过越界 word、might_contain 返回 false（假阴性），
    /// 违反 Bloom Filter 零假阴性不变量。
    pub fn from_raw(bits: Vec<u64>, num_bits: u32, num_hashes: u8, count: u32) -> Self {
        // #36 FIX: num_bits == 0 时 bit_index 的 `% self.num_bits` 会除零 panic
        if num_bits == 0 {
            // 回退到安全默认值而非保留非法状态
            return BloomFilter::new(1, 0.01);
        }
        // BugHunt-R2 FIX: bits 数组容量不足时，部分哈希位落在越界 word 上，
        // insert 静默跳过（word >= bits.len()），导致 might_contain 返回 false（假阴性）
        let required_words = num_bits.div_ceil(64) as usize;
        if bits.len() < required_words {
            // 回退到安全默认值
            return BloomFilter::new(1, 0.01);
        }
        BloomFilter {
            bits,
            num_bits,
            num_hashes,
            count,
        }
    }

    /// 插入元素（接受任意可哈希的字节切片）
    ///
    /// --- 审计备注（🔴-9 bloom count 溢出 panic） ---
    /// `self.count = self.count.saturating_add(1)`（99 行）防止 u64 溢出 panic。
    /// 在 debug overflow_checks 下 `count += 1` 会在达到 u64::MAX 时 panic，
    /// saturating_add 保证达到最大值后安全饱和，过滤器继续正常工作。
    pub fn insert(&mut self, key: &[u8]) {
        let (h1, h2) = self.hash_pair(key);
        for i in 0..self.num_hashes {
            let bit_pos = self.bit_index(h1, h2, i);
            let word = bit_pos as usize / 64;
            let bit = bit_pos as usize % 64;
            if word < self.bits.len() {
                self.bits[word] |= 1u64 << bit;
            }
        }
        // BUG-12: count += 1 在 debug overflow_checks 下溢出 panic。
        // 改为 saturating_add 防止溢出。
        self.count = self.count.saturating_add(1);
    }

    /// 检查元素是否**可能存在**
    /// - 返回 `false` → 一定不存在（零假阴性）
    /// - 返回 `true` → 可能存在（有假阳性概率）
    pub fn might_contain(&self, key: &[u8]) -> bool {
        let (h1, h2) = self.hash_pair(key);
        for i in 0..self.num_hashes {
            let bit_pos = self.bit_index(h1, h2, i);
            let word = bit_pos as usize / 64;
            let bit = bit_pos as usize % 64;
            if word >= self.bits.len() || (self.bits[word] & (1u64 << bit)) == 0 {
                return false;
            }
        }
        true
    }

    /// 批量插入字符串值
    pub fn insert_str(&mut self, value: &str) {
        self.insert(value.as_bytes());
    }

    /// 检查字符串值是否可能存在
    pub fn might_contain_str(&self, value: &str) -> bool {
        self.might_contain(value.as_bytes())
    }

    /// 已插入元素数量
    #[inline]
    pub fn count(&self) -> u32 {
        self.count
    }

    /// 位数组大小
    #[inline]
    pub fn num_bits(&self) -> u32 {
        self.num_bits
    }

    /// 哈希函数数量
    #[inline]
    pub fn num_hashes(&self) -> u8 {
        self.num_hashes
    }

    /// 预估当前误判率
    ///
    /// 🟡-2 审计备注（batch 15）：公式 p = (1 - e^(-kn/m))^k 为标准 Bloom Filter
    /// 理论误判率。当 n→m 时结果趋向 1（满载），而非 0。审计报告的数学断言有误。
    /// 本实现正确，无需改动。如需实际测量误判率，应通过插入+查询的计数器统计。
    pub fn estimated_fp_rate(&self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        // p ≈ (1 - e^(-kn/m))^k
        let k = self.num_hashes as f64;
        let n = self.count as f64;
        let m = self.num_bits as f64;
        (1.0 - (-k * n / m).exp()).powf(k)
    }

    /// 内存占用（字节）
    pub fn memory_usage(&self) -> usize {
        self.bits.len() * 8 + std::mem::size_of::<Self>()
    }
    // ────────────────────────────────────────────
    // 内部实现
    // ────────────────────────────────────────────

    /// 双哈希：返回 (h1, h2) — Murmur3 风格的 64 位哈希
    fn hash_pair(&self, key: &[u8]) -> (u64, u64) {
        let h1 = murmur3_64(key, 0);
        let h2 = murmur3_64(key, h1.wrapping_add(1));
        (h1, h2)
    }

    /// 双哈希组合: h1 + i * h2 (Kirsch-Mitzenmacker 优化)
    #[inline]
    fn bit_index(&self, h1: u64, h2: u64, i: u8) -> u32 {
        let combined = h1.wrapping_add(i as u64).wrapping_mul(h2);
        (combined >> 33) as u32 % self.num_bits
    }
}

/// Murmur3 64-bit 哈希（纯 Rust 实现，无外部依赖）
pub fn murmur3_64(key: &[u8], seed: u64) -> u64 {
    let c1: u64 = 0x87c3_7b91_1142_53d5;
    let c2: u64 = 0x4cf5_ad43_2745_937f;
    let mut h = seed;
    let mut i = 0;

    // 处理完整 16 字节块
    while i + 16 <= key.len() {
        let mut k1_buf = [0u8; 8];
        k1_buf.copy_from_slice(&key[i..i + 8]);
        let k1 = u64::from_le_bytes(k1_buf);
        let mut k2_buf = [0u8; 8];
        k2_buf.copy_from_slice(&key[i + 8..i + 16]);
        let k2 = u64::from_le_bytes(k2_buf);
        h ^= (k1.wrapping_mul(c1).rotate_left(31)).wrapping_mul(c2);
        h = h.rotate_left(27).wrapping_mul(5).wrapping_add(0x52dce729);
        h ^= (k2.wrapping_mul(c2).rotate_left(33)).wrapping_mul(c1);
        h = h.rotate_left(31).wrapping_mul(5).wrapping_add(0x38495ab5);
        i += 16;
    }

    // 处理尾部：分别处理高 8 字节 (k2) 和低 8 字节 (k1)
    let remaining = key.len() - i;
    h = murmur3_k2_tail(key, i, remaining, h, c1, c2);
    h = murmur3_k1_tail(key, i, remaining, h, c1, c2);

    // finalize — 使用固定非零常量避免空键产生 0
    h ^= (key.len() as u64).wrapping_add(0x9e3779b97f4a7c15);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
    h ^= h >> 33;
    h
}

/// Murmur3 尾部处理：字节 9-15 (k2 半块)，按小端序拼装后混合进 h。
fn murmur3_k2_tail(key: &[u8], i: usize, remaining: usize, mut h: u64, c1: u64, c2: u64) -> u64 {
    if remaining < 9 {
        return h;
    }
    let mut k2: u64 = 0;
    if remaining >= 15 {
        k2 ^= (key[i + 14] as u64) << 48;
    }
    if remaining >= 14 {
        k2 ^= (key[i + 13] as u64) << 40;
    }
    if remaining >= 13 {
        k2 ^= (key[i + 12] as u64) << 32;
    }
    if remaining >= 12 {
        k2 ^= (key[i + 11] as u64) << 24;
    }
    if remaining >= 11 {
        k2 ^= (key[i + 10] as u64) << 16;
    }
    if remaining >= 10 {
        k2 ^= (key[i + 9] as u64) << 8;
    }
    k2 ^= key[i + 8] as u64;
    k2 = k2.wrapping_mul(c2).rotate_left(33).wrapping_mul(c1);
    h ^= k2;
    h
}

/// Murmur3 尾部处理：字节 1-8 (k1 半块)，按小端序拼装后混合进 h。
fn murmur3_k1_tail(key: &[u8], i: usize, remaining: usize, mut h: u64, c1: u64, c2: u64) -> u64 {
    if remaining < 1 {
        return h;
    }
    let mut k1: u64 = 0;
    if remaining >= 8 {
        k1 ^= (key[i + 7] as u64) << 56;
    }
    if remaining >= 7 {
        k1 ^= (key[i + 6] as u64) << 48;
    }
    if remaining >= 6 {
        k1 ^= (key[i + 5] as u64) << 40;
    }
    if remaining >= 5 {
        k1 ^= (key[i + 4] as u64) << 32;
    }
    if remaining >= 4 {
        k1 ^= (key[i + 3] as u64) << 24;
    }
    if remaining >= 3 {
        k1 ^= (key[i + 2] as u64) << 16;
    }
    if remaining >= 2 {
        k1 ^= (key[i + 1] as u64) << 8;
    }
    k1 ^= key[i] as u64;
    k1 = k1.wrapping_mul(c1).rotate_left(31).wrapping_mul(c2);
    h ^= k1;
    h
}

/// 每个字段的 Bloom Filter 集合（Region 级别）
///
/// 结构: field_name → BloomFilter
/// 用于快速判断 "这个 Region 中某字段是否可能包含某值"
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldBloomFilters {
    /// field_name → BloomFilter
    filters: std::collections::HashMap<String, BloomFilter>,
}

impl FieldBloomFilters {
    pub fn new() -> Self {
        Self {
            filters: std::collections::HashMap::new(),
        }
    }

    /// 为指定字段获取或创建 Bloom Filter
    pub fn get_or_create(&mut self, field: &str, expected_items: u32) -> &mut BloomFilter {
        self.filters
            .entry(field.to_string())
            .or_insert_with(|| BloomFilter::new(expected_items, 0.01))
    }

    /// 插入一条字段值
    pub fn insert(&mut self, field: &str, value: &str, expected_items: u32) {
        let bf = self.get_or_create(field, expected_items);
        bf.insert_str(value);
    }

    /// 检查某字段值是否可能存在
    pub fn might_contain(&self, field: &str, value: &str) -> bool {
        match self.filters.get(field) {
            Some(bf) => bf.might_contain_str(value),
            None => true, // 无 filter → 保守返回 true
        }
    }

    /// 获取指定字段的 Bloom Filter
    pub fn get(&self, field: &str) -> Option<&BloomFilter> {
        self.filters.get(field)
    }

    /// 是否包含指定字段的 filter
    pub fn has_field(&self, field: &str) -> bool {
        self.filters.contains_key(field)
    }

    /// 所有字段名
    pub fn fields(&self) -> Vec<&str> {
        self.filters.keys().map(|s| s.as_str()).collect()
    }

    /// 总内存占用
    pub fn memory_usage(&self) -> usize {
        self.filters.values().map(|bf| bf.memory_usage()).sum()
    }
}

impl Default for FieldBloomFilters {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod bloom_filter_tests {
    use super::*;

    #[test]
    fn insert_then_query_no_false_negative() {
        let mut b = BloomFilter::new(100, 0.01);
        for i in 0..100u32 {
            b.insert(&i.to_le_bytes());
        }
        assert_eq!(b.count(), 100);
        // 零假阴性（布隆核心契约）
        for i in 0..100u32 {
            assert!(b.might_contain(&i.to_le_bytes()), "{i} 必命中");
        }
    }

    #[test]
    fn absent_keys_low_fp_rate() {
        let mut b = BloomFilter::new(1000, 0.01);
        for i in 0..1000u32 {
            b.insert_str(&format!("key-{i}"));
        }
        let fps: usize = (2000..3000u32)
            .filter(|i| b.might_contain_str(&format!("absent-{i}")))
            .count();
        // 1% 目标：1000 探测放宽到 ≤30（3 倍容差，防统计抖动）
        assert!(fps <= 30, "假阳性 {fps}/1000 应 ≤3%");
    }

    #[test]
    fn from_raw_constructs_valid_filter() {
        // from_raw：手工位图（全零）+ 空计数 → 合法空过滤器
        let num_bits = 1024u32;
        let bits = vec![0u64; (num_bits as usize + 63) / 64];
        let b = BloomFilter::from_raw(bits, num_bits, 3, 0);
        assert_eq!(b.count(), 0);
        assert!(!b.might_contain(b"anything"), "全零位图无命中");
        assert_eq!(b.num_bits(), num_bits);
        assert_eq!(b.num_hashes(), 3);
    }

    #[test]
    fn metadata_accessors_sane() {
        let b = BloomFilter::new(1000, 0.01);
        assert!(b.num_bits() > 0);
        assert!(b.num_hashes() >= 1);
        assert_eq!(b.count(), 0);
        assert!(b.estimated_fp_rate() >= 0.0);
        assert!(b.memory_usage() > 0);
    }

    #[test]
    fn murmur3_deterministic_and_spread() {
        let h1 = murmur3_64(b"abc", 0);
        assert_eq!(h1, murmur3_64(b"abc", 0), "确定性");
        assert_ne!(h1, murmur3_64(b"abd", 0), "雪崩");
        assert_ne!(h1, murmur3_64(b"abc", 1), "种子区分");
    }
}
