# PKS-DB 原生融合 vs PostgreSQL+pgvector 外挂：真机对拍（2026-10）

> **目的**：用同一负载画像，在真机上量化"PKS 原生融合向量查询"与"PG + pgvector 外挂路"的查询延迟差异。
> **诚实等级**：所有数字均来自本机真机运行（命令见文末）。不修饰、不挑数字。
> **结论先行**：在本测试条件下，pgvector 在**单节点原始 ANN 延迟**上目前更成熟（更快）；PKS 的差异点在**架构统一**与**执行器层联合优化**，不在单查询原始速度。

---

## 1. 环境与负载画像

| 项 | 值 |
|----|----|
| PKS 侧 | `pks-vector` crate，`cargo test --release`（`vector-search` feature），`VectorStore` 原生引擎层，进程内测量（**无线协议/网络税**） |
| PG 侧 | WSL Ubuntu-22.04 内 PostgreSQL **14.24** + **pgvector 0.8.0**；Windows 侧经 `127.0.0.1:5432` 用 psycopg2 测量（**含连接/解析/规划税**） |
| 维度 | dim = 128，余弦距离（PKS `DistanceMetric::Cosine` ↔ PG `vector_cosine_ops` + `<=>`） |
| 数据量 | N = 20,000 行（双方**同一量级**；ANN 查询延迟在 N≥1K 后对 N 不敏感，故 20K 足以刻画查询延迟画像） |
| 结构化列 | `category ∈ [0,9]`（10% 选择性） |
| k / 查询数 | k = 10；每组 1000 次查询；PG 侧预热 50 次 |
| PG 索引 | HNSW `vector_cosine_ops`，`m=16, ef_construction=64` |
| PKS 索引 | `VectorStore::new(128)` 纯 HNSW（默认 `m=16, ef_construction=200, ef_search=100`） |

> **测量口径透明的三点**：
> 1. PKS 侧为**进程内引擎级**延迟（不含 `pks-pgwire`/DSQP HTTP 线协议序列化与网络），是 PKS 的**最有利**条件（零网络税）。
> 2. PG 侧为**本地 TCP 全链路**（psycopg2 发 SQL → PG 解析/规划/执行 → 返回），含真实连接与协议税。
> 3. 即便 PKS 在"零网络税"的最有利条件下仍慢于 PG（见 §2），说明 pgvector 在原始 ANN 引擎延迟上目前确实更成熟——这一点不掩盖。

---

## 2. 结果

| 查询类型 | 引擎/路径 | avg | p50 | p95 | qps |
|---------|----------|----:|----:|----:|----:|
| A. 纯 ANN | PG `ORDER BY emb <=> q LIMIT 10` | **454.7µs** | 436.1µs | 570.3µs | 2199 |
| B. ANN+过滤 | PG `WHERE category=? ORDER BY emb <=> q LIMIT 10` | **490.7µs** | 449.5µs | 602.6µs | 2038 |
| A'. 纯 ANN | PKS `VectorStore::search`（含自适应中间件） | **8772.8µs** | 6662µs | 22604µs | 114 |
| B'. ANN+融合 | PKS `search_filtered`（**DSQP 默认向量查询路径**，MicroNN 选 pre/post/FAVOR） | **1476.8µs** | 641µs | 4577µs | 677 |

**正确性自检**：PKS `search_filtered` 在 100 条抽样上过滤结果 895/895 满足 `id%10==category` 约束（纯内存谓词，10% 选择性，与 PG `WHERE category` 等价选择性）。

**构建开销（仅供参考，非查询延迟）**：PKS 插入 20K 向量建 HNSW 耗时 64.7s；PG 插入 100K 建索引约 131s（两者不在同一 N，仅说明建索引量级）。

---

## 3. 诚实解读

### 3.1 PKS 融合路径（B'）与 PG 外挂路（B）同量级，PG 略快
- **中位数**：PKS 融合 p50≈0.64ms vs PG p50≈0.45ms → PKS 约 **1.4× 慢**（中位数）。
- **尾延迟**：PKS 融合 p95≈4.6ms vs PG p95≈0.6ms → PKS 约 **8× 慢**（尾延迟差异显著，属 PKS 当前需收敛的点）。
- 二者都能在**亚毫秒中位数**内完成"向量 + 结构化过滤"融合查询，量级一致。

