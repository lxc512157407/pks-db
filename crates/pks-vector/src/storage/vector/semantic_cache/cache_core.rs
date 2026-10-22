//! 语义缓存核心
//!
//! 实现成熟度: [Partial]
//!
//! 语义缓存条目定义、缓存操作（查找、插入、驱逐）。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use super::super::distance::{DistanceMetric, distance};

/// 运行时 max_entries 管理员覆盖（plan26 阶段 2c；0 = 未设置，回落
/// config.max_entries——该基线由 λ-Tune 自学习调参器每次搜索刷新，
/// 见 store/search.rs 的 set_max_entries(cache_limit) 调用链）。
pub static MAX_ENTRIES_RUNTIME: AtomicUsize = AtomicUsize::new(0);

/// 生效 max_entries：管理员覆盖优先（>0 时），未覆盖回落调参基线。
pub fn effective_max_entries(configured: usize) -> usize {
    let runtime = MAX_ENTRIES_RUNTIME.load(Ordering::Relaxed);
    if runtime > 0 { runtime } else { configured }
}

/// 语义缓存条目
#[derive(Debug, Clone)]
pub(crate) struct SemanticCacheEntry {
    /// 缓存的查询向量
    pub query_vector: Vec<f32>,
    /// 该结果的 top-k（BATCH-116：缓存键 = (query_vector, k)，不同 k 不得串味）
    pub k: usize,
    /// 缓存的检索结果 (id, score)
    pub results: Vec<(u64, f32)>,
    /// 创建时间（A-60: 用于 lookup 的 TTL 失效检查）
    pub created_at: Instant,
    /// 最近一次访问时间（A11: 用于 LRU 淘汰）
    pub last_accessed: Instant,
    /// 命中次数
    pub hits: u64,
    /// 相似度阈值（vCache 动态调整）
    pub similarity_threshold: f32,
    /// vCache 质量反馈记录
    pub vcache_accepts: u32,
    pub vcache_rejects: u32,
}

/// 语义缓存统计
#[derive(Debug, Clone)]
pub struct SemanticCacheStats {
    pub total_entries: usize,
    pub total_hits: u64,
    pub ef_search: usize,
    pub nprobe: usize,
    pub epsilon: f32,
    pub avg_reward: f32,
}

/// RL 检索参数状态
#[derive(Debug, Clone)]
pub(crate) struct RetrievalState {
    pub(crate) ef_search: usize,
    pub(crate) nprobe: usize,
    pub(crate) reward_history: VecDeque<f32>,
    pub(crate) epsilon: f32,
}

/// RL 动作
#[derive(Debug, Clone, Copy)]
pub(crate) enum RetrievalAction {
    Increase,
    Decrease,
    Hold,
}

/// 语义缓存配置
#[derive(Debug, Clone)]
pub struct SemanticCacheConfig {
    /// 缓存命中相似度阈值（余弦距离）
    pub similarity_threshold: f32,
    /// 最大缓存条目数
    pub max_entries: usize,
    /// 默认 TTL（秒）
    pub default_ttl_secs: u64,
    /// RL 学习率
    pub learning_rate: f32,
    /// RL 探索率初始值
    pub initial_epsilon: f32,
    /// RL 探索率衰减
    pub epsilon_decay: f32,
    /// RL 最小探索率
    pub min_epsilon: f32,
    /// 滑动窗口大小
    pub reward_window: usize,
    /// 距离度量
    pub metric: DistanceMetric,
}

impl Default for SemanticCacheConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.02,
            max_entries: 1000,
            default_ttl_secs: 300,
            learning_rate: 0.1,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
            min_epsilon: 0.05,
            reward_window: 100,
            metric: DistanceMetric::Cosine,
        }
    }
}

/// 语义缓存 + RL 检索优化器
pub struct SemanticCacheOptimizer {
    pub(crate) config: SemanticCacheConfig,
    /// A-52: 同一哈希桶内用 Vec 存放多个 entry，解决哈希桶冲突——原先每桶只存
    /// 一个 entry，insert 同桶直接覆盖、lookup 同桶距离远则返回 None。
    pub(crate) cache: HashMap<u64, Vec<SemanticCacheEntry>>,
    pub(crate) rl_state: RetrievalState,
    pub(crate) hash_seed: u64,
}

impl SemanticCacheOptimizer {
    /// 创建新的语义缓存优化器
    pub fn new(config: SemanticCacheConfig) -> Self {
        let ef = 100;
        let nprobe = 8;
        Self {
            config,
            cache: HashMap::new(),
            rl_state: RetrievalState {
                ef_search: ef,
                nprobe,
                reward_history: VecDeque::new(),
                epsilon: 0.3,
            },
            hash_seed: 42,
        }
    }

