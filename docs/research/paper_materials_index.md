# PKS-DB 论文素材索引

> **目的**：为撰写学术论文提供一站式素材导航。每个主题标注素材位置、价值评级、可直接引用的内容，以及还缺什么。
>
> **更新日期**：2026-06-27

---

## 论文主题方向（3 条可行路线）

| 方向 | 核心贡献 | 素材完整度 | 推荐指数 |
|------|---------|-----------|---------|
| **A. 国密算法性能优化（密码学）** | gmsm 汇编逆向分析 + 纯 Rust 可移植优化路径 | ★★★★☆ | ⭐⭐⭐⭐ |
| **B. AI 原生嵌入式数据库架构（系统）** | 双引擎 + DSQP 协议 + 13 篇顶会论文工程实现 | ★★★★★ | ⭐⭐⭐⭐⭐ |
| **C. 混合检索引擎（向量+全文+图）** | HNSW + BM25 + DiskANN + RRF 融合 | ★★★★☆ | ⭐⭐⭐⭐ |

---

## 方向 A：国密算法性能优化

### A1. 核心素材清单

| 素材 | 文件 | 行数 | 价值 | 可直接引用内容 |
|------|------|------|------|--------------|
| **gmsm 汇编逆向分析** | [gmsm_go_asm_analysis.md](file:///f:/datachain/pks-db/docs/research/gmsm_go_asm_analysis.md) | 946 | ★★★★★ | 220 个汇编技巧清单（SM2×40 + SM9×48 + SM3×42 + SM4×56 + bigmod×34），每条有源码行号 |
| **性能对比实测** | [sm_perf_comparison.md](file:///f:/datachain/pks-db/docs/research/sm_perf_comparison.md) | ~300 | ★★★★★ | SM2 签名 567x、SM4 65x、SM9 7.5x、SM3 1.3x 的实测数据 + 根因分析 |
| **优化方案** | [plan21.md](file:///f:/datachain/pks-db/plans/plan21.md) | 776 | ★★★★☆ | R1-R9 优化路线图、2025-2026 顶论文献调研（含 arXiv 编号） |
| **SM9 优化方案** | [plan20.md](file:///f:/datachain/pks-db/plans/plan20.md) | — | ★★★★☆ | Montgomery CIOS、G2 预计算、Cyclotomic 平方 |
| **密码学战略** | [crypto-strategy-2026.md](file:///f:/datachain/pks-db/docs/crypto-strategy-2026.md) | — | ★★★★☆ | 信创合规 + openHiTLS/Tongsuo 选型 + PQC 路线图 |
| **Go benchmark 源码** | [sm_crypto_bench.go](file:///f:/datachain/pks-db/scripts/sm_crypto_bench.go) | — | ★★★☆☆ | 对照实验复现脚本 |
| **Rust benchmark 源码** | [sm_crypto_benchmark.rs](file:///f:/datachain/pks-db/src/bin/sm_crypto_benchmark.rs) | 481 | ★★★☆☆ | 对照实验复现脚本 |
| **Go 实测结果** | [sm_crypto_bench_go_result.txt](file:///f:/datachain/pks-db/scripts/sm_crypto_bench_go_result.txt) | 76 | ★★★★☆ | gmsm 基线数据 |
| **Rust 实测结果** | [sm_crypto_bench_result.txt](file:///f:/datachain/pks-db/sm_crypto_bench_result.txt) | 78 | ★★★★☆ | PKS-DB 基线数据 |

### A2. 论文可提炼的创新点

1. **纯 Rust 可移植国密实现的性能分析与优化** — 区别于 gmsm 的汇编路线，研究纯高级语言实现的性能天花板
2. **gmsm 汇编优化的系统性逆向与分类** — 220 个技巧的结构化清单本身是贡献
3. **SM9 vs SM2 优化差距的实证分析** — SM9 已优化到 7.5x，SM2 仍 567x，揭示"素数特化约简"的决定性作用

### A3. 还缺什么

- [ ] SM2 Solinas 约简 + Jacobian 优化后的对比数据（当前只有优化前）
- [ ] 与其他 Rust 国密库（如 `smcrypto`、`gmcrypto-simd`）的对比
- [ ] 不同 CPU 架构（x86/ARM/RISC-V）的可移植性验证数据

---

## 方向 B：AI 原生嵌入式数据库架构

### B1. 核心素材清单

| 素材 | 文件 | 价值 | 可直接引用内容 |
|------|------|------|--------------|
| **13 篇顶会论文实现详解** | [papers.md](file:///f:/datachain/pks-db/docs/deep-dive/papers.md) | ★★★★★ | HNSW/RRF/TurboQuant/GNN-RAG/HIRE/DiskANN/MemGPT/CRDT/GustANN 每篇有源码映射 |
| **双引擎路由器** | [multi_engine_enabled.md](file:///f:/datachain/pks-db/docs/deep-dive/multi_engine_enabled.md) | ★★★★☆ | HNSW + IVF-PQ + GPU 自动路由策略 |
| **DSQP 协议设计** | [DSQP_V05_DESIGN.md](file:///f:/datachain/pks-db/docs/deep-dive/DSQP_V05_DESIGN.md) | ★★★★☆ | MCP + DSQP + Entity Graph 三层架构 |
| **DSQP 协议评审** | [DSQP_PROTOCOL_REVIEW.md](file:///f:/datachain/pks-db/docs/deep-dive/DSQP_PROTOCOL_REVIEW.md) | ★★★☆☆ | 协议合规性分析 |
| **存储引擎设计** | [storage-engine.md](file:///f:/datachain/pks-db/docs/deep-dive/storage-engine.md) | ★★★★☆ | Bitcask + PAX 双引擎架构 |
| **市场定位** | [market-positioning.md](file:///f:/datachain/pks-db/docs/market-positioning.md) | ★★★☆☆ | 竞品对比 + 差异化定位（诚实化版本） |
| **竞品性能对比** | [performance_comparison.md](file:///f:/datachain/pks-db/docs/comparison/performance_comparison.md) | ★★★☆☆ | vs sqlite-vec/chromadb/lanceDB（向量搜索/插入） |
| **架构决策记录** | [architecture-decisions.md](file:///f:/datachain/pks-db/docs/deep-dive/architecture-decisions.md) | ★★★☆☆ | ADR 系列决策 |

### B2. 论文可提炼的创新点

1. **DSQP：AI 原生数据库查询协议** — MCP 描述 schema + DSQP 纯执行指令 + Entity Graph 自动推导 JOIN
2. **嵌入式数据库的多引擎路由** — 嵌入式场景下实现云端数据库才有的 HNSW/IVF-PQ/GPU 自动切换
3. **双存储引擎协同（Bitcask + PAX）** — OLTP 点查 + OLAP 列式扫描在同一嵌入式数据库共存
4. **13 篇顶会论文的统一工程实现** — 将分散的研究成果整合进一个一致性系统

### B3. 还缺什么

- [ ] DSQP 协议的形式化定义（语法 + 语义 + 完备性证明）
- [ ] 双引擎切换的阈值自动调优算法描述
- [ ] 与 SQLite + 向量扩展方案的架构对比图

---

## 方向 C：混合检索引擎

### C1. 核心素材清单

| 素材 | 文件 | 价值 | 可直接引用内容 |
|------|------|------|--------------|
| **HNSW 实现** | [docs/search/hnsw.md](file:///f:/datachain/pks-db/docs/search/hnsw.md) | ★★★★☆ | Heuristic neighbor selection、DABS 自适应束搜索 |
| **BM25 全文检索** | [docs/search/bm25.md](file:///f:/datachain/pks-db/docs/search/bm25.md) | ★★★★☆ | k1/b 参数调优、zone map 剪枝 |
| **混合检索** | [docs/search/hybrid.md](file:///f:/datachain/pks-db/docs/search/hybrid.md) | ★★★★☆ | RRF 融合、Aeris Filter 优化 |
| **DiskANN 磁盘索引** | [docs/search/diskann.md](file:///f:/datachain/pks-db/docs/search/diskann.md) | ★★★☆☆ | 十亿级磁盘 ANN |
| **TurboQuant 量化** | papers.md §3 | ★★★★☆ | 3-bit 数据无关量化（ICLR 2026） |
| **竞品向量性能** | [performance_comparison.md](file:///f:/datachain/pks-db/docs/comparison/performance_comparison.md) | ★★★★☆ | vs sqlite-vec/chromadb/lanceDB 实测 |
| **GPU 向量搜索** | [docs/operations/vector-search.md](file:///f:/datachain/pks-db/docs/operations/vector-search.md) | ★★★☆☆ | GustANN GPU+SSD 协同 |

### C2. 论文可提炼的创新点

1. **嵌入式数据库的混合检索统一框架** — 向量(HNSW) + 全文(BM25) + 图(GraphRAG) + 学习索引在同一引擎内融合
2. **Aeris Filter：PAX 列式存储的检索加速** — 利用 zone map 统计信息跳过不可能命中的数据块
3. **FAVOR + DABS：过滤感知的向量搜索** — 在 HNSW 图搜索中嵌入属性过滤

### C3. 还缺什么

- [ ] 混合检索 vs 纯向量检索的准确率/延迟 trade-off 曲线
- [ ] 不同数据分布下的检索质量对比（MS MARCO、SQuAD 等标准数据集）
- [ ] Aeris Filter 的剪枝率实测数据

---

## 通用素材（所有方向可用）

### 实验数据

| 数据集 | 文件 | 说明 |
|--------|------|------|
| Go 国密基准 | [sm_crypto_bench_go_result.txt](file:///f:/datachain/pks-db/scripts/sm_crypto_bench_go_result.txt) | gmsm v0.44.0 单次+批量 |
| Rust 国密基准 | [sm_crypto_bench_result.txt](file:///f:/datachain/pks-db/sm_crypto_bench_result.txt) | PKS-DB release build |
| 向量搜索基准 | [benchmark_vector_results.md](file:///f:/datachain/pks-db/docs/benchmarks/benchmark_vector_results.md) | 10万条 128维 |
| 综合基准 | [benchmark_results.md](file:///f:/datachain/pks-db/docs/benchmarks/benchmark_results.md) | CRUD + 向量 + 全文 |

### 文献调研

| 来源 | 位置 | 覆盖范围 |
|------|------|---------|
| 2025-2026 顶会论文 | [plan21.md §1](file:///f:/datachain/pks-db/plans/plan21.md) | SM2/SM3/SM4 优化（含 arXiv 编号） |
| 顶会论文实现映射 | [papers.md](file:///f:/datachain/pks-db/docs/deep-dive/papers.md) | 13 篇顶会论文（TPAMI/SIGMOD/ICLR/KDD 等） |
| 密码学学术对比 | [crypto-strategy-2026.md](file:///f:/datachain/pks-db/docs/crypto-strategy-2026.md) | openHiTLS/Tongsuo/GmSSL 选型分析 |

### 架构图素材

| 图 | 来源文件 | 可用于 |
|----|---------|--------|
| 双引擎路由架构 | [multi_engine_enabled.md](file:///f:/datachain/pks-db/docs/deep-dive/multi_engine_enabled.md) | 系统架构图 |
| DSQP 三层架构 | [DSQP_V05_DESIGN.md](file:///f:/datachain/pks-db/docs/deep-dive/DSQP_V05_DESIGN.md) | 协议交互图 |
| Bitcask+PAX 数据流 | [.trae/rules/project_rules.md](file:///f:/datachain/pks-db/.trae/rules/project_rules.md) | 存储引擎图 |
| SM2 乘法链路对比 | [sm_perf_comparison.md §2.3](file:///f:/datachain/pks-db/docs/research/sm_perf_comparison.md) | 性能根因图 |

---

## 快速开始写论文的检查清单

写论文前，确认以下素材已齐备：

- [ ] **选定方向**（A/B/C 之一）
- [ ] **读完对应方向的核心素材**（上表 ★★★★★ 的文件）
- [ ] **确定创新点**（2-3 个，从"可提炼的创新点"中选）
- [ ] **实验数据**（检查"还缺什么"清单是否补齐）
- [ ] **文献综述**（从 plan21/papers.md 提取相关工作）
- [ ] **源码引用**（papers.md 已提供源码位置映射）
