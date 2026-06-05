# PKS-DB 优化路线图

> **最新更新**: 2026-06-05 — 自研 Bitcask 存储引擎 v0.3.2 完成 + 性能基准测试。写入 6-12x 领先 emdb，读取 3x 落后（缺 zerocopy）。详见 [emdb.md §24](./emdb.md#24-实施进度2026-06-05-更新)

## 项目定位

PKS-DB 是全球首个原生支持 DSQP (Dynamic-Static Query Protocol) 的 AI Agent 嵌入式数据库。零 SQL、纯 Rust、C ABI 导出。

## 开发方法论

**每个功能模块开发前，必须完成三层研究：**

1. **成熟技术**：有没有现成的成熟方案/库？（emdb/sled/redb/SQLite 的已有能力）
2. **前沿技术**：2025-2026 最新的工程实践？（crate 生态、新架构模式）
3. **相关论文**：SIGMOD/VLDB/ICDE/arxiv 最新论文有什么新思路？

**基于研究结论设计方案，再动手实现。先研究再动手，站在巨人肩膀上，不要在旧泥潭里重造轮子。**

## 优化阶段

### P0 - 存储后端：自研 Bitcask 引擎 ✅ 已完成

**来源**: 基于 emdb 设计思想自研，非直接使用 emdb

emdb 采用 Bitcask 架构（mmap + append-only log + 64 分片 hash index），对比 redb：

| 操作 | emdb | redb | 提升 |
|---|---|---|---|
| 随机读 (8线程) | 511ms | 12838ms | **25x** |
| 随机读 (单线程) | 332ms | 2814ms | **8.5x** |
| 批量写入 | 2616ms | 6656ms | **2.5x** |
| 批量加载 | 3086ms | 68231ms | **22x** |
| 磁盘占用 | 498 MiB | 1.64 GiB | **3.4x 小** |

**已实现改进**：
- 真正 Group Commit（emdb 退化为 OnEachFlush）
- Region 分区（单 journal → 多 region 文件旋转）
- KV 分离（WiscKey，>=4KB 大 value 自动分离到 vLog）
- 字段索引（PostingList + AND/OR/NOT）
- Zone Map（key 级 + 字段级 min/max 剪枝）
- 紧凑记录格式（ns_id u16 + key_len u16，每条记录节省 4 字节）

### P1 - DSQP 协议优化 ✅ 已完成

**来源**: 2026-06-05 架构讨论，详见 [DSQP_V05_DESIGN.md](./DSQP_V05_DESIGN.md)

**核心变更**：
- **多表 filters**：表名→字段条件，跨表支持 `$or`/`$and`/`$not`
- **删除 joins 字段**：关系由 entity.relations 自动推导，引擎 BFS 找 JOIN 路径
- **统一 data/atomic_data**：合并为 data + 运算符（`$set`/`$inc`/`$unset`）
- **补齐过滤运算符**：`$and`/`$nin`/`$exists`/`$regex`
- **via 消歧**：多条关系路径时可选指定

**改动**: `protocol.rs`（结构变更）、`executor.rs`（新增查询计划生成器）、`entity.rs`（启用 relations）

### P2 - append-only write path 优化

**来源**: Bitcask 论文（Riak 存储引擎）

emdb 已内置 Bitcask 架构，额外优化点：
- WAL group commit（多线程共享 fsync，8x 写吞吐提升）
- Hint file 加速启动恢复
- TTL 支持（session 数据自动过期）

### P2 - 自适应范围过滤器（Aeris Filter）

**来源**: SIGMOD'26 - Aeris Filter: A Strongly and Monotonically Adaptive Range Filter
**作者**: Yuvaraj Chesetti, Navid Eslami, Huanchen Zhang 等（清华/Redpanda）

DSQP 的 `$gt/$lt/$gte/$lte` 范围过滤可使用自适应过滤器：
- 单调递增调整，不需要重建
- 适合 AI Agent 时序数据（observe 操作的传感器读数）

### P3 - 自适应索引（Learned Adaptive Indexing）

**来源**: arXiv:2508.03471 (2025.08)
**作者**: Suvam Kumar Das, Suprio Ray (University of New Brunswick)

核心思想：查询执行过程中顺便构建索引，结合 ML 预测未来查询负载。
- 不需要预先知道查询模式
- 查询越多，索引越完善
- 天然匹配 AI Agent 不均匀查询模式
- 实测：1.2x - 5.6x 查询性能提升

### P4 - CRDT 多副本支持

**来源**: ICLP'26 - A Datalog Framework for CRDTs (arXiv:2605.31569)

为 PKS-DB 分布式部署提供无冲突复制：
- 多 AI Agent 共享数据，最终一致性
- DSQP 的 data 字段天然支持 merge
- 声明式定义合并语义

### P5 - GPU 列存加速

**来源**: SIGMOD'26 - L3: GPU-Native Co-Designed Data Format
**作者**: 清华 Huanchen Zhang 组

DSQP 的 `fields` 字段投影天然适合列存：
- GPU 并行化列扫描
- 损失压缩（lossless lightweight compression）
- 适合分析型查询（AI Agent 批量统计）

## 长期方向

- **信创认证**: 纯 Rust，无 C 依赖，审查友好
- **国家标准**: DSQP 协议提交 GB/T
- **A2A/MCP 集成**: 作为 Agent 数据后端
- **存储引擎优化**: 已完成自研 Bitcask 引擎（v0.3.2），后续持续优化

## 版本路线图

| 版本 | 核心功能 | 论文支撑 |
|------|----------|----------|
| **v0.3** | emdb → 自研 Bitcask 引擎 + moka + 批量事务 ✅ | Bitcask WAL |
| **v0.3.1** | Region 分区 + 字段索引 + Zone Map + DSQP v0.5 ✅ | Iceberg Zone Map, ARCADE |
| **v0.3.2** | KV 分离（WiscKey）+ Group Commit ✅ | WiscKey FAST'16 |
| **v0.3.3** | 性能优化：zerocopy get + VLog mmap + inline cache ⭐ 当前 | — |
| **v0.4** | 向量存储 + 语义缓存 | Ribbon, HNSW |
| **v0.5** | 学习型索引（HIRE/SALI）+ 查询计划缓存 | HIRE SIGMOD'26 |
| **v0.6** | observe/subscribe + Saga 事务 + AI 算子沙箱 | ATCC, Aeris, Memento |
| **v0.7** | 工作流 + Agent Memory + 自适应缓存 | YantrikDB, SCION, S3-FIFO |
| **v0.8** | 语义缓存 + 数据治理 | TinyUFO |
| **v0.9** | SM4-GCM 信创加密 + 安全增强 | — |
| **v1.0** | DSQP 安全沙箱 + 完整 AI 原生 | — |

> **当前版本**: v0.3.3 — 性能优化阶段。写入 6-12x 领先 emdb，读取待优化。详见 [emdb.md §24](./emdb.md)