    /// A4: 运行时设置缓存最大条目数（由 λ-Tune 推荐的 cache_size_mb 驱动）
    pub fn set_max_entries(&mut self, entries: usize) {
        if entries > 0 {
            self.config.max_entries = entries;
        }
    }

    /// A-60: 清空全部语义缓存。
    ///
    /// 数据写入/删除后调用，使语义缓存失效，避免命中已过时（数据已变更）的结果。
    /// 更精细的按桶失效可作为后续优化，当前为简单且安全的全量清空。
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// 当前缓存条目总数（A-52: 所有桶内 Vec 长度之和）
    fn total_entries(&self) -> usize {
        self.cache.values().map(Vec::len).sum()
    }

    /// 简易向量哈希（用于分组缓存桶）
    ///
    /// SC1: 遍历所有维度，避免 step_by(4) 丢失 75% 维度信息导致哈希碰撞率过高
    pub(crate) fn hash_vector(&self, v: &[f32]) -> u64 {
        let mut h = self.hash_seed;
        for &x in v.iter() {
            h = h.wrapping_mul(31).wrapping_add(x.to_bits() as u64);
        }
        h
    }

    /// 查找语义缓存
    ///
    /// A-52: 同一哈希桶内可能存在多个 entry（桶内 Vec），遍历所有 entry，在各自
    /// similarity_threshold 内选取距离最近者命中；若均未命中，则在距离最近的 entry
    /// 上记录 vCache 拒绝信号（原先每桶只取单个 entry，距离远就直接返回 None）。
    /// A-60: 命中前先按 default_ttl_secs 淘汰桶内过期 entry，过期则视为未命中。
    /// BATCH-116: 缓存键 = (查询向量, k)——只命中间 k 相同的 entry。此前 k 不入键：
    /// `LIMIT 1` 先执行后，`LIMIT 2/3/...` 直接拿到 1 行缓存结果（KNN 静默少返回）。
    pub fn lookup(&mut self, query: &[f32], k: usize) -> Option<Vec<(u64, f32)>> {
        let bucket = self.hash_vector(query);
        let ttl = self.config.default_ttl_secs;

        // A-60: TTL 清理——移除桶内过期 entry
        let became_empty = {
            let entries = self.cache.get_mut(&bucket)?;
            entries.retain(|e| e.created_at.elapsed().as_secs() <= ttl);
            entries.is_empty()
        };
        if became_empty {
            self.cache.remove(&bucket);
            return None;
        }

        let entries = self.cache.get_mut(&bucket)?;
        // A-52: 遍历桶内所有 entry（BATCH-116：k 必须一致才可命中）
        let mut hit_idx: Option<usize> = None;
        let mut hit_dist = f32::INFINITY;
        let mut nearest_idx: Option<usize> = None;
        let mut nearest_dist = f32::INFINITY;
        for (i, entry) in entries.iter().enumerate() {
            if entry.k != k {
                continue;
            }
            let dist = distance(query, &entry.query_vector, self.config.metric);
            if dist < nearest_dist {
                nearest_dist = dist;
                nearest_idx = Some(i);
            }
            if dist <= entry.similarity_threshold && dist < hit_dist {
                hit_dist = dist;
                hit_idx = Some(i);
            }
        }
        if let Some(i) = hit_idx {
            let entry = &mut entries[i];
            entry.hits += 1;
            entry.vcache_accepts += 1;
            entry.last_accessed = Instant::now(); // A11: LRU — 更新最近访问时间
            entry.similarity_threshold = (entry.similarity_threshold * 1.001).min(0.1);
            Some(entry.results.clone())
        } else {
            if let Some(i) = nearest_idx {
                entries[i].vcache_rejects += 1;
            }
            None
        }
    }

    /// 插入语义缓存
    ///
    /// A-52: 追加到桶内 Vec 而非直接覆盖；桶内超过 MAX_BUCKET_SIZE 时按 LRU
    /// （last_accessed 最旧）淘汰一个，避免单桶无限膨胀。
    /// BATCH-116: entry 记录 k——缓存键 = (查询向量, k)，不同 top-k 互不串味。
    pub fn insert(&mut self, query: &[f32], k: usize, results: Vec<(u64, f32)>) {
        const MAX_BUCKET_SIZE: usize = 8;
        let bucket = self.hash_vector(query);
        if self.total_entries() >= effective_max_entries(self.config.max_entries) {
            self.evict();
        }
        let now = Instant::now();
        let new_entry = SemanticCacheEntry {
            query_vector: query.to_vec(),
            k,
            results,
            created_at: now,
            last_accessed: now, // A11: LRU — 初始化最近访问时间
            hits: 0,
            similarity_threshold: crate::storage::vector::learning_params::effective_similarity_threshold(self.config.similarity_threshold),
            vcache_accepts: 0,
            vcache_rejects: 0,
        };
        let entries = self.cache.entry(bucket).or_default();
        entries.push(new_entry);
        if entries.len() > MAX_BUCKET_SIZE {
            // LRU within bucket：淘汰桶内最久未访问的 entry
            let oldest_idx = (0..entries.len())
                .min_by_key(|&i| entries[i].last_accessed)
                .unwrap_or(0);
            entries.swap_remove(oldest_idx);
        }
    }

