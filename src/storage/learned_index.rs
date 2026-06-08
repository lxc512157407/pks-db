/// Learned Adaptive Index — 学习型自适应索引
///
/// 基于查询模式分析，自动推荐最优索引策略：
///   - 高频过滤字段 → 推荐创建字段索引/布隆过滤器
///   - 范围查询 → 推荐创建 Zone Map / 排序索引
///   - 向量查询 → 推荐调整 HNSW 参数
///
/// 论文支撑：
///   - LAI (Learned Adaptive Index, SIGMOD'25) — 学习型索引结构
///   - VEGA (ICDE'24) — 自适应向量索引
///   - The Case for Learned Index Structures (Kraska et al., SIGMOD'18)

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 索引类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum IndexType {
    /// 字段索引（精确匹配）
    FieldIndex,
    /// 布隆过滤器（存在性检查）
    BloomFilter,
    /// Zone Map（范围统计）
    ZoneMap,
    /// HNSW 向量索引
    HnswVector,
    /// BM25 全文索引
    Bm25Text,
    /// 复合索引
    Composite,
}

/// 查询特征
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryFeature {
    pub table: String,
    pub field: String,
    pub query_count: u64,
    pub query_type: QueryType,
    /// 选择性（0.0 - 1.0，越低越精确）
    pub selectivity: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum QueryType {
    PointLookup,
    RangeScan,
    FullScan,
    VectorSearch,
    TextSearch,
}

/// 索引推荐
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexRecommendation {
    pub table: String,
    pub field: String,
    pub index_type: IndexType,
    pub reason: String,
    /// 预估查询加速倍数
    pub estimated_speedup: f32,
    /// 优先级（0-100）
    pub priority: u32,
}

/// 查询模式学习器
pub struct QueryLearner {
    features: HashMap<String, QueryFeature>,
}

impl QueryLearner {
    pub fn new() -> Self {
        QueryLearner {
            features: HashMap::new(),
        }
    }

    /// 学习一次查询模式
    pub fn learn(&mut self, table: &str, field: &str, query_type: QueryType, selectivity: f32) {
        let key = format!("{}:{}", table, field);
        let feature = self.features.entry(key).or_insert(QueryFeature {
            table: table.to_string(),
            field: field.to_string(),
            query_count: 0,
            query_type: query_type.clone(),
            selectivity: 0.5,
        });

        feature.query_count += 1;
        // 更新选择性（指数移动平均）
        feature.selectivity = feature.selectivity * 0.8 + selectivity * 0.2;
    }

    /// 生成索引推荐
    pub fn recommend(&self, min_queries: u64) -> Vec<IndexRecommendation> {
        let mut recs = Vec::new();

        for feature in self.features.values() {
            if feature.query_count < min_queries {
                continue;
            }

            let (index_type, speedup, priority) = match &feature.query_type {
                QueryType::PointLookup => {
                    if feature.selectivity < 0.1 {
                        (IndexType::FieldIndex, 10.0, 90)
                    } else {
                        (IndexType::BloomFilter, 3.0, 60)
                    }
                }
                QueryType::RangeScan => (IndexType::ZoneMap, 5.0, 70),
                QueryType::FullScan => {
                    if feature.selectivity < 0.3 {
                        (IndexType::FieldIndex, 8.0, 80)
                    } else {
                        (IndexType::ZoneMap, 2.0, 40)
                    }
                }
                QueryType::VectorSearch => (IndexType::HnswVector, 20.0, 95),
                QueryType::TextSearch => (IndexType::Bm25Text, 15.0, 85),
            };

            let reason = format!(
                "字段 {} 在 {} 次查询中被使用（{}模式，选择性 {:.1}%），推荐 {} 索引",
                feature.field,
                feature.query_count,
                match &feature.query_type {
                    QueryType::PointLookup => "点查",
                    QueryType::RangeScan => "范围扫描",
                    QueryType::FullScan => "全表扫描",
                    QueryType::VectorSearch => "向量检索",
                    QueryType::TextSearch => "文本检索",
                },
                feature.selectivity * 100.0,
                match &index_type {
                    IndexType::FieldIndex => "字段",
                    IndexType::BloomFilter => "布隆过滤器",
                    IndexType::ZoneMap => "Zone Map",
                    IndexType::HnswVector => "HNSW向量",
                    IndexType::Bm25Text => "BM25全文",
                    IndexType::Composite => "复合",
                }
            );

            recs.push(IndexRecommendation {
                table: feature.table.clone(),
                field: feature.field.clone(),
                index_type,
                reason,
                estimated_speedup: speedup,
                priority,
            });
        }

        // 按优先级排序
        recs.sort_by(|a, b| b.priority.cmp(&a.priority));
        recs
    }

    /// 获取所有查询特征
    pub fn get_features(&self) -> Vec<&QueryFeature> {
        self.features.values().collect()
    }
}

// ========================================================================
// AdaptiveRouter — 自适应查询路由（LAI + LITune 增强）
// ========================================================================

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

impl AdaptiveRouter {
    pub fn new() -> Self {
        AdaptiveRouter {
            learner: QueryLearner::new(),
            hot_fields: HashMap::new(),
            auto_optimize_threshold: 20,
        }
    }

    /// 记录一次查询并学习模式
    pub fn record_query(&mut self, table: &str, field: &str, query_type: QueryType, selectivity: f32) {
        self.learner.learn(table, field, query_type, selectivity);
        let key = format!("{}:{}", table, field);
        *self.hot_fields.entry(key).or_insert(0) += 1;
    }

    /// 选择最优查询路径
    pub fn choose_route(&self, table: &str, field: &str, query_type: &QueryType, has_filter: bool, _has_vector: bool, has_text: bool) -> QueryRoute {
        let key = format!("{}:{}", table, field);
        let query_count = self.hot_fields.get(&key).copied().unwrap_or(0);

        if query_count < 5 {
            return match query_type {
                QueryType::PointLookup => QueryRoute::PointLookup,
                QueryType::RangeScan => QueryRoute::RangeScan,
                QueryType::FullScan => {
                    if has_filter { QueryRoute::FilteredScan } else { QueryRoute::FullScan }
                }
                QueryType::VectorSearch => QueryRoute::VectorSearch,
                QueryType::TextSearch => QueryRoute::TextSearch,
            };
        }

        match query_type {
            QueryType::PointLookup => QueryRoute::PointLookup,
            QueryType::RangeScan => QueryRoute::RangeScan,
            QueryType::FullScan => {
                if has_filter { QueryRoute::FilteredScan } else { QueryRoute::FullScan }
            }
            QueryType::VectorSearch => {
                if has_text { QueryRoute::HybridSearch } else { QueryRoute::VectorSearch }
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
        let mut fields: Vec<_> = self.hot_fields.iter().map(|(k, v)| (k.clone(), *v)).collect();
        fields.sort_by(|a, b| b.1.cmp(&a.1));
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

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_learn_point_lookup() {
        let mut learner = QueryLearner::new();
        learner.learn("users", "id", QueryType::PointLookup, 0.01);
        learner.learn("users", "id", QueryType::PointLookup, 0.01);

        let features = learner.get_features();
        assert_eq!(features.len(), 1);
        assert_eq!(features[0].query_count, 2);
    }

    #[test]
    fn test_recommend_field_index() {
        let mut learner = QueryLearner::new();
        for _ in 0..10 {
            learner.learn("users", "email", QueryType::PointLookup, 0.01);
        }

        let recs = learner.recommend(5);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].index_type, IndexType::FieldIndex);
        assert!(recs[0].estimated_speedup > 5.0);
    }

    #[test]
    fn test_recommend_zone_map() {
        let mut learner = QueryLearner::new();
        for _ in 0..10 {
            learner.learn("orders", "amount", QueryType::RangeScan, 0.3);
        }

        let recs = learner.recommend(5);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].index_type, IndexType::ZoneMap);
    }

    #[test]
    fn test_recommend_vector() {
        let mut learner = QueryLearner::new();
        for _ in 0..5 {
            learner.learn("docs", "embedding", QueryType::VectorSearch, 0.01);
        }

        let recs = learner.recommend(3);
        assert_eq!(recs[0].index_type, IndexType::HnswVector);
    }

    #[test]
    fn test_min_queries_filter() {
        let mut learner = QueryLearner::new();
        learner.learn("users", "name", QueryType::PointLookup, 0.1);

        let recs = learner.recommend(10);
        assert!(recs.is_empty());
    }

    #[test]
    fn test_selectivity_update() {
        let mut learner = QueryLearner::new();
        learner.learn("t", "f", QueryType::PointLookup, 0.1);
        learner.learn("t", "f", QueryType::PointLookup, 0.5);
        learner.learn("t", "f", QueryType::PointLookup, 0.9);

        let features = learner.get_features();
        assert!(features[0].selectivity > 0.3);
    }

    #[test]
    fn test_priority_ordering() {
        let mut learner = QueryLearner::new();
        for _ in 0..10 {
            learner.learn("t1", "f1", QueryType::PointLookup, 0.01);
        }
        for _ in 0..10 {
            learner.learn("t2", "f2", QueryType::FullScan, 0.5);
        }

        let recs = learner.recommend(5);
        assert!(recs[0].priority >= recs[1].priority);
    }

    #[test]
    fn test_empty_learner() {
        let learner = QueryLearner::new();
        assert!(learner.recommend(1).is_empty());
        assert!(learner.get_features().is_empty());
    }

    #[test]
    fn test_recommend_text_search() {
        let mut learner = QueryLearner::new();
        for _ in 0..10 {
            learner.learn("articles", "content", QueryType::TextSearch, 0.05);
        }

        let recs = learner.recommend(5);
        assert_eq!(recs[0].index_type, IndexType::Bm25Text);
    }

    #[test]
    fn test_adaptive_router_cold_query() {
        let router = AdaptiveRouter::new();
        let route = router.choose_route("users", "id", &QueryType::PointLookup, false, false, false);
        assert_eq!(route, QueryRoute::PointLookup);
    }

    #[test]
    fn test_adaptive_router_hot_field() {
        let mut router = AdaptiveRouter::new();
        for _ in 0..10 {
            router.record_query("users", "email", QueryType::PointLookup, 0.01);
        }
        let route = router.choose_route("users", "email", &QueryType::PointLookup, false, false, false);
        assert_eq!(route, QueryRoute::PointLookup);
    }

    #[test]
    fn test_adaptive_router_filtered_scan() {
        let mut router = AdaptiveRouter::new();
        for _ in 0..10 {
            router.record_query("users", "age", QueryType::FullScan, 0.3);
        }
        let route = router.choose_route("users", "age", &QueryType::FullScan, true, false, false);
        assert_eq!(route, QueryRoute::FilteredScan);
    }

    #[test]
    fn test_adaptive_router_hybrid_search() {
        let mut router = AdaptiveRouter::new();
        for _ in 0..10 {
            router.record_query("docs", "content", QueryType::VectorSearch, 0.01);
        }
        let route = router.choose_route("docs", "content", &QueryType::VectorSearch, false, true, true);
        assert_eq!(route, QueryRoute::HybridSearch);
    }

    #[test]
    fn test_hot_fields_ranking() {
        let mut router = AdaptiveRouter::new();
        for _ in 0..100 {
            router.record_query("users", "email", QueryType::PointLookup, 0.01);
        }
        for _ in 0..10 {
            router.record_query("users", "name", QueryType::PointLookup, 0.1);
        }
        let hot = router.hot_fields(5);
        assert_eq!(hot[0].0, "users:email");
        assert_eq!(hot[0].1, 100);
    }
}
