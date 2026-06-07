# Learned Adaptive Index

基于查询模式学习的自适应索引推荐引擎。

**源码**: `src/storage/learned_index.rs`

## 工作流程

1. 学习查询模式（哪些字段被频繁过滤）
2. 分析选择性（精确度估计）
3. 推荐最优索引类型

## 推荐策略

| 查询类型 | 选择性 | 推荐索引 |
|:---|:---|:---|
| PointLookup | <10% | FieldIndex |
| PointLookup | >10% | BloomFilter |
| RangeScan | — | ZoneMap |
| VectorSearch | — | HnswVector |
| TextSearch | — | Bm25Text |

## 论文

LAI (SIGMOD'25) + LITune (SIGMOD'25)
