# 版本历史

PKS-DB 的版本演进历程。每个版本标注了核心变更和论文实现。

!!! info "版本说明"
    PKS-DB 遵循语义化版本（SemVer）。当前最新版本：**v0.8.1**。

    完整的提交级变更记录请查看 [Git 仓库](https://gitee.com/lxc.com/pks-db)。

---

## v0.8.1

:material-calendar: 2026-06-13 · **7 层论文实现补全 + 全模块接入**

### 核心变更

- **HNSW 质量饱和度早停**：新增 Patience in Proximity（ECIR 2025）质量饱和度早停机制，
  在搜索质量不再提升时提前终止探索，减少无效计算
- **RNG 遮挡剪枝**：引入 Revisiting PG Construction（VLDB 2025）RNG 遮挡检测 +
  双向连接优先剪枝，HNSW 构建加速 **5.6 倍**
- **DOT 参数动态选择**：新增 DOT（VLDB 2025）RFECV 参数重要性评估，
  先剪掉不重要参数再搜索，减少调参搜索空间
- **全模块接入**：所有 8 个论文模块全部接入数据库主数据流

### 论文实现（3 篇）

| 论文 | 会议 | 功能 |
|:---|:---|:---|
| Patience in Proximity | ECIR 2025 | HNSW 搜索质量饱和度早停 |
| Revisiting PG Construction | VLDB 2025 | RNG 遮挡检测 + 双向连接优先剪枝 |
| DOT | VLDB 2025 | RFECV 参数重要性评估 |

---

## v0.8.0

:material-calendar: 2026-06-13 · **10 篇顶会论文深度实现**

### 核心变更

- **索引层**：HIRE 混合学习索引（SIGMOD 2026）+ Self-Designing 自设计索引（SIGMOD 2026），
  学习索引 + 二分保底，尾延迟降低 **98%**
- **量化层**：TurboQuant 数据无关向量量化（ICLR 2026，Google）—— 3-bit 向量量化；
  HPC-ColPali 多向量文档压缩 + 剪枝
- **图检索层**：GNN-RAG 图神经检索（ACL 2025）+ D-RAG 可微检索（EMNLP 2025）+
  DIGRA 动态图索引（SIGMOD 2025）
- **GPU 层**：GustANN GPU + SSD 协同搜索调度（SIGMOD 2025，清华）
- **数据结构层**：Ensemble LBF 集成布隆过滤器（ICML 2025）
- **持续学习层**：Lethe 可塑性持续学习（KDD 2026）

### 论文实现（10 篇）

| 论文 | 会议 | 功能 |
|:---|:---|:---|
| HIRE | SIGMOD 2026 | 混合学习索引，尾延迟降 98% |
| Self-Designing | SIGMOD 2026 | 自动搜索最优索引结构 |
| TurboQuant | ICLR 2026 | 数据无关 3-bit 向量量化 |
| HPC-ColPali | KDD 2025 | 多向量文档压缩 + 剪枝 |
| GustANN | SIGMOD 2025 | GPU + SSD 协同搜索调度 |
| GNN-RAG | ACL 2025 | GNN 消息传递图检索 |
| D-RAG | EMNLP 2025 | Gumbel-Softmax 可微检索 |
| DIGRA | SIGMOD 2025 | 范围过滤动态图索引 |
| Ensemble LBF | ICML 2025 | 多 oracle 集成布隆过滤器 |
| Lethe | KDD 2026 | 可塑性感知持续学习 |

---

## v0.6.0

:material-calendar: 2026-06 · **GPU 加速 + 基准测试体系**

### 核心变更

- **GPU 加速引擎**：基于 Vulkan / Compute Shaders 实现 GPU 加速
    - GPU 向量距离计算（L2 / Cosine），相比 CPU 快 **5-10 倍**
    - GPU Top-K 排序
    - GPU 批量插入
    - GPU SM3 哈希加速
    - 自动阈值切换（数据量 > 1000 时启用 GPU）
- **计算着色器**：新增 7 个 compute shader 文件
    - `distance_l2.comp` / `distance_cosine.comp` — 向量距离
    - `topk.comp` — Top-K 排序
    - `batch_insert.comp` — 批量插入
    - `scan_filter.comp` — 扫描过滤
    - `sm3_hash.comp` — SM3 哈希
    - `sm2_scalar_mul.comp` / `sm9_scalar_mul.comp` — 国密标量乘
- **基准测试**：完成 HNSW / BM25 / 混合搜索的完整基准测试，
  输出多维度性能报告

### 性能亮点

| 场景 | CPU | GPU |
|:---|:---|:---|
| 向量 L2 距离（100K × 768dim） | 12ms | ~1-2ms |
| 向量 Cosine 距离（100K × 768dim） | 16ms | ~2-3ms |

---

## v0.5.0

:material-calendar: 2026-06 · **DSQP v1.5 协议 + PAX 列存引擎**

### 核心变更

- **DSQP v1.5 协议**：全面支持多表查询格式
    - `filters` / `fields` 支持多表嵌套格式：`{"users": {"age": {"$gt": 25}}}`
    - 完整过滤运算符：`$gt` `$gte` `$lt` `$lte` `$in` `$nin` `$contains` `$regex` `$or` `$and` `$not` `$exists`
    - 智能错误响应（含修正建议）
    - 游标分页（cursor）
    - 类型自动转换
    - `dry_run` 预校验模式
- **PAX 列存引擎**：新增列式存储后端
    - 列式 Block 编码 + Zone Map 统计
    - LZ4 压缩（压缩比可达 0.4%）
    - 增量检查点（Double Buffer）
    - WAL（Write-Ahead Log）
    - 百万级以上数据自动切换列存扫描
- **Entity Graph**：表关联关系图，自动推断 JOIN 路径

---

## v0.3.0

:material-calendar: 2026-06 · **自研 Bitcask 存储引擎**

### 核心变更

- **emdb → 自研 Bitcask 引擎**：基于 emdb 设计思想完全自研底层存储引擎，
  不再直接依赖 emdb
- **Region 分区架构**：多 Region 文件管理（旋转 / 封印 / 独立管理）
- **KV 分离（WiscKey）**：≥4KB 大 value 自动分离到独立 VLog segment
- **字段索引**：PostingList + AND / OR / NOT 集合查询
- **Zone Map**：key 级 + 字段级 min/max 统计剪枝
- **Group Commit**：真正的批量提交（区别于 emdb 的 OnEachFlush）
- **64 shard 无锁哈希索引**：seqlock 开放寻址

### 性能对比（vs emdb）

| 测试项 | PKS-DB | emdb | 倍率 |
|:---|:---|:---|:---|
| 小 value 插入 | 1,704K ops/s | 277K ops/s | **6.1x** |
| 1 万条连续插入 | 1,655K ops/s | 228K ops/s | **7.2x** |
| 批量插入 100 条 | 604 ops/s | 51 ops/s | **11.8x** |

---

## v0.1.0

:material-calendar: 2026-05 · **初始版本**

### 核心变更

- **基础 CRUD**：Insert / Select / Update / Delete / Upsert
- **DSQP 协议**：初始版本，结构化 JSON 查询接口
- **内存数据库**：`PksDb::open_memory()` 即用
- **C ABI 导出**：支持 Python / Go / C# 等语言通过 FFI 调用

---

## 版本总览

| 版本 | 日期 | 核心主题 |
|:---|:---|:---|
| **v0.8.1** | 2026-06-13 | 7 层论文实现补全（HNSW 早停 + RNG 剪枝 + DOT 调参） |
| **v0.8.0** | 2026-06-13 | 10 篇顶会论文深度实现（学习索引 + 向量量化 + 图检索 + GPU） |
| **v0.6.0** | 2026-06 | GPU 加速（Vulkan / Compute Shaders） |
| **v0.5.0** | 2026-06 | DSQP v1.5 多表协议 + PAX 列存引擎 |
| **v0.3.0** | 2026-06 | 自研 Bitcask 存储引擎（替代 emdb） |
| **v0.1.0** | 2026-05 | 初始版本（基础 CRUD + DSQP 协议） |

!!! tip "了解更多"
    - 技术架构演进：[架构设计](architecture.md)
    - 论文实现全景：[研究方向总览](research/overview.md)
    - 未来规划：[版本路线图](roadmap.md)
