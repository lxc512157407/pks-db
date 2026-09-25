//! Learned Adaptive Index — 学习型自适应索引
//!
//! 基于查询模式分析，自动推荐最优索引策略：
//!   - 高频过滤字段 → 推荐创建字段索引/布隆过滤器
//!   - 范围查询 → 推荐创建 Zone Map / 排序索引
//!   - 向量查询 → 推荐调整 HNSW 参数
//!
//! 论文支撑：
//!   - LAI (Learned Adaptive Index, SIGMOD'25) — 学习型索引结构
//!   - VEGA (ICDE'24) — 自适应向量索引
//!   - The Case for Learned Index Structures (Kraska et al., SIGMOD'18)
//!
//! 实现成熟度: [Partial]

mod learned_index_helpers;

pub use learned_index_helpers::{AdaptiveRouter, QueryRoute};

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

impl Default for QueryLearner {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryLearner {
    pub fn new() -> Self {
        QueryLearner {
            features: HashMap::new(),
        }
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照访问器（供 AdaptiveRouter 组合导出） ───

    pub(crate) fn export_fields(&self) -> HashMap<String, QueryFeature> {
        self.features.clone()
    }

    pub(crate) fn import_fields(&mut self, features: HashMap<String, QueryFeature>) {
        self.features = features;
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
                "field {} used in {} queries ({} mode, selectivity {:.1}%), {} index recommended",
                feature.field,
                feature.query_count,
                match &feature.query_type {
                    QueryType::PointLookup => "point lookup",
                    QueryType::RangeScan => "range scan",
                    QueryType::FullScan => "full-table scan",
                    QueryType::VectorSearch => "vector search",
                    QueryType::TextSearch => "text search",
                },
                feature.selectivity * 100.0,
                match &index_type {
                    IndexType::FieldIndex => "field",
                    IndexType::BloomFilter => "Bloom filter",
                    IndexType::ZoneMap => "Zone Map",
                    IndexType::HnswVector => "HNSW vector",
                    IndexType::Bm25Text => "BM25 full-text",
                    IndexType::Composite => "composite",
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
        recs.sort_by_key(|a| std::cmp::Reverse(a.priority));
        recs
    }

    /// 获取所有查询特征
    pub fn get_features(&self) -> Vec<&QueryFeature> {
        self.features.values().collect()
    }
}
