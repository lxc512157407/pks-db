# 自适应缓存

基于查询模式追踪的智能缓存淘汰策略 + 语义近似缓存。

**源码**:
- `crates/pks-storage/src/adaptive_cache.rs` — LFU/LRU/Adaptive 淘汰策略
- `crates/pks-approx/src/approx_query_cache/`（目录）— TTL 缓存 + 语义近似匹配

## 策略

| 场景 | 策略 | 说明 |
|:---|:---|:---|
| 高命中率 (>70%) | LFU | 高频访问保留 |
| 低命中率 (<30%) | LRU | 长尾访问模式 |
| 混合模式 | Adaptive | 自动切换 |

## 语义近似缓存（v0.6.1）

基于 UQE (NeurIPS 2024) 语义近似思想：

- 精确指纹匹配失败时，自动进行语义相似度匹配
- `filters_to_features()` — 将查询 filter 映射为特征向量
- `cosine_similarity()` — 余弦相似度计算
- `semantic_lookup()` — 阈值 0.85 的语义匹配
- 两级匹配策略：先精确 → 再语义近似

## 论文

LITune (SIGMOD'25) — 学习型索引调优
UQE (NeurIPS 2024) — 语义近似查询匹配
Proximity (EuroMLSys 2025) — 语义缓存 RAG
