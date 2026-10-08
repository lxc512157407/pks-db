# HNSW 向量检索

Hierarchical Navigable Small World 图算法实现。

**源码**: `crates/pks-vector/src/storage/vector/hnsw/`

## 特性

- O(log N) 检索复杂度
- 支持高维向量（128/256/768/1024 维）
- 可配置 M 参数（邻居数）和 ef_construction（构建精度）
- 增量构建（支持边查边建）