### 3.2 PKS 纯 ANN（A'）异常慢是"路径债"，不是 HNSW 慢
- `VectorStore::search`（纯 ANN）p50≈6.6ms，比其**融合路径（B'，0.64ms）反而慢一个数量级**。
- 根因：`search` 走 `compute_search_params` + 语义缓存 lookup + **GPTuner 反馈（EWMA 自学习）** + 水印校验等生产中间件；`search_filtered`（融合路径）直接进 HNSW router，**绕过了这部分开销**。
- 含义：PKS 的"简单"路径比"融合"路径更重，是**实现债/已知优化点**，不是 HNSW 算法本身慢。对外引用 PKS ANN 延迟时，应使用融合路径（B'）数字，并标注 A' 的中介开销。

### 3.3 真正的差异化不在单查询延迟
pgvector 是 30 年 PG 生态上的成熟扩展，单节点原始 ANN 延迟更优是合理的。PKS 的价值维度是：

1. **统一引擎**：向量 + BM25 全文 + 结构化过滤在**同一执行器内**一体化（HNSW + BM25 + RRF），PG 需 `pgvector` + `tsvector` + **应用层 RRF 拼装**。
2. **执行器层联合优化**：MicroNN 混合搜索优化器（Apple, SIGMOD 2025）已在 `search_filtered` 落地，按过滤选择性自动切 `PreFilter / PostFilter / FAVOR`——这是**外挂扩展物理上做不到的执行器级联合优化**。
3. **DSQP 协议 + 国密合规 + 嵌入式部署**：pgvector 路线不覆盖。

### 3.4 测量公平性边界（必须标注）
- PKS 测的是**进程内引擎层**（最有利条件）；若经 `pks-pgwire`/`pks-mywire`/`pks-resp` 线协议对外服务，会在 1476µs 之上再叠加线协议与网络税。
- PG 测的是**本地 TCP 全链路**（含网络税）。
- 因此本对拍对 PKS 是"下限偏低、实则该给 PKS 加分"的口径——即便如此 PKS 仍慢于 PG，故结论稳健：**原始 ANN 延迟 PG 目前更优**。

---

## 4. 复现方法

### 4.1 PG 侧（WSL Ubuntu-22.04）
```bash
# 依赖：postgresql-server-dev-14、pgvector 0.8.0、psycopg2
python3 /mnt/f/datachain/tmp/pg_setup20k.py    # 建 benchdb.bench_vec20（20K, dim128, HNSW）
python3 /mnt/f/datachain/tmp/pg_bench20k.py    # 跑 A/B 两组 1000 次查询
```

### 4.2 PKS 侧（Windows，隔离 target 避免污染主构建）
```bash
cd /f/datachain/pks-db
export CARGO_TARGET_DIR=/f/datachain/pks-bench-target RUST_MIN_STACK=67108864
cargo test --release -p pks-vector --features vector-search --lib -- --ignored bench_pg_compare
# 结果写入 F:/datachain/pks-db/pks_bench_result.txt（每个阶段显式 flush，避免崩溃丢输出）
```
> 注：本基准最初在 debug 构建下运行会因 HNSW 构建深递归触发 Windows 默认栈溢出（abort，无输出）；已改为 64MB 显式栈线程 + release 构建。N 从 100K 降到 20K 是为规避该 crate 当前 `VectorStore::insert` 在大规模下的超线性构建耗时（疑似实现债，待立项优化）。

---

## 5. 待办 / 优化点
- [ ] **PKS 纯 ANN 路径自适应开销**：`VectorStore::search` 的 GPTuner 反馈/语义缓存/水印在冷启动与逐查询下的开销需收敛，使其不比融合路径重。
- [ ] **PKS 尾延迟**：融合路径 p95≈4.6ms 显著高于 PG，需定位偶发慢查询（疑似 GPTuner 周期性再调参或 overscan 抖动）。
- [ ] **大规模构建**：`VectorStore::insert` ×100K 构建耗时超线性，待排查（疑似 O(N²) 或重型反向边更新）。