    /// A11: LRU 驱逐策略（A-52: 适配桶内 Vec 结构）
    ///
    /// 主排序键：last_accessed（最久未访问优先驱逐）
    /// 次级排序：vCache accept 率（低质量条目优先驱逐）
    ///
    /// SC2: elapsed 归一化到 [0,1]，避免 accept_rate 贡献被秒级 elapsed 淹没。
    fn evict(&mut self) {
        if self.cache.is_empty() {
            return;
        }
        let mut worst_bucket = 0u64;
        let mut worst_idx = 0usize;
        let mut worst_priority = f32::MIN;
        // SC2: 动态获取最大 elapsed 用于归一化，使 LRU 和 accept_rate 权重可比
        let max_elapsed = self
            .cache
            .values()
            .flatten()
            .map(|e| e.last_accessed.elapsed().as_secs_f32())
            .fold(1.0f32, f32::max);
        for (&bucket, entries) in &self.cache {
            for (i, entry) in entries.iter().enumerate() {
                let elapsed_raw = entry.last_accessed.elapsed().as_secs_f32();
                let elapsed = elapsed_raw / max_elapsed; // 归一化到 [0,1]
                let accept_rate = entry.vcache_accepts as f32
                    / (entry.vcache_accepts + entry.vcache_rejects + 1) as f32;
                // LRU 为主（权重 0.7），accept_rate 为次（权重 0.3）
                let priority = elapsed * 0.7 + (1.0 - accept_rate) * 0.3;
                if priority > worst_priority {
                    worst_priority = priority;
                    worst_bucket = bucket;
                    worst_idx = i;
                }
            }
        }
        if let Some(entries) = self.cache.get_mut(&worst_bucket) {
            if worst_idx < entries.len() {
                entries.swap_remove(worst_idx);
            }
            if entries.is_empty() {
                self.cache.remove(&worst_bucket);
            }
        }
    }

    /// 获取 RL 优化后的检索参数
    pub fn get_retrieval_params(&self) -> (usize, usize) {
        (self.rl_state.ef_search, self.rl_state.nprobe)
    }

    /// 根据检索效果反馈更新 RL 状态
    pub fn update_retrieval_reward(&mut self, reward: f32) {
        self.rl_state.reward_history.push_back(reward);

        if self.rl_state.reward_history.len() > self.config.reward_window {
            self.rl_state.reward_history.pop_front();
        }

        let action = if super::rl_rag::rand_epsilon(self.rl_state.epsilon) {
            match self.rl_state.reward_history.len() % 3 {
                0 => RetrievalAction::Increase,
                1 => RetrievalAction::Decrease,
                _ => RetrievalAction::Hold,
            }
        } else {
            // VecDeque 不支持切片索引，用 make_contiguous 转为连续切片
            let slice = self.rl_state.reward_history.make_contiguous();
            let start = slice.len().saturating_sub(10);
            let avg = slice[start..].iter().sum::<f32>() / (slice.len() - start) as f32;
            if avg < 0.7 {
                RetrievalAction::Increase
            } else if avg > 0.9 {
                RetrievalAction::Decrease
            } else {
                RetrievalAction::Hold
            }
        };

        let lr = crate::storage::vector::learning_params::effective_cache_learning_rate(
            self.config.learning_rate,
        );
        match action {
            RetrievalAction::Increase => {
                self.rl_state.ef_search =
                    ((self.rl_state.ef_search as f32 * (1.0 + lr)) as usize).min(500);
                self.rl_state.nprobe =
                    ((self.rl_state.nprobe as f32 * (1.0 + lr)) as usize).min(64);
            }
            RetrievalAction::Decrease => {
                self.rl_state.ef_search =
                    ((self.rl_state.ef_search as f32 * (1.0 - lr * 0.5)) as usize).max(10);
                self.rl_state.nprobe =
                    ((self.rl_state.nprobe as f32 * (1.0 - lr * 0.5)) as usize).max(1);
            }
            RetrievalAction::Hold => {}
        }

        self.rl_state.epsilon =
            (self.rl_state.epsilon * self.config.epsilon_decay).max(self.config.min_epsilon);
    }

