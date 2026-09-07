//! 近似查询缓存内部实现
//!
//! 包含 CacheEntry、ApproxCache 和二进制行编码。
//!
//! 实现成熟度: [Partial]

use serde_json::Value;
use std::collections::HashMap;
use std::time::Instant;

/// 缓存条目（二进制存储）
pub struct CacheEntry {
    /// 二进制结果数据
    pub data: Vec<u8>,
    /// 结果总数
    pub total: u64,
    /// 创建时间
    pub created_at: Instant,
    /// TTL（秒）
    pub ttl_secs: u64,
    /// 命中次数
    pub hits: u64,
    /// 查询特征向量（用于语义近似匹配；semantic_lookup 接线预留）
    #[allow(dead_code)]
    pub feature_vec: Vec<f32>,
    /// A41: 最后访问时间（用于 recency-based 淘汰，与 hits 结合形成 LFU+LRU）
    pub last_access: Instant,
}

/// 近似查询缓存
pub struct ApproxCache {
    pub entries: HashMap<String, CacheEntry>,
    /// 默认 TTL（秒）
    pub default_ttl: u64,
    /// 最大缓存条目数
    pub max_entries: usize,
    /// 语义匹配阈值（0.0~1.0；semantic_lookup 接线预留）
    #[allow(dead_code)]
    pub semantic_threshold: f32,
}

/// 二进制行编码格式：
/// [row_count: u32] [for each row: [field_count: u16] [for each field: [key_len: u8] [key_bytes] [val_len: u16] [val_bytes]]]
pub fn encode_rows_binary(rows: &[HashMap<String, Value>]) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(4 + rows.len() * 64);
    let count = u32::try_from(rows.len())
        .map_err(|_| format!("row_count {} exceeds u32::MAX", rows.len()))?;
    buf.extend_from_slice(&count.to_le_bytes());

    for (row_idx, row) in rows.iter().enumerate() {
        let field_count = u16::try_from(row.len()).map_err(|_| {
            format!(
                "row {} field_count {} exceeds u16::MAX; skip approx cache",
                row_idx,
                row.len()
            )
        })?;
        buf.extend_from_slice(&field_count.to_le_bytes());

        for (key, val) in row {
            let key_bytes = key.as_bytes();
            let key_len = u8::try_from(key_bytes.len()).map_err(|_| {
                format!(
                    "row {} key length {} exceeds u8::MAX for key {:?}; skip approx cache",
                    row_idx,
                    key_bytes.len(),
                    key
                )
            })?;
            buf.push(key_len);
            buf.extend_from_slice(key_bytes);

            let val_str = val.to_string();
            let val_bytes = val_str.as_bytes();
            let val_len = u16::try_from(val_bytes.len()).map_err(|_| {
                format!(
                    "row {} value length {} exceeds u16::MAX for key {:?}; skip approx cache",
                    row_idx,
                    val_bytes.len(),
                    key
                )
            })?;
            buf.extend_from_slice(&val_len.to_le_bytes());
            buf.extend_from_slice(val_bytes);
        }
    }
    Ok(buf)
}

