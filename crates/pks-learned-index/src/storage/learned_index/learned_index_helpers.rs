//! Learned Index — AdaptiveRouter 自适应查询路由
//!
//! 从 learned_index.rs 提取，控制文件长度（铁律 2）。
//! 基于 LAI + LITune 增强，根据查询历史自动选择最优执行路径。

use std::collections::HashMap;

use super::{IndexRecommendation, QueryLearner, QueryType};

/// 查询路径选择
#[derive(Debug, Clone, PartialEq)]
pub enum QueryRoute {
    /// 直接点查（key 已知）
    PointLookup,
    /// 范围扫描（Aeris Filter 优化）
    RangeScan,
    /// 全表扫描（PAX 列式）
    FullScan,
    /// 过滤扫描（Zone Map + 延迟物化）
    FilteredScan,
    /// 向量搜索（HNSW）
    VectorSearch,
    /// 全文检索（BM25）
    TextSearch,
    /// 混合搜索（BM25 + HNSW → RRF）
    HybridSearch,
}

/// 自适应路由器：根据查询历史自动选择最优执行路径
pub struct AdaptiveRouter {
    learner: QueryLearner,
    hot_fields: HashMap<String, u64>,
    auto_optimize_threshold: u64,
}

impl Default for AdaptiveRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveRouter {
    pub fn new() -> Self {
        AdaptiveRouter {
            learner: QueryLearner::new(),
            hot_fields: HashMap::new(),
            auto_optimize_threshold: 20,
        }
    }

    /// 记录一次查询并学习模式
    pub fn record_query(
        &mut self,
        table: &str,
        field: &str,
        query_type: QueryType,
        selectivity: f32,
    ) {
        self.learner.learn(table, field, query_type, selectivity);
        let key = format!("{}:{}", table, field);
        *self.hot_fields.entry(key).or_insert(0) += 1;
    }

    /// 选择最优查询路径
    pub fn choose_route(
        &self,
        table: &str,
        field: &str,
        query_type: &QueryType,
        has_filter: bool,
        _has_vector: bool,
        has_text: bool,
    ) -> QueryRoute {
        let key = format!("{}:{}", table, field);
        let query_count = self.hot_fields.get(&key).copied().unwrap_or(0);

        if query_count < 5 {
            return match query_type {
                QueryType::PointLookup => QueryRoute::PointLookup,
                QueryType::RangeScan => QueryRoute::RangeScan,
                QueryType::FullScan => {
                    if has_filter {
                        QueryRoute::FilteredScan
                    } else {
                        QueryRoute::FullScan
                    }
                }
                QueryType::VectorSearch => QueryRoute::VectorSearch,
                QueryType::TextSearch => QueryRoute::TextSearch,
            };
        }

        match query_type {
            QueryType::PointLookup => QueryRoute::PointLookup,
            QueryType::RangeScan => QueryRoute::RangeScan,
            QueryType::FullScan => {
                if has_filter {
                    QueryRoute::FilteredScan
                } else {
                    QueryRoute::FullScan
                }
            }
            QueryType::VectorSearch => {
                if has_text {
                    QueryRoute::HybridSearch
                } else {
                    QueryRoute::VectorSearch
                }
            }
            QueryType::TextSearch => QueryRoute::TextSearch,
        }
    }

    /// 获取自动优化推荐
    pub fn auto_recommendations(&self) -> Vec<IndexRecommendation> {
        self.learner.recommend(self.auto_optimize_threshold)
    }

    /// 获取热字段 Top-N
    pub fn hot_fields(&self, top_n: usize) -> Vec<(String, u64)> {
        let mut fields: Vec<_> = self
            .hot_fields
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        fields.sort_by_key(|b| std::cmp::Reverse(b.1));
        fields.truncate(top_n);
        fields
    }

    pub fn set_auto_optimize_threshold(&mut self, threshold: u64) {
        self.auto_optimize_threshold = threshold;
    }

    pub fn learner(&self) -> &QueryLearner {
        &self.learner
    }
}
