# 术语表

| 术语 | 全称 | 说明 |
|:---|:---|:---|
| DSQP | Data System Query Protocol | PKS-DB 自研的结构化 JSON 查询协议 |
| HNSW | Hierarchical Navigable Small World | 高性能向量近似最近邻算法 |
| BM25 | Best Matching 25 | 经典全文检索评分算法 |
| RRF | Reciprocal Rank Fusion | 多路检索结果融合方法 |
| CRDT | Conflict-free Replicated Data Type | 无冲突复制数据类型 |
| TTL | Time To Live | 数据自动过期时间 |
| WAL | Write-Ahead Log | 预写式日志，保证崩溃恢复 |
| Zone Map | — | 列级 min/max 统计索引 |
| Bloom Filter | — | 概率型数据结构，判断元素是否可能存在 |
| Saga | — | 长事务编排模式（逐步补偿） |
| Pipeline | — | 多步骤工作流引擎 |
| SM4-GCM | SM4 Galois/Counter Mode | 国密对称加密算法 + GCM 认证模式 |
| LWW | Last Writer Wins | 最后写入胜出（CRDT 寄存器策略） |
| OR-Set | Observed-Remove Set | 可观察移除集合（CRDT 集合策略） |
| G-Counter | Grow-only Counter | 只增计数器（CRDT 计数器策略） |
| LAI | Learned Adaptive Index | 学习型自适应索引 |
| Bitcask | — | 日志结构 KV 存储引擎 |