/// 二进制行解码：将紧凑二进制还原为行数据
///
/// 编码格式：[row_count: u32] [for each row: [field_count: u16] [for each field: [key_len: u8] [key_bytes] [val_len: u16] [val_bytes]]]
pub fn decode_rows_binary(buf: &[u8]) -> Vec<HashMap<String, Value>> {
    // 安全解码：所有读取经 get 切片，任一越界/格式异常返回空 Vec（调用方按 miss 处理）
    let Some(&row_count_bytes) = buf.first_chunk::<4>() else {
        return Vec::new();
    };
    let row_count = u32::from_le_bytes(row_count_bytes) as usize;
    let mut pos = 4;
    let mut rows = Vec::new();

    for _ in 0..row_count {
        let Some(&field_count_bytes) = buf.get(pos..).and_then(|s| s.first_chunk::<2>()) else {
            return Vec::new();
        };
        let field_count = u16::from_le_bytes(field_count_bytes) as usize;
        pos += 2;
        let mut row = HashMap::with_capacity(field_count);

        for _ in 0..field_count {
            // key_len: u8
            let Some(&key_len_byte) = buf.get(pos) else {
                return Vec::new();
            };
            let key_len = key_len_byte as usize;
            pos += 1;
            let Some(key_bytes) = buf.get(pos..pos + key_len) else {
                return Vec::new();
            };
            let key = String::from_utf8_lossy(key_bytes).to_string();
            pos += key_len;

            // val_len: u16
            let Some(&val_len_bytes) = buf.get(pos..).and_then(|s| s.first_chunk::<2>()) else {
                return Vec::new();
            };
            let val_len = u16::from_le_bytes(val_len_bytes) as usize;
            pos += 2;
            let Some(val_bytes) = buf.get(pos..pos + val_len) else {
                return Vec::new();
            };
            let val_str = String::from_utf8_lossy(val_bytes);
            pos += val_len;

            // 尝试解析为 JSON Value，失败则作为字符串
            let val = serde_json::from_str(&val_str)
                .unwrap_or_else(|_| Value::String(val_str.to_string()));
            row.insert(key, val);
        }
        rows.push(row);
    }
    rows
}

