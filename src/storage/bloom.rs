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
        let num_bits = ((-n * p.ln()) / (ln2 * ln2)).ceil() as u32;
        let num_bits = num_bits.max(64); // 至少 1 个 u64

        // 最优哈希函数数: k = (m/n) * ln2
        let num_hashes = ((num_bits as f64 / n) * ln2).round() as u8;
        let num_hashes = num_hashes.clamp(1, 30);

        let num_words = ((num_bits + 63) / 64) as usize;
        BloomFilter {
            bits: vec![0u64; num_words],
            num_bits,
            num_hashes,
            count: 0,
        }
    }

    /// 从已知参数直接构建（恢复持久化数据）
    pub fn from_raw(bits: Vec<u64>, num_bits: u32, num_hashes: u8, count: u32) -> Self {
        BloomFilter {
            bits,
            num_bits,
            num_hashes,
            count,
        }
    }

    /// 插入元素（接受任意可哈希的字节切片）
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
        self.count += 1;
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
fn murmur3_64(key: &[u8], seed: u64) -> u64 {
    let c1: u64 = 0x87c3_7b91_1142_53d5;
    let c2: u64 = 0x4cf5_ad43_2745_937f;
    let mut h = seed;
    let mut i = 0;

    // 处理完整 16 字节块
    while i + 16 <= key.len() {
        let k1 = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        let k2 = u64::from_le_bytes(key[i + 8..i + 16].try_into().unwrap());
        h ^= (k1.wrapping_mul(c1).rotate_left(31)).wrapping_mul(c2);
        h = h.rotate_left(27).wrapping_mul(5).wrapping_add(0x52dce729);
        h ^= (k2.wrapping_mul(c2).rotate_left(33)).wrapping_mul(c1);
        h = h.rotate_left(31).wrapping_mul(5).wrapping_add(0x38495ab5);
        i += 16;
    }

    // 处理尾部
    let mut k1: u64 = 0;
    let mut k2: u64 = 0;
    let remaining = key.len() - i;
    if remaining >= 15 { k2 ^= (key[i + 14] as u64) << 48; }
    if remaining >= 14 { k2 ^= (key[i + 13] as u64) << 40; }
    if remaining >= 13 { k2 ^= (key[i + 12] as u64) << 32; }
    if remaining >= 12 { k2 ^= (key[i + 11] as u64) << 24; }
    if remaining >= 11 { k2 ^= (key[i + 10] as u64) << 16; }
    if remaining >= 10 { k2 ^= (key[i + 9] as u64) << 8; }
    if remaining >= 9 { k2 ^= key[i + 8] as u64; k2 = k2.wrapping_mul(c2).rotate_left(33).wrapping_mul(c1); h ^= k2; }
    if remaining >= 8 { k1 ^= (key[i + 7] as u64) << 56; }
    if remaining >= 7 { k1 ^= (key[i + 6] as u64) << 48; }
    if remaining >= 6 { k1 ^= (key[i + 5] as u64) << 40; }
    if remaining >= 5 { k1 ^= (key[i + 4] as u64) << 32; }
    if remaining >= 4 { k1 ^= (key[i + 3] as u64) << 24; }
    if remaining >= 3 { k1 ^= (key[i + 2] as u64) << 16; }
    if remaining >= 2 { k1 ^= (key[i + 1] as u64) << 8; }
    if remaining >= 1 { k1 ^= key[i] as u64; k1 = k1.wrapping_mul(c1).rotate_left(31).wrapping_mul(c2); h ^= k1; }

    // finalize — 使用固定非零常量避免空键产生 0
    h ^= (key.len() as u64).wrapping_add(0x9e3779b97f4a7c15);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
    h ^= h >> 33;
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

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bloom_basic_insert_and_check() {
        let mut bf = BloomFilter::new(1000, 0.01);
        bf.insert(b"hello");
        bf.insert(b"world");
        bf.insert(b"rust");

        assert!(bf.might_contain(b"hello"));
        assert!(bf.might_contain(b"world"));
        assert!(bf.might_contain(b"rust"));
        assert!(!bf.might_contain(b"missing_key_should_not_exist"));
    }

    #[test]
    fn test_bloom_no_false_negatives() {
        let mut bf = BloomFilter::new(10000, 0.01);
        // 插入 1000 个元素
        for i in 0..1000 {
            bf.insert_str(&format!("key_{}", i));
        }
        // 所有已插入元素必须返回 true（零假阴性）
        for i in 0..1000 {
            assert!(
                bf.might_contain_str(&format!("key_{}", i)),
                "False negative for key_{}!",
                i
            );
        }
    }

    #[test]
    fn test_bloom_false_positive_rate() {
        let mut bf = BloomFilter::new(10000, 0.01);
        for i in 0..10000 {
            bf.insert_str(&format!("item_{}", i));
        }
        // 检查 10000 个不存在的键，统计误判率
        let mut false_positives = 0;
        for i in 0..10000 {
            if bf.might_contain_str(&format!("absent_{}", i)) {
                false_positives += 1;
            }
        }
        let fp_rate = false_positives as f64 / 10000.0;
        // 误判率应 < 5%（允许一定余量）
        assert!(
            fp_rate < 0.05,
            "False positive rate too high: {:.4}",
            fp_rate
        );
    }

    #[test]
    fn test_bloom_empty_filter() {
        let bf = BloomFilter::new(100, 0.01);
        assert_eq!(bf.count(), 0);
        assert!(!bf.might_contain(b"anything"));
        assert_eq!(bf.estimated_fp_rate(), 0.0);
    }

    #[test]
    fn test_bloom_str_methods() {
        let mut bf = BloomFilter::new(100, 0.01);
        bf.insert_str("alice");
        bf.insert_str("bob");

        assert!(bf.might_contain_str("alice"));
        assert!(bf.might_contain_str("bob"));
        assert!(!bf.might_contain_str("charlie"));
    }

    #[test]
    fn test_bloom_serde_roundtrip() {
        let mut bf = BloomFilter::new(100, 0.01);
        bf.insert_str("test");
        bf.insert_str("data");

        let json = serde_json::to_string(&bf).unwrap();
        let restored: BloomFilter = serde_json::from_str(&json).unwrap();

        assert!(restored.might_contain_str("test"));
        assert!(restored.might_contain_str("data"));
        assert!(!restored.might_contain_str("missing"));
        assert_eq!(restored.count(), 2);
    }

    #[test]
    fn test_bloom_memory_usage() {
        let bf = BloomFilter::new(1000, 0.01);
        let usage = bf.memory_usage();
        // 1000 items * ~10 bits = ~1250 bytes + struct overhead
        assert!(usage > 100);
        assert!(usage < 10000);
    }

    // ── FieldBloomFilters 测试 ──

    #[test]
    fn test_field_bloom_filters_basic() {
        let mut fbf = FieldBloomFilters::new();
        fbf.insert("status", "active", 100);
        fbf.insert("status", "inactive", 100);
        fbf.insert("category", "electronics", 100);

        assert!(fbf.might_contain("status", "active"));
        assert!(fbf.might_contain("status", "inactive"));
        assert!(fbf.might_contain("category", "electronics"));
        assert!(!fbf.might_contain("status", "banned"));
        assert!(!fbf.might_contain("category", "food"));
    }

    #[test]
    fn test_field_bloom_filters_missing_field() {
        let fbf = FieldBloomFilters::new();
        // 无此字段 → 保守返回 true
        assert!(fbf.might_contain("nonexistent", "value"));
    }

    #[test]
    fn test_field_bloom_filters_serde() {
        let mut fbf = FieldBloomFilters::new();
        fbf.insert("name", "alice", 50);
        fbf.insert("name", "bob", 50);

        let json = serde_json::to_string(&fbf).unwrap();
        let restored: FieldBloomFilters = serde_json::from_str(&json).unwrap();

        assert!(restored.might_contain("name", "alice"));
        assert!(restored.might_contain("name", "bob"));
        assert!(!restored.might_contain("name", "charlie"));
    }

    #[test]
    fn test_field_bloom_filters_fields_list() {
        let mut fbf = FieldBloomFilters::new();
        fbf.insert("a", "1", 10);
        fbf.insert("b", "2", 10);
        fbf.insert("c", "3", 10);

        let fields = fbf.fields();
        assert_eq!(fields.len(), 3);
        assert!(fields.contains(&"a"));
        assert!(fields.contains(&"b"));
        assert!(fields.contains(&"c"));
    }

    // ── Murmur3 哈希测试 ──

    #[test]
    fn test_murmur3_deterministic() {
        let h1 = murmur3_64(b"hello world", 0);
        let h2 = murmur3_64(b"hello world", 0);
        assert_eq!(h1, h2);
    }

    #[test]
    fn test_murmur3_different_seeds() {
        let h1 = murmur3_64(b"test", 0);
        let h2 = murmur3_64(b"test", 42);
        assert_ne!(h1, h2);
    }

    #[test]
    fn test_murmur3_empty_key() {
        let h = murmur3_64(b"", 0);
        // 空键也应产生有效哈希
        assert_ne!(h, 0);
    }
}
