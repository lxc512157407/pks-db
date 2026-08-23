//! 实现成熟度: [Full]
// ========================================================================
// 模块 2: SEFRQO — 自进化查询优化器 (SIGMOD 2026)
//
// 来源：USC + UPenn，SIGMOD 2026
// 核心思想：
//   记录每次查询的 (指纹, 策略, 延迟)，对相同/相似查询学习哪个策略最快，
//   自动为未来查询选择最优策略，从执行反馈中持续进化。
// ========================================================================

use std::collections::{HashMap, VecDeque};

/// 查询执行记录
#[derive(Debug, Clone)]
struct ExecutionRecord {
    /// 查询指纹（简化为向量维度 + k + filter 数量）
    query_fingerprint: u64,
    /// 使用的策略名称
    strategy: String,
    /// 实际延迟（微秒）
    latency_us: u64,
    /// 搜索结果数量
    result_count: usize,
    /// 召回率（如果有 ground truth）
    recall: Option<f32>,
}

/// 策略统计信息
#[derive(Debug, Clone)]
struct StrategyStats {
    total_latency: u64,
    count: u64,
    best_latency: u64,
    /// EWMA（指数加权移动平均）延迟：近期反馈权重更高。
    /// ewma = α × new + (1-α) × old，α = ewma_alpha。
    /// 相比简单平均（total/count），EWMA 能更快捕捉性能变化趋势。
    ewma_latency: f64,
}

/// SEFRQO 自进化查询优化器
///
/// 核心思想：
/// - 记录每次查询的 (指纹, 策略, 延迟)
/// - 对相同/相似查询，学习哪个策略最快
/// - 自动为未来查询选择最优策略
/// - 从执行反馈中持续进化
#[derive(Debug, Clone)]
pub struct QueryPlanLearner {
    /// 查询指纹 → (策略 → 平均延迟)
    strategy_stats: HashMap<u64, HashMap<String, StrategyStats>>,
    /// 插入顺序（FIFO 淘汰用）
    insertion_order: VecDeque<u64>,
    /// 最大记录数（防止内存膨胀）
    max_records: usize,
    /// 总学习次数
    total_learnings: u64,
    /// EWMA 衰减因子（0~1）：越大越看重近期反馈，0.3 = 近期占 30% 权重。
    /// α=0.3 时约 7 次更新后旧数据权重降至 5% 以下。
    ewma_alpha: f32,
}

impl Default for QueryPlanLearner {
    fn default() -> Self {
        Self {
            strategy_stats: HashMap::new(),
            insertion_order: VecDeque::new(),
            max_records: 10000,
            total_learnings: 0,
            ewma_alpha: 0.3,
        }
    }
}

impl QueryPlanLearner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 生成查询指纹
    pub fn fingerprint_query(dim: usize, k: usize, has_filter: bool, filter_count: usize) -> u64 {
        let mut hash: u64 = 14695981039346656037;
        for &b in dim.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        for &b in k.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        if has_filter {
            hash ^= 0xFF;
            hash = hash.wrapping_mul(1099511628211);
        }
        for &b in filter_count.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        hash
    }

    /// 记录查询执行结果（搜索完成后调用）
    pub fn record_execution(
        &mut self,
        fingerprint: u64,
        strategy: &str,
        latency_us: u64,
        _result_count: usize,
    ) {
        // 构造执行记录（用于审计/日志/未来扩展，消除 dead_code warning）
        let record = ExecutionRecord {
            query_fingerprint: fingerprint,
            strategy: strategy.to_string(),
            latency_us,
            result_count: _result_count,
            recall: None,
        };
        tracing::debug!(
            fingerprint = record.query_fingerprint,
            strategy = %record.strategy,
            latency_us = record.latency_us,
            result_count = record.result_count,
            has_recall = record.recall.is_some(),
            "SEFRQO: recording query execution"
        );

        self.total_learnings += 1;
        let entry = self.strategy_stats.entry(fingerprint).or_default();
        let stats = entry.entry(strategy.to_string()).or_insert(StrategyStats {
            total_latency: 0,
            count: 0,
            best_latency: u64::MAX,
            ewma_latency: latency_us as f64,
        });
        stats.total_latency += latency_us;
        stats.count += 1;
        if latency_us < stats.best_latency {
            stats.best_latency = latency_us;
        }
        // EWMA 更新：ewma = α × new + (1-α) × old
        let alpha = self.ewma_alpha as f64;
        stats.ewma_latency = alpha * latency_us as f64 + (1.0 - alpha) * stats.ewma_latency;

        // 记录插入顺序（仅 new fingerprint 时）
        if !self.insertion_order.contains(&fingerprint) {
            self.insertion_order.push_back(fingerprint);
        }

        // FIFO 淘汰：超过容量时移除最早插入的 fingerprint
        while self.strategy_stats.len() > self.max_records {
            if let Some(oldest) = self.insertion_order.pop_front() {
                self.strategy_stats.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// 为查询推荐最优策略（基于历史 best_latency）
    ///
    /// 返回 (策略名, 预估延迟)
    pub fn recommend_strategy(&self, fingerprint: u64) -> Option<(String, u64)> {
        let strategies = self.strategy_stats.get(&fingerprint)?;
        let best = strategies.iter().min_by_key(|(_, s)| s.best_latency)?;
        Some((best.0.clone(), best.1.best_latency))
    }

    /// 为查询推荐最优策略（基于 EWMA 延迟，捕捉近期性能变化趋势）。
    ///
    /// 与 `recommend_strategy` 的区别：EWMA 对近期反馈更敏感，
    /// 适合检测到性能退化后快速切换策略的场景。
    /// 返回 (策略名, EWMA 延迟)
    pub fn recommend_strategy_ewma(&self, fingerprint: u64) -> Option<(String, f64)> {
        let strategies = self.strategy_stats.get(&fingerprint)?;
        let best = strategies.iter().min_by(|(_, a), (_, b)| {
            a.ewma_latency
                .partial_cmp(&b.ewma_latency)
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        Some((best.0.clone(), best.1.ewma_latency))
    }

    /// 获取查询的所有策略比较（含 EWMA）
    ///
    /// 返回 Vec<(策略名, 简单平均延迟, best_latency, EWMA延迟)>
    pub fn get_strategy_comparison(&self, fingerprint: u64) -> Vec<(String, f64, u64, f64)> {
        let strategies = match self.strategy_stats.get(&fingerprint) {
            Some(s) => s,
            None => return Vec::new(),
        };
        strategies
            .iter()
            .map(|(name, stats)| {
                let avg = stats.total_latency as f64 / stats.count as f64;
                (name.clone(), avg, stats.best_latency, stats.ewma_latency)
            })
            .collect()
    }
}