impl ApproxCache {
    pub fn new(default_ttl: u64, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            default_ttl,
            max_entries,
            semantic_threshold: 0.85,
        }
    }

    /// 将 filters 映射为特征向量（用于语义近似匹配）
    ///
    /// 5 维特征：[field_count, hash_avg, has_range, nested_ratio, keys_hash]
    /// keys_hash：对 filter 的 key 列表做独立 hash，增加区分度降低碰撞概率。
    pub fn filters_to_features(filters: &HashMap<String, Value>) -> Vec<f32> {
        let n = filters.len();
        let field_count = (n as f32 / 20.0).min(1.0);

        let hash_avg = if n > 0 {
            // DJB2 hash 累加：用 wrapping_add 防止多个 u64 hash 相加溢出
            let sum: u64 = filters
                .values()
                .map(|v| {
                    let s = v.to_string();
                    let mut h: u64 = 5381;
                    for byte in s.bytes() {
                        h = h.wrapping_mul(33).wrapping_add(byte as u64);
                    }
                    h
                })
                .fold(0u64, |acc, h| acc.wrapping_add(h));
            // 模从 10000 扩大到 1000000，降低碰撞概率（桶数 ×100）
            (sum % 1_000_000) as f32 / 1_000_000.0
        } else {
            0.0
        };

        let has_range = filters.values().any(|v| {
            let s = v.to_string();
            s.contains("range") || s.contains("gt") || s.contains("lt")
        }) as u8 as f32;

        let nested_count = filters.values().filter(|v| v.is_object()).count();
        let nested_ratio = (nested_count as f32 / (n.max(1) as f32)).min(1.0);

        // 第 5 维：对 key 列表做独立 hash（与 value hash 正交，增维降低碰撞）
        let keys_hash = if n > 0 {
            let mut kh: u64 = 5381;
            for key in filters.keys() {
                for byte in key.bytes() {
                    kh = kh.wrapping_mul(33).wrapping_add(byte as u64);
                }
            }
            (kh % 1_000_000) as f32 / 1_000_000.0
        } else {
            0.0
        };

        vec![field_count, hash_avg, has_range, nested_ratio, keys_hash]
    }

    /// 余弦相似度（semantic_lookup 配套，语义缓存接线预留）
    #[allow(dead_code)]
    pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
        if a.len() != b.len() || a.is_empty() {
            return 0.0;
        }
        let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm_a < 1e-10 || norm_b < 1e-10 {
            return 0.0;
        }
        dot / (norm_a * norm_b)
    }

    /// 语义近似查找（语义缓存接线预留）
    #[allow(dead_code)]
    pub fn semantic_lookup(&self, table: &str, feature_vec: &[f32]) -> Option<(Vec<u8>, u64)> {
        let prefix = format!("{}:", table);
        let mut best_sim = 0.0f32;
        let mut best_entry: Option<&CacheEntry> = None;

        for (key, entry) in &self.entries {
            if !key.starts_with(&prefix) {
                continue;
            }
            if entry.created_at.elapsed().as_secs() >= entry.ttl_secs {
                continue;
            }
            let sim = Self::cosine_similarity(feature_vec, &entry.feature_vec);
            if sim > best_sim {
                best_sim = sim;
                best_entry = Some(entry);
            }
        }

        if best_sim >= self.semantic_threshold {
            best_entry.map(|e| (e.data.clone(), e.total))
        } else {
            None
        }
    }

    /// A41: 获取并更新命中次数 + 最后访问时间（LFU+LRU 组合）
    pub fn get_and_touch(&mut self, key: &str) -> Option<(Vec<u8>, u64)> {
        if let Some(entry) = self.entries.get_mut(key)
            && entry.created_at.elapsed().as_secs() < entry.ttl_secs
        {
            entry.hits += 1;
            entry.last_access = Instant::now(); // A41: 更新 recency
            let data = entry.data.clone();
            let total = entry.total;
            return Some((data, total));
        }
        if let Some(entry) = self.entries.get(key)
            && entry.created_at.elapsed().as_secs() >= entry.ttl_secs
        {
            self.entries.remove(key);
        }
        None
    }

    /// A41: 写入缓存 — 淘汰策略使用 LFU+LRU 组合分数
    /// 审查 #5 修复：对数 LFU + 指数 LRU 衰减，两分量归一到可比量级。
    /// 原始公式 recency * 100.0 * 0.3 导致 recency 对低 hits 条目过度主导，
    /// 使 0-hit 新条目（score≈30）覆盖 40-hit 旧条目（score≈28）被误淘汰。
    /// 修正后：lfu=ln(1+hits) 阻尼高频，recency=exp(-Δt/60s) 指数衰减，
    /// 两分量均在 0~7 量级，权重 0.7/0.3 保持 LFU 优先。
    pub fn put_binary(&mut self, key: String, data: Vec<u8>, total: u64, feature_vec: Vec<f32>) {
        if self.max_entries == 0 {
            return;
        }
        if self.entries.len() >= self.max_entries
            && let Some(evict_key) = self
                .entries
                .iter()
                .min_by(|a, b| {
                    // LFU 分量：对数阻尼，1次→0.69, 10次→2.4, 100次→4.6
                    let lfu_a = (a.1.hits as f32 + 1.0).ln();
                    let lfu_b = (b.1.hits as f32 + 1.0).ln();
                    // LRU 分量：指数衰减，60s 时间常数（半衰期≈42s）
                    let recency_a = (-a.1.last_access.elapsed().as_secs_f32() / 60.0).exp();
                    let recency_b = (-b.1.last_access.elapsed().as_secs_f32() / 60.0).exp();
                    // 组合：LFU 0.7 + LRU 0.3，recency 乘 3.0 归一到与 lfu 可比的量级
                    let score_a = lfu_a * 0.7 + recency_a * 3.0 * 0.3;
                    let score_b = lfu_b * 0.7 + recency_b * 3.0 * 0.3;
                    score_a
                        .partial_cmp(&score_b)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&evict_key);
        }
        let now = Instant::now();
        self.entries.insert(
            key,
            CacheEntry {
                data,
                total,
                created_at: now,
                ttl_secs: self.default_ttl,
                hits: 0,
                feature_vec,
                last_access: now, // A41: 初始化最后访问时间
            },
        );
    }

    /// 失效指定表的所有缓存
    pub fn invalidate_table(&mut self, table: &str) {
        let prefix = format!("{}:", table);
        self.entries.retain(|k, _| !k.starts_with(&prefix));
    }

    /// 缓存统计
    pub fn stats(&self) -> (usize, u64) {
        let total_hits: u64 = self.entries.values().map(|e| e.hits).sum();
        (self.entries.len(), total_hits)
    }

    /// A-81 S-2: 清空全部近似查询缓存条目。
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
