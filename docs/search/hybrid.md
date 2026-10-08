# 混合检索 (RRF)

BM25 文本 + HNSW 向量 → RRF 融合。

**源码**: `crates/pks-executor/src/dispatch/` (execute_hybrid_search)

## 算法

Reciprocal Rank Fusion (RRF):

```
score(d) = Σ 1 / (k + rank_i(d))
```

其中 k = 60（默认值），rank_i 是文档 d 在第 i 路检索中的排名。

## 论文

Cormack, G.V., Clarke, C.L.A., & Buettcher, S. (2009). Reciprocal rank fusion outperforms condorcet and individual rank learning methods. SIGIR'09.
