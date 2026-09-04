# Learned Adaptive Index

基于查询模式学习的自适应索引推荐引擎 + 分段线性学习索引加速。

**源码**:
- `crates/pks-learned-index/src/storage/learned_index.rs` — 查询模式学习 + 索引推荐
- `crates/pks-learned-index/src/storage/learned_index_pla/`（目录）— PLA/LIPP/HIRE/SRM 学习索引模型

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

## 学习索引增强（v0.6.1）

| 模型 | 论文 | 功能 | 接入位置 |
|------|------|------|---------|
| PiecewiseLinearIndex | DobLIX (VLDB 2025) + ALEX (SIGMOD 2020) | Greedy PLA 训练 + predict() 位置预测 | Bitcask SortedFieldIndex.find_range() |
| LippIndex | LIPP (SIGMOD 2021) | 精确映射消除 last-mile search | Bitcask SortedFieldIndex.find_exact() |
| HybridIndexRouter | HIRE (2025) | 自适应切换学习索引 vs 二分查找 | 可在 select 路由中引用 |
| TinyInferenceModel | SRM 蒸馏 (170 篇综述) | 纯矩阵推理 + 在线学习 | 可替代 softmax 分类器 |

### Bitcask 集成

- 封印时自动训练：`build_sorted_indexes()` → `train_learned_index()`
- 小数据集（<1000）：直接二分查找（L0）
- 大数据集（>=1000）：PLA 预测位置 → 局部搜索（比全量二分快）
- 精确查找：LIPP 精确映射 → 无需 last-mile search

## 论文

LAI (SIGMOD'25) + LITune (SIGMOD'25) + DobLIX (VLDB'25) + ALEX (SIGMOD'20) + LIPP (SIGMOD'21) + HIRE (2025)