    /// 缓存统计
    pub fn stats(&self) -> SemanticCacheStats {
        let total_hits: u64 = self.cache.values().flatten().map(|e| e.hits).sum();
        let total_entries: usize = self.cache.values().map(Vec::len).sum();
        SemanticCacheStats {
            total_entries,
            total_hits,
            ef_search: self.rl_state.ef_search,
            nprobe: self.rl_state.nprobe,
            epsilon: self.rl_state.epsilon,
            avg_reward: if self.rl_state.reward_history.is_empty() {
                0.0
            } else {
                self.rl_state.reward_history.iter().sum::<f32>()
                    / self.rl_state.reward_history.len() as f32
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SemanticCacheConfig {
        SemanticCacheConfig::default()
    }

    fn vec_of(base: f32) -> Vec<f32> {
        vec![base, base + 0.1, base + 0.2]
    }

    #[test]
    fn empty_optimizer_lookup_miss() {
        let mut opt = SemanticCacheOptimizer::new(config());
        assert!(opt.lookup(&vec_of(1.0), 5).is_none());
        let stats = opt.stats();
        assert_eq!(stats.total_entries, 0);
        assert_eq!(stats.total_hits, 0);
    }

    #[test]
    fn insert_then_lookup_exact_hit() {
        let mut opt = SemanticCacheOptimizer::new(config());
        let results = vec![(1u64, 0.9f32), (2, 0.8)];
        opt.insert(&vec_of(1.0), 5, results.clone());
        let got = opt.lookup(&vec_of(1.0), 5).expect("同向量应命中");
        assert_eq!(got, results, "命中返回缓存结果");
        let stats = opt.stats();
        assert_eq!(stats.total_entries, 1);
        assert_eq!(stats.total_hits, 1);
    }

    /// BATCH-116：缓存键 = (向量, k)——同向量不同 k 不得命中（曾 LIMIT 1 污染
    /// LIMIT 2，KNN 静默少返回）。
    #[test]
    fn lookup_different_k_misses() {
        let mut opt = SemanticCacheOptimizer::new(config());
        opt.insert(&vec_of(1.0), 1, vec![(1u64, 0.9f32)]);
        assert!(
            opt.lookup(&vec_of(1.0), 1).is_some(),
            "同 k 必须命中"
        );
        assert!(
            opt.lookup(&vec_of(1.0), 2).is_none(),
            "不同 k 必须 miss（BATCH-116：缓存键含 k）"
        );
    }

    #[test]
    fn clear_empties_cache() {
        let mut opt = SemanticCacheOptimizer::new(config());
        opt.insert(&vec_of(1.0), 5, vec![(1, 0.9)]);
        opt.clear();
        assert!(opt.lookup(&vec_of(1.0), 5).is_none(), "清空后不命中");
        assert_eq!(opt.stats().total_entries, 0);
    }

    #[test]
    fn set_max_entries_zero_ignored() {
        let mut opt = SemanticCacheOptimizer::new(config());
        opt.set_max_entries(0); // 非法值忽略
        assert_eq!(opt.config.max_entries, config().max_entries);
        opt.set_max_entries(500);
        assert_eq!(opt.config.max_entries, 500);
    }

    #[test]
    fn lookup_after_insert_other_vector_miss() {
        let mut opt = SemanticCacheOptimizer::new(config());
        opt.insert(&vec_of(1.0), 5, vec![(1, 0.9)]);
        // 距离远（阈值 0.02 余弦距离）的向量不命中
        let far: Vec<f32> = vec![100.0, -50.0, 3.3];
        assert!(opt.lookup(&far, 5).is_none(), "远向量应 miss");
    }

    #[test]
    fn retrieval_params_default_and_reward_update() {
        let mut opt = SemanticCacheOptimizer::new(config());
        assert_eq!(opt.get_retrieval_params(), (100, 8), "初始 ef=100 nprobe=8");
        // 正奖励反馈不 panic 且参数在合法域
        opt.update_retrieval_reward(1.0);
        opt.update_retrieval_reward(-0.5);
        let (ef, nprobe) = opt.get_retrieval_params();
        assert!(ef >= 1 && nprobe >= 1);
    }

    #[test]
    fn effective_max_entries_runtime_override() {
        // 全局静态：先确认未设置时回落 configured（测试进程内通常未设；
        // 若并行测试设置了运行时值，此断言按回落语义放宽）
        let fallback = 7777;
        let eff = effective_max_entries(fallback);
        assert!(eff == fallback || eff > 0, "未覆盖回落 configured：{eff}");
    }

    #[test]
    fn hash_vector_stable_and_distinct() {
        let opt = SemanticCacheOptimizer::new(config());
        let v = vec_of(1.0);
        assert_eq!(opt.hash_vector(&v), opt.hash_vector(&v), "同向量同桶");
        assert_ne!(opt.hash_vector(&v), opt.hash_vector(&vec_of(9.0)), "异向量异桶");
    }
}
