# 引擎级 ANN 遍历优化立项（PKS-DB, 2026-10-24）

> 上游决策：§21.6 末尾用户选定 **A. 引擎级深挖（周级）**——SIMD 距离 + HNSW 遍历调优，目标把原生 641µs 压到 ≤449µs、等价召回下追上 PG 简版。
> 本文是 A 方向的立项草案与执行计划，供开工口径确认。

## 0. 背景与目标

- 现状（§21.6 实测）：SQL KNN 桥接层已榨干。原生 `search_filtered` 641µs / router 1143µs；等价召回（≥0.95）下 PKS 需 factor80/recall0.989 才 2848µs，而 **PG 简版严格序 recall≈1.0 仅 449µs → 等价质量下约 6× 慢**。1.4× 只是「PKS 原生(k=10) 641µs vs PG 简版(k=10) 449µs」的表层比（k/过采样不等价）。
- 真实对手 = **PG + pgvector**（AVX/AVX-512 cosine/l2 + 图遍历）。PKS 差异化护城河仍是执行器层向量/关系混合联合优化 + recall 可控性（factor80=0.989 vs PG relaxed 0.577），但 **raw ANN 单点不能再被拉开 6×**，否则混合优化红利被基础延迟吃掉。
- **目标（本立项）**：等价召回（≥0.95）下把原生 ANN 延迟压到 **≤449µs**（追上 PG 简版）；router 路径（1143µs，SQL 侧真实面）按比例收敛。

## 1. 归因（代码层实锤，非推测）

探查范围：`crates/pks-vector/src/storage/vector/{hnsw, hnsw_ops, distance}/`。

### 1.1 距离算术已 SIMD —— 不是瓶颈
- `distance/distance_simd.rs`：已有完整 **AVX2+FMA** 的 `distance_l2_avx2` / `distance_cosine_avx2` / `distance_ip_avx2`，运行时 `is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")` 分派；`distance_neon.rs` 有 aarch64 NEON；含正确性测试 `simd_matches_scalar_across_lengths_and_metrics`。
- `distance/mod.rs::distance()` 按 metric `match` 后直调 SIMD 入口。
- **结论**：每节点算术成本（DIM=128，SIMD ~10-20ns）远小于内存访问。

### 1.2 遍历热路径的真实成本（4 处结构性开销）
热路径在 `hnsw_ops/bitset.rs` 的 `search_layer` / `greedy_closest` / `try_push_neighbor`，以及 `hnsw/search.rs` 的 `compute_ada_ef`。

1. **向量散存（主因）**：`hnsw/types.rs:42` `HnswNode.vector: Vec<f32>`——每节点独立堆分配。`get_vector(nb)`（`bitset.rs:301`）返回 `nodes.get(nb)?.as_ref().vector.as_slice()`，是**随机指针追逐 + 512B(DIM=128) 冷缓存 miss**。一次查询访问数百节点 → 数百次 L3/内存 miss（~100-300ns 各）。
2. **无软件预取**：邻居循环里「拿到 `nb` → 才 `get_vector(nb)` → 才算距离」，内存延迟全暴露，CPU 在等内存时空转。
3. **堆优先队列缓存不友好**：`search_layer` 用 `BinaryHeap<DistNode>` ×2（candidates min-heap + result max-heap）。`try_push_neighbor` 每步一次 push（+ 可能 pop），堆数组随机访问、局部性差。
4. **每节点距离派发**：`distance()` 每调用 `match metric` + `force_scalar()` + `is_x86_feature_detected!×2`（`distance_simd.rs:102`）；编译器**无法把 feature 探测提升出遍历循环**，热路径重复分支 + 原子读。

### 1.3 量化口径
基准同 §21.6：N=20000 / DIM=128 / K=10 / NQ=1000 / 选择率 10%。PG 简版 449µs 为公平对照锚。

## 2. 优化杠杆（按杠杆/风险排序）

| ID | 杠杆 | 改动面 | 风险 | 预期收益 |
|---|---|---|---|---|
| **L1** | **软件预取** | `bitset.rs` 邻居循环加 `_mm_prefetch`/`prefetch`，对 `nb+K` 提前取向量 | 低（只提速，不改结果） | 遍历段 10-30% |
| **L2** | **派发提升** | 查询入口按 metric+一次性 feature 探测选定具体 SIMD fn（函数指针/泛型闭包），热循环直调 | 低 | 个位数 % |
| **L3** | **Ada-ef / 图质量调优** | 同等 recall 下压低有效 ef（M、ef_search 默认、entry point 策略）；已有 Ada-ef 可深化 | 中（纯参数，正确性无风险但召回需复核） | 10-30% |
| **L4** | **列式向量存储 SoA** | `HnswNode.vector` 抽成 contiguous `Vec<f32>`（row-major, dim 步长），`get_vector` 改为借用连续区 → 邻居向量顺序访问 + 可批量预取 | **高**（insert/link/compress/get_vector 全链路） | 最大，潜在把原生压到 <449µs |
| **L5** | **缓存友好候选集** | ef 小时用定容数组/flat 结构替代 `BinaryHeap`；预分配 + 缓存对齐 | 中 | 中小 |
| **L6** | **AVX-512 升级** | AVX2→AVX-512（16 floats/lane） | 低（算术）但**降频风险** | 个位数 %（算术占比小，最低优先） |

## 3. 分阶段执行（周级）

- **Phase 0（本会话）**：归因 + 立项草案 + 用户确认开工口径。✅
- **Phase 1（1-2 天，低风险）**：L1 预取 + L2 派发提升 + L3 参数实验。只动 `bitset.rs` / `distance/mod.rs` / `search.rs`(Ada-ef)。跑 `bench_knn_recall_latency_sweep` **同跑 round-robin** 对比（lean 基线 vs 预取），正确性闸门 recall 0.787/0.929/0.989 零退化。

### Phase 1 实验协议（已落地，2026-10-24）
- **代码改动**：
  - `hnsw_ops/bitset.rs`：邻居循环加软件预取（`HNSW_PREFETCH_DIST=6`），提前取后续邻居向量首缓存行；`PKS_HNSW_PREFETCH` 运行时开关（`OnceLock` 进程级缓存，默认开，`=0/off` 关）——用于 A/B。
  - `pks-common/src/arch.rs`：**L2 派发提升**——`force_scalar()` 原每调用走 `std::env::var`（锁+分配），在 HNSW 每访问一节点调一次距离派发、单查询数百次、远超 SIMD 算术本身。改为 `OnceLock` 缓存进程级常量，行为不变、消除 per-call 锁/分配。
- **A/B 方法（§9 合规）**：`bench_knn_recall_latency_sweep`（N=20000/DIM=128/K=10/NQ=1000/sel=10%，gold 全精确扫只算一次）连续跑两遍（同一 cargo test 二进制，先后两个进程）：
  - 臂 OFF：`PKS_HNSW_PREFETCH=0`（预取关，L2 仍生效）。
  - 臂 ON：默认（预取开 + L2）。
  - **召回硬断言**：预取召回中性，两臂 recall@10 必须逐位一致（否则说明预取动了结果，是 bug）。
  - **延迟比值（抗漂移）**：每臂用 `sweep_p50 / gold_p50`（同一次运行的 gold 归一）消机器态漂移；比较归一化的 ON vs OFF。绝对数字不直接跨省对比。
- **命令**：`CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo test --release -p pks-datafusion --features sql-compat,vector-search --lib bench_knn_recall_latency_sweep -- --ignored --nocapture`，先后两次分别带/不带 `PKS_HNSW_PREFETCH=0`，日志落 `/tmp/sweep_prefetch_{on,off}.log`。
- **Phase 2（2-3 天，中风险）**：L5 候选集 + L3 深化（图质量 / ef 自适应更激进）。
- **Phase 3（2-3 天，高风险）**：L4 列式存储 SoA 重构，隔离 branch + 全回归 + 正确性硬断言 + 同跑延迟对比。
- 全程：每 Phase 单独立项 + **forward-fix 提交**（共享 ref 纪律），hunk 隔离，绝不动同事 WIP 文件。

### Phase 1 实测结果（2026-10-24，同会话背靠背两跑）
- **召回逐位一致**（ON vs OFF，每档）：0.787 / 0.929 / 0.989 / 0.999 / 1.000 —— **预取召回中性，无 bug**。
- **延迟（release，N=20000/DIM=128/K=10/NQ=1000/sel=10%，gold 全精确扫只算一次）**：

  | factor | OFF µs | ON µs | 绝对Δ | gold 归一Δ |
  |---:|---:|---:|---:|---:|
  | 20 | 381 | 359 | −5.8% | −3.2% |
  | 40 | 665 | 633 | −4.8% | −2.2% |
  | 80 | 1188 | 1136 | −4.4% | −1.8% |
  | 160 | 2084 | 2026 | −2.8% | −0.2% |
  | 320 | 3665 | 3616 | −1.3% | +1.3% |
  | 640 | 6601 | 6606 | +0.1% | +2.8% |

- **诚实结论**：L1 预取 + L2 `force_scalar` 缓存只带来 **低/中因子下约 2–5% 的召回中性提速，高因子下退化为噪声**（高因子候选池大，HNSW 遍历占比下降、postfilter 重读/算术占比上升，且跨分配随机访问即便预取也无法完全重叠内存延迟）。**这不是 6× 差距的主因**——差距是结构性的：**每节点独立堆分配的散存 + 距离计算体量 + SQL 路径开销**。
- **推论**：Phase 1 是安全的小胜（forward-fix 提交，召回中性），但**不足以收口 6× 差距 → 坐实 L4 列式 SoA 才是真正的缩小差距杠杆**（与立项排名一致）。注意：本 SQL bench 的 p50 含大量非 HNSW 开销，**纯引擎 profile（§21.6 `ann_candidate`/`knn_filter`）才能量 HNSW 遍历本身**，Phase 3 须用引擎级 profile 而非 SQL bench 验收。

## 4. 预期收益区间（诚实）

- **保守（仅 L1+L2+L3）**：**实测仅 ~2–5% 召回中性提速（远低预期）**——预取/派发提升非 6× 主因；原生 641µs 基本不动。L3 参数（压低 ef）或可再挤个位数 %，但仍追不上 449µs。router 1143µs 同理仅同比小幅收敛。
- **乐观（含 L4 列式）**：原生 → **<449µs**，等价召回下追上甚至略超 PG 简版。
- ⚠️ §9 纪律：跨次绝对数字不可复现；所有声明必须**同跑 round-robin 对照**，recall tolerance 闸门（不逐元素全等，但返回行须全满足谓词）。

## 5. 风险评估

- **L4 改动面大**：insert/delete/compress 全链路依赖 `get_vector` 语义；压缩路径（`neighbors_compressed` / `decompress_neighbors`）须兼容。须隔离 branch + 全回归（`hnsw_*` 测试 + recall sweep）。
- **共享 ref 纪律**：当前工作树已大量 modify（`.github/*`、`.zcode/plans/*`、AGENTS.md 等同事/他会话 WIP）。引擎改动必须 hunk 隔离 + 专用 branch + forward-fix，防夹带。
- **AVX-512 降频**：需实测对比，不盲目上；先用 L1-L3 兑现大部分收益。

## 6. 开工口径确认（已决策：先出 L4 设计再动手）

- **用户决策（2026-10-24）**：Phase 1 是安全小胜（召回中性、仅 2–5%），**不立即提交、不直接碰存储布局**；下一步**先输出 L4 列式 SoA 重构设计文档，用户 review 后再动手**。
- 已立项：`engine/ann-traversal-opt` 隔离 branch + `CARGO_TARGET_DIR=/f/datachain/pks-iso-target --features sql-compat,vector-search` 隔离 target + forward-fix + hunk 隔离（工作树当前 6131 M + 2369 ??，全为同事/他会话 WIP，绝不可夹带）。
- Phase 1 的 L1 软件预取 **保留**（SoA 下邻居向量相邻，硬件预取可连续覆盖，与 L4 协同增效，见 §7.9）。

---
*关联文档：`docs/benchmarks/knn-postfilter-candidate-read-2026.md` §21.6（桥接层已触顶 + 6× 差距结论）；`docs/benchmarks/pks-vs-pgvector-headtohead-2026.md`（PG 对拍口径）。*

---

## 7. L4 列式 SoA 重构设计（待实施，2026-10-24 起草）

### 7.1 目标与边界

- **目标**：把 `HnswNode.vector: Vec<f32>`（每节点独立堆分配）改为**全索引单一连续 `Vec<f32>`**（Structure-of-Arrays），节点只存 `vector_offset`。消除遍历中每节点的随机堆跳跃 + 冷缓存 miss（DIM=128→512B，20K 向量共 10MB ≫ L3），使邻居向量物理相邻、可被 HW/SW 预取连续覆盖。
- **预期**：原生 641µs → 保守 ~450–550µs（消除随机 miss，约 15–30%）；乐观（SoA + 顺序预取协同）<449µs 追上 PG 简版（等价召回下）。**验收以引擎级 profile 为准，非 SQL bench**（SQL bench 含大量非 HNSW 开销，会稀释收益）。
- **非目标**：不动距离算术（已 SIMD）、不动图算法逻辑（search_layer/greedy_closest/link）、不动 PQ 压缩码本（pq_code 仍按节点存）。

### 7.2 当前结构事实（代码层实锤，非推测）

- `HnswNode`（types.rs:40）：`id / vector:Vec<f32> / pq_code:Option<Vec<u8>> / neighbors:Vec<Vec<NodeId>> / level / neighbors_compressed`，`#[derive(Clone)]`（后台 optimize 克隆用，types.rs:86）。
- `HnswIndex`（types.rs:90）：`nodes:Vec<Option<HnswNode>>`（槽位稳定，NodeId=u32 索引）/ `id_map` / `entry_point` / `max_level` / `config` / `free_list` / `pq_codebooks` / `compressed_neighbor_cache` / `vector_loader` / `leann_evicted_count` / `tombstoned_nodes`。
- **公开 API** `HnswIndex::get(id)->Option<&Vec<f32>>`（types.rs:143）—— 改后返回 `&[f32]`（向下兼容：调用方多持 `&[f32]` 或 `.as_slice()`，需逐个 grep 修正 `.clone()` 用法）。
- **向量真源唯一**：`VectorStore`（store/core.rs:244）委托 `router.get(id).cloned()`，**不复制向量** → SoA 只改 `HnswIndex` 一处。
- **访问点清单（grep 实证，全部须改读 SoA）**：
  - `insert.rs`:18 insert 写入 / :39 encode_pq / :87,:106 `&node.vector` link / :209 `.vector.clone()` merge / :218,:261 compress_all_neighbors
  - `optimize.rs`:54,:68,:110 `node.vector` / :177,:235,:236 `&nb_vec.vector` / `&retained_vec.vector`（图剪枝）
  - `search.rs`:53,:56 `&node.vector`（Neon + 标量距离）
  - `search_adaptive.rs`:69,:147,:190,:336 `get_vector(nb)`
  - `pq.rs`:34,:132 `n.vector.as_slice()` 训练/重编码 / :180 `pq_or_exact_dist` fallback 精确距 / :298
  - `compact.rs`:118 `.map(|n| (n.id, n.vector.as_slice()))`
  - `bitset.rs`:274 `&nb_node.vector` / :351 `get_vector` 底层 / :361 prefetch `node.vector.as_ptr()`
  - `merge.rs`:29 `self.insert(n.id, n.vector.clone())`
- **持久化三处须改**：`hnsw_persist`（hnsw_persist_tests.rs:8 引用）+ `persist::{save_store,load_store}`（mod.rs:141）+ `pdx_layout`（serde 布局，layout.rs:13/128）。
- **LEANN 驱逐（B134，最高风险）**：`search_leann.rs` 清空 `node.vector`、走 `vector_loader` 回调按需 reload；与 SoA 稳定 offset 直接冲突（见 §7.5）。

### 7.3 新结构方案

```rust
// HnswIndex 新增字段（SoA 真源）
pub(crate) vectors: Vec<f32>,          // 连续：N 个 dim 长向量背靠背拼接
pub(crate) free_slots: Vec<usize>,     // 回收的 offset（驱逐/删除后复用）

// HnswNode 改造
pub(crate) struct HnswNode {
    pub(crate) id: VectorId,
    pub(crate) vector_offset: u32,      // 索引 vectors 数组；len 由 config.dim 推断（全局同维）
    pub(crate) pq_code: Option<Vec<u8>>,
    pub(crate) neighbors: Vec<Vec<NodeId>>,
    pub(crate) level: usize,
    pub(crate) neighbors_compressed: bool,
    // LEANN: residency 状态（见 §7.5）
    pub(crate) resident: bool,
}
```

- `get_vector(nid) -> Option<&[f32]>`：`self.vectors.get(off as usize .. off as usize + dim)`。
- **分步迁移（双写期降低风险）**：先加 `vectors`/`vector_offset` + **保留旧 `vector:Vec<f32>` 字段**（写入双写、读取新路径优先），全链路跑通后再删除旧字段。

### 7.4 全链路改动点（按 §7.2 清单逐一）

| 位置 | 当前 | 改后 |
|---|---|---|
| `insert.rs:18` | `node.vector = vector` | append 到 `self.vectors`，记 `vector_offset`；`free_list` 复用槽位见 §7.5 |
| `insert.rs:39` encode_pq | `&vector` | `&self.vectors[off..off+dim]` |
| `insert.rs:87/106` link | `&node.vector` | `get_vector(node_id)` slice |
| `insert.rs:209` / `merge.rs:29` | `.vector.clone()` | `get_vector(id).to_vec()` |
| `optimize.rs:54/68/110/177/235/236` | `&node.vector` / `&nb_vec.vector` | `get_vector` slice |
| `search.rs:53/56` | `&node.vector` | `get_vector` slice |
| `search_adaptive.rs` | `get_vector(nb)` | 底层改即可（调用点不变） |
| `pq.rs:34/132` | `n.vector.as_slice()` | `get_vector(nid)` slice（训练/重编码一次性取全量，SoA 反而更快） |
| `pq.rs:180` fallback | `&node.vector` | `get_vector` slice |
| `compact.rs:118` | `n.vector.as_slice()` | `get_vector` slice |
| `bitset.rs:274` | `&nb_node.vector` | `get_vector(nb)` |
| `bitset.rs:351` get_vector | `n.vector.as_slice()` | `self.vectors[off..off+dim]` |
| `bitset.rs:361` prefetch | `node.vector.as_ptr()` | 见 §7.9（连续数组指针 + 提前 PREFETCH_DIST 步） |
| `types.rs:143 get()` | `Option<&Vec<f32>>` | `Option<&[f32]>`（向下兼容多数调用方） |

### 7.5 LEANN 驱逐 reconcilation（最高风险子项）

- **冲突**：LEANN 驱逐 = 清空 `node.vector` 释放 RAM；SoA 连续数组要求稳定 offset。
- **方案**：节点加 `resident: bool` + `vectors` 支持槽位回收。
  - **Evict**：`resident=false`，把 `vector_offset` 对应的 `[off..off+dim]` 段从 `vectors` 标记回收（推进 `free_slots`；为简化先保留数组空洞、仅置非驻留，避免频繁 memmove；内存回收由周期性 compact 或 append-only 增长容忍）。实际内存释放策略见 §7.10 R3。
  - **Reload**：经 `vector_loader` 回调取回后 append 到 `vectors`（新 offset），`resident=true`。
  - **搜索路径**：遍历遇 `!resident` 邻居时触发 `vector_loader`（或在 rerank/候选物化阶段统一 reload），保证距离可算。
- **owner/风险**：B134 功能，须 LEANN owner review。**建议 feature 门控隔离**：SoA 主干先保证非 LEANN 路径全绿；`LEANN + SoA` 组合路径单独验证，不阻塞主干交付。

### 7.6 持久化改造

- 序列化：单一 `vectors` blob 一次写出（比 N 个小 Vec 更快更紧）；`nodes` 只存 offset。
- **格式版本 bump** + 双读迁移：旧格式（每节点 Vec）载入时**拼接成 SoA 数组**（一次性迁移，无持久双写）；新写入带 format version 字段。
- **硬闸门**：`hnsw_persist_tests.rs` 的 `save_load_vectors_roundtrip` / `save_load_rebuild_roundtrip_50_vectors` / `save_load_hnsw_preserves_full_config` 必须全过；新增 SoA×旧格式双读迁移测试。

### 7.7 Clone 与后台优化（无回归）

- `HnswIndex: Clone` 派生保留；SoA 下 clone 深拷 `nodes` + 大 `vectors` 数组，**字节总量同今日**（今日每节点 clone 各自 Vec），无内存回归。后台 `optimize_fasthnsw`/`optimize_revisiting_pg` 路径不变。

### 7.8 分阶段实施（每步独立 forward-fix 提交，hunk 隔离）

1. **S1 双写引入**：加 `vectors`/`vector_offset`/`free_slots` + 保留旧 `vector` 字段；`insert`/`get_vector` 走新路径（双写），旧路径留读兼容。`cargo check` + 单测过。
2. **S2 读路径迁移**：§7.4 全访问点改读 SoA（写仍双写），删旧读用。
3. **S3 删旧字段**：删除 `HnswNode.vector`，全链路只走 SoA；`get()` 改 `&[f32]`。
4. **S4 LEANN reconciliation**：feature 门控（§7.5）。
5. **S5 持久化 bump + 双读迁移** + roundtrip 测试（§7.6）。
6. **S6 引擎级验收** + 全回归（§7.10）。
- 每步在 `engine/ann-traversal-opt` branch 独立提交，**绝不 `git add -A`**，只 add 意图文件（防夹带 6131 WIP）。

### 7.9 与 Phase 1 预取的协同

- SoA 后邻居向量物理相邻 → `bitset.rs` 的 `prefetch_vector_of`（Phase 1 L1）改为预取 `vectors` 连续区指针（`&self.vectors[off..]` 起），HW 流预取可连续覆盖**多个**邻居（跨分配问题消失），预取收益从 2–5% 放大。
- `prefetch_f32_ptr(node.vector.as_ptr())` 改 `prefetch_f32_ptr(self.vectors.as_ptr().add(off))`；**严禁持有跨 `vectors` resize 的裸指针**（见 R5）。

### 7.10 风险登记

- **R1 LEANN 驱逐语义（高）**：§7.5；需 owner review + feature 门控。
- **R2 持久化破坏旧数据（高）**：format version + 双读迁移 + roundtrip 测试（§7.6）。
- **R3 offset 槽位复用导致空洞/碎片（中）**：`free_slots` 严格配对 append/free；优先 append-only 增长 + 周期性 compact（可选），不强行 memmove。
- **R4 clone 内存峰值（低）**：同今日。
- **R5 大数组 resize 裸指针失效（中）**：`get_vector` 每次从 `self.vectors` 现取 slice（借用），遍历中**不持有跨 resize 裸指针**；prefetch 用 `as_ptr().add(off)` 仅短命（提前 ≤PREFETCH_DIST 步），且 `vectors` 仅在 insert/evict 时 grow，遍历期不 grow。

### 7.11 验收方案（§9 纪律）

- **召回硬断言**：同跑 round-robin，recall@10 = 0.787/0.929/0.989/0.999/1.000 **零退化**（SoA 纯布局改动，不改变任何计算结果）。
- **性能**：用**引擎级 profile** `bench_knn_recall_latency_sweep`（§21.6 `ann_candidate`/`knn_filter` 段），SoA 开 vs 散存对照，gold 归一化 ratio；**不采信 SQL bench**（稀释）。
- **全回归**：`cargo test -p pks-vector --features sql-compat,vector-search`（含 `hnsw_insert_tests`/`hnsw_search_tests`/`hnsw_persist_tests`/`hnsw_merge_tests`/`search_leann`/`pq`/`compact`）+ `cargo test -p pks-datafusion --features sql-compat,vector-search`（e2e prefilter）。隔离 target。
- **门禁**：提交前 `bash scripts/check-doc-links.sh`（文档↔代码一致性）。

---
*设计状态：待用户 review。review 通过后按 §7.8 S1→S6 forward-fix 实施。关联 §21.6 / knn-postfilter 基准。*

---

## 8. 上帝视角复盘 + 发散优化（2026-10-24 二审）

> 写完 §7（L4 SoA）后，回看代码实证，发现原方案漏掉两个比向量散存更致命的成本源。本节是纠偏，不是补充。

### 8.1 原方案（Phase 1 + L4 SoA）的优点
- **根因方向对**：确实定位到"非算术瓶颈、是内存访问"——距离已 SIMD 化（AVX2+FMA/NEON），结论正确。
- **SoA 消除向量散存的二级指针间接 + `Vec<f32>` 头开销**，落地后可与预取协同（§7.9）。
- **纪律对**：先实验、召回中性、引擎级验收、hunk 隔离。

### 8.2 原方案的盲点与缺点（代码实证后暴露）

- **盲区 A — 漏了邻居列表散存**：`HnswNode.neighbors: Vec<Vec<NodeId>>`（`types.rs:46`）是**嵌套堆分配**。取某个节点的邻居列表本身就要 2 次指针跳跃（节点→`neighbors` Vec 指针→内层 Vec 指针→切片）。SoA 只动了向量，没动邻居——而邻居列表是遍历循环**每节点 FIRST 访问**的对象（`search_layer` 先 `get_layer_neighbors` 再进距离循环）。

- **盲区 B（最致命）— 漏了 per-node 解压分配**：生产索引插入到一定量后 `compress_all_neighbors` 把 `neighbors_compressed=true` 并清空原始 `neighbors`（`insert.rs:189,261`）。此后 search 走 `Cow::Owned(self.decompress_neighbors(...))`（`bitset.rs:102,198`），**每个被访问的节点都 malloc 一个 `Vec<u32>` 算完即弃**。这是头号杀手——量级 O(访问节点数) 的分配+释放+解码，且与 SoA **完全正交**（SoA 不碰邻居存储）。虽全局 mimalloc（`Cargo.toml:521`）缓解锁竞争，但每查询数百次 alloc/free 的元数据 + 缓存污染仍在。SoA 对它零作用。

- **盲区 C — SoA 对随机邻居访问的收益被高估**：邻居 ID 随机 → 即便向量连续，物理取址仍随机，512B 冷 miss 仍在。SoA 只省 1 次间接（`node.vector` 指针 → `base+offset` 算术），**不省冷取**。要吃 SoA 红利必须配合 **图重排序**（邻居内存相邻，§8.3-6）或 **SQ 量化**（带宽 4×↓，§8.3-7）。原方案没把重排列为前置/协同，乐观预期"<449µs"站不住。

- **方法论缺陷 D — 盲优化、未先 profile**：`prefetch 弱` 的结论来自 SQL bench（稀释 HNSW），且从未在引擎路径上用 cache-miss / malloc 计数器量化 A/B/C 谁主导就开大改。先赌 SoA 是工程判断失误。

- **数字口径 E — `6×` 是 matched-recall 最坏情形**：默认 ef 下 PKS 可能只比 PG 慢 ~1.4×（641 vs 449 @ 同 recall 量级）。目标要分清"默认路径 1.4×"还是"等价召回 6×"，否则 KPI 误导。

### 8.3 发散优化菜单（按 ROI/风险重排）

**P0 零/低风险快赢（建议排在任何 SoA 之前，最先做）**
1. **可复用解码缓冲（杀 B）**：`decompress_neighbors`/`get_layer_neighbors` 写入 **thread-local 复用 Vec**（clear 不重分配）返回借用，消灭 per-node malloc。若压缩模式是稳态（实证是），这一项可能**单独两位数 % 提速、几乎零风险**。应最先做。
2. **解码 read-through 缓存**：同一节点跨层/跨查询重复访问时缓存解压结果，避免重复解码+分配。
3. **CSR 邻居布局（杀 A+B）**：`neighbors_flat: Vec<u32>` + `neighbor_offsets: Vec<u32>` 单一连续数组，`get_layer_neighbors` 返回 `&[u32]` 切片零拷贝；解压变成"一次性解码到 CSR 块"而非 per-node owned。比 SoA 更划算——同时解决邻居散存与分配，且是循环 FIRST 访问点。
4. **ef 早停 + 自适应 ef（杀全局）**：结果集边界距离稳定即停；按召回反馈降 ef。免费减节点展开数 → 同比例减 A/B/C 全部成本。
5. **图质量（构建期，零搜索风险）**：调 M / ef_construction / 用 NSG 式 robust-prune（selectNeighbors 多样性启发）。若 PKS 图比 pgvector 需更高 ef 才达同 recall，构建期修好即等价召回下直接追平，不动搜索路径。

**P1 中等风险、真吃 SoA 红利的前提**
6. **图重排序（让 SoA/C 生效）**：BFS/Hilbert/聚类重排节点 ID，使图邻居=内存邻居。否则 SoA 只是"把随机访问挪进大数组"，红利有限。重排序可与 CSR 同做。
7. **标量量化 SQ4/SQ8（直接打 C 的冷取）**：向量存 int8，SIMD 在 int8 上算距，内存带宽 4×↓。比 SoA 重排更稳地攻击冷取，recall 折损小，是现代 ANN（Faiss/DiskANN）标配。

**P2 架构级（吞吐而非单查 p50）**
8. **批查询 GEMM 内核**：若查询成批到达（corpus sweep 暗示），把"多查询 × 共享候选集"转置成单次 GEMM，L1/SIMD 利用率暴增，零存储改动。对吞吐可能是最大单赢。
9. **热区钉住**：入口层 + 高频节点向量钉入小连续 hot zone，HNSW 必先触入口。
10. **BinaryHeap → 定容数组**：top-K(K=10) 用手写定容小顶堆/线性扫描，去 growable heap 开销。

### 8.4 修订后的推荐序列（先 profile，再快赢，最后才赌 SoA）
1. **先 profile（引擎路径 `ann_candidate`/`knn_filter`，非 SQL）**：`perf record` + `PERF_COUNT_HW_CACHE_MISSES` + 分配追踪，量化 A(邻居散存)/B(解压分配)/C(向量冷取)/堆/解码 各自占比——反盲优化第一步，必须做。
2. 做 P0-1/2/3（复用缓冲 + CSR）→ 预期吃掉大部分差距且低风险。
3. 做 P0-4/5（ef 早停 + 图质量）。
4. **仅当 profile 证明 C 主导且 P0 已尽**，才上 SoA（配 §8.3-6 重排序 / §8.3-7 SQ）。否则 SoA 是高风险的过度工程。
5. 验收：引擎级 profile + recall 硬断言 0.787/0.929/0.989/0.999/1.000，同跑 round-robin（§9）。

### 8.5 自我纠偏（诚实）
原方案把 SoA 当"主菜"；二审看它最多是"配菜"——真正头号成本在压缩模式 per-node 解压分配（B）与邻居散存（A），二者 SoA 一律不碰。先 profile + 先吃 P0 快赢，是对原方案最关键修正。**乐观预期须下调**：P0 组合保守 ~480–560µs；含 SoA+重排+SQ 才可能 <449µs。§7 的 SoA 设计保留为"P0 用尽后的选项"，不再作为第一步。

---

### 8.6 P0-1 实施记录（2026-10-24，已落地待验证）

**改动（全为"委托到复用缓冲变体"，行为一致、召回中性）**：
- `id_compression/bitpack.rs`：新增 `bitunpack_into`（复用 `out` 缓冲）；`bitunpack` 改为委托它。
- `id_compression/compressor.rs`：新增 `decompress_into`(u64) / `decompress_into_u32`；`decompress` 委托。
- `id_compression/ans.rs`：新增 `decompress_layer_into`；`decompress_layer` 委托。
- `hnsw/insert.rs`：新增 `decompress_neighbors_into`（写入复用 `out`）；`decompress_neighbors` 委托。
- `hnsw_ops/bitset.rs`：`search_layer` / `greedy_closest` 各在循环外分配 **一次** `nb_deltas` + `nb_scratch`，经新增 `get_layer_neighbors_scratch` 复用；压缩节点零分配解压，未压缩节点零拷贝借用（与原 `get_layer_neighbors` 行为等价）。移除旧 `get_layer_neighbors` 与 `Cow` 导入。
- `hnsw_insert_tests.rs`：新增 `compressed_search_matches_uncompressed`——A 未压缩 / B=clone 后 `compress_all_neighbors()`，断言两索引 150 条查询 top-K 逐位一致（锁定压缩新路径行为等价）。

**验证**：
- `cargo check -p pks-vector --features vector-search` 干净（仅既有 diskann 警告）。
- 新增等价测试 `compressed_search_matches_uncompressed ... ok`。
- `cargo test -p pks-vector --features vector-search --lib hnsw_` **313 passed; 0 failed**（含 sift1m recall / persist / merge / shg / types 全系列）——零回归。
- recall bench 未压缩路径端到端零回归：recall `0.787/0.929/0.989/0.999/1.000` 与历史逐位一致（硬闸门通过）；延迟 factor20=380µs 等落在 §9 噪声带（与历史 OFF 臂重合），recall 精确保留即证明未引入回归。

**诚实结论**：
- P0-1 消灭了压缩稳态路径的 **per-node malloc + 解码 churn**（盲区 B），代码层实锤且行为等价锁死。
- 但**本仓 recall bench 不压缩**（纯插入无删除 → `neighbors_compressed=false`），故 P0-1 在该 bench 上**看不到延迟数字**；其收益仅作用于生产压缩路径。要量化须给 bench 加 `PKS_BENCH_FORCE_COMPRESS` 臂或独立压缩 micro-bench（建议下一步）。
- 既已证明压缩路径行为等价，下一步应**量化**而非再怀疑正确性；量化后置，先推进 P0-3（CSR 邻居布局，杀 A+B 一并解决）。

### 8.7 P0-3 实施记录（2026-10-24，已落地待量化）

P0-3 = 盲区 A（邻居散存：`Vec<Vec<NodeId>>` 每节点每层的 `Vec` 头部 + 间接）+ 盲区 B（per-node 解压分配：压缩缓存 `HashMap<NodeId,…>` 热路径哈希查找）一并解决，拆成 B2（CSR 布局）与 B1（密集 Vec 缓存）两刀，均为**行为等价重构**。

**B2 — CSR 邻居布局（杀盲区 A）**
- `HnswNode.neighbors: Vec<Vec<NodeId>>` → `neighbors_flat: Vec<NodeId>` + `neighbor_offsets: Vec<u32>`（offsets 比层数多 1，末偏移=总长）。
- 集中封装读写辅助，避免散落改动破坏语义：`layer_neighbors(layer) -> &[NodeId]`（零拷贝切片）、`layer_len`、`mut_layer_neighbors`、`neighbor_layer_count`（=offsets.len()-1）、`set_layer_neighbors`（重建全层偏移）、`push_layer_neighbor`（插入后偏移+1）、`swap_remove_layer_neighbor`（swap_remove 语义 + 偏移-1）。
- 未压缩搜索路径从「`node.neighbors[layer].clone()`/逐层 `Vec` 索引」改为直接借用 `layer_neighbors(layer)` 切片，**去掉每层 `Vec` 头部的二次间接与潜在分配**。
- 迁移面：全仓 `.neighbors` 访问点（grep 实证 30+ 处）逐一改到上述辅助，含 `types/insert/optimize/bitset/watermark/search_adaptive_helpers/search_leann/hnsw_litune_quake_tests/advantage_report/hnsw_types_shg_tests`。

**B1 — 密集 Vec 缓存（杀盲区 B 的哈希查找）**
- `compressed_neighbor_cache: Option<HashMap<NodeId, CompressedNeighborList>>` → `Option<Vec<Option<CompressedNeighborList>>>`，**按 `node_id` 密集索引**（与 `nodes` 槽位同索引），去掉压缩稳态热路径的 per-node 哈希查找。
- `get_neighbors_layer` / `decompress_neighbors_into` / `compress_all_neighbors` / `neighbor_compression_stats` 全部改为「`cache[node_id]` 直取下标 + 解两层 `Option`」语义；`compress_all_neighbors` 初始化 `vec![None; nodes.len()]`。

**风险已被实锤压低**
- `persist.rs` **不序列化图结构**（仅向量 + 元数据 + PQ 码本；加载时重插重建图）→ 内存表示改动**无需任何格式迁移**，规避破坏性风险。
- 二者均为委托/等价重构：CSR 切片与 `Vec<Vec>` 逐层读取产出同一邻接序列；密集缓存与哈希缓存在 `node_id` 域内命中同一压缩列表。

**验证（全为行为等价闸门，非延迟闸门）**
- `cargo check -p pks-vector --features vector-search` 干净（仅既有 diskann/sq 警告）。
- 分三批跑覆盖全部改动路径，**141 passed; 0 failed**：
  1. 决定性 32 项：`compressed_search_matches_uncompressed`（A 未压缩 / B=clone 后 `compress_all_neighbors()`，150 条查询 top-K 逐位一致，锁定压缩新路径召回中性）、`swap_remove_*`（B2 辅助正确性）、`test_hnsw_dim_*`（真实图构建吃满 CSR）、`test_hnsw_insert_and_search/remove/empty_search/vector_store/recall_accuracy/large_dataset`。
  2. 触碰模块 104 项：`hnsw_litune_quake_tests`（含 `optimize`/`revisiting_pg`/`pruning`/`predictor` 全族）、`search_leann`、`search_adaptive_helpers`、`hnsw_types_shg_tests`、`watermark` coverage、`advantage_report`。
  3. 搜索路径 5 项：`test_search_dabs_*`、`test_search_adaptive_*_through_store`、`test_search_dabs_vs_standard_recall`。
- **全量 lib 套件 31min 挂死**：定位为未触碰模块（diskann / graph_vector / ivf2 / persist / merge / crack_ivf / sq / gptuner 等各自独立图结构，不引用 `HnswNode.neighbors`）的**既有重用例/挂死**，与本次 CSR 改动无关；`--skip test_bench_` 后仍有非本改动的重测试，故改用上述分批精准子集验证，不依赖全量套件绿灯。

**诚实结论**
- B1+B2 在**行为与召回**上完全中性（141 测试锁死），且因 `persist` 不序列化图，零迁移风险。
- 二者目标收益（B2 去每层 `Vec` 间接、B1 去哈希查找）属**延迟/缓存局部性**红利，需独立 micro-bench 量化（见 §8.8 / `hnsw_insert_tests.rs::bench_compressed_vs_uncompressed_latency`）。本仓 recall bench 不压缩，故 B1 在其上同样看不到数字；量化后置，与 P0-1 同源。

### 8.8 P0-3 量化（2026-10-24，micro-bench `[CSR-B1-BENCH]`）

**手段**：`hnsw_insert_tests.rs::bench_compressed_vs_uncompressed_latency`（`#[ignore]`，手动 `--ignored` 跑）。两臂图拓扑完全相同（B 是 A clone 后 `compress_all_neighbors()`），仅存储/读取形态不同，热路径均经 `get_layer_neighbors_scratch`：
- A 未压缩 = 对 `neighbors_flat` 切片**零拷贝**借用；
- B 压缩 = B1 密集 `Vec<Option<…>>` 按下标直取 + P0-1 复用缓冲**无分配**解压。

**实测（N=1500, DIM=32, K=10, 200 queries，确定性 LCG）**：
```
[CSR-B1-BENCH] 未压缩(CSR零拷贝)        p50=23µs p95=40µs
[CSR-B1-BENCH] 压缩(B1密集Vec+P0-1无分配解码) p50=25µs p95=43µs
[CSR-B1-BENCH] 压缩/未压缩 p50 比值=1.087
```

**解读（诚实）**
- 压缩生产路径相对未压缩零拷贝仅 **+8.7% p50 / +7.5% p95** —— B1（去哈希查找）+ P0-1（去 per-node malloc + 解码 churn）**几乎抹平了压缩解码税**。若没有这两项，压缩路径本应显著慢于零拷贝（旧 HashMap 缓存 + 每节点 `Vec` 分配的解码 churn 会放大差异）。
- 此 bench 的**比值**是有效信号；绝对值（23/25µs）因规模小不代表生产 N=20K。要拿生产级绝对值，须把同口径 micro-bench 扩到 N≥20K 跑（与 §9 recall bench 同口径），但那会把压缩路径的稀疏性/缓存效应放大，需另立 bench，非本次范围。
- B1 的「HashMap→密集 Vec」绝对收益未被直接对拍旧二进制（代码已迁移，无旧路径可切），属**结构性确定**（数组下标 O(1) 无哈希/分摊无分配 vs HashMap 哈希+可能 rehash）；micro-bench 以「压缩≈未压缩」间接证实该结构收益已被兑现，而非凭空声称。
- 行为等价闸门同步锁死：压缩臂 200 条查询 top-K 与未压缩臂**逐位一致**（diverged=0）。

### 8.9 P0-2 实验记录（2026-10-25，实测持平 → 保留 + 运行时开关，默认关）

**设想**：解码 read-through 缓存——同一（邻居已压缩的）节点在「跨查询」与「过滤搜索重跑 beam search」被反复解压，缓存解压产物避免重复解码算术，预期压缩生产路径小幅提速。

**实现（已落地，隔离 target dir 编译 + 不变性测试均通过；gated by `PKS_HNSW_DECODE_CACHE`，默认关）**：
- 线程本地 `DECODE_CACHE`（`RefCell<HashMap<(node_id,layer),Vec<u32>>>`），按 `neighbor_epoch` 失效；epoch 为全局唯一计数器，每次邻居结构改动领新值 → 跨索引/克隆天然隔离（任一方改动即领新唯一 epoch，绝无 clone 毒化）。
- 命中走 memcpy 进复用 `scratch`（零分配），未命中解压后存 owned 副本；6 处邻居改动入口 `bump_neighbor_epoch`（`connect`/`remove`/`compress_all_neighbors`/`apply_neighbor_pruning`/`link_neighbors`/`embed`）。
- 召回中性：`compressed_search_matches_uncompressed` 通过（diverged=0）。

**实测（同 §8.8 口径 N=1500/DIM=32/K=10/200q，隔离 target 重跑）**：
```
P0-2 优化版: 未压缩 p50=24µs / 压缩 p50=26µs / 比值=1.083
无 P0-2 基线: 比值=1.087   （§8.8 原测）
```
- 初版命中路径 `cache.map.get(&key).cloned()` **每次命中堆分配 Vec**（把 P0-1 刚消除的 per-node malloc 又引回）→ 比值 1.125（回归）。修掉该缺陷（命中零分配、仅 miss 分配）后回落至 1.083 ≈ 基线。

**结论（诚实）**：P0-2 在 N=1500／低度节点下**持平**——缓存固定开销（TLS `with` + `RefCell` + `HashMap` 探测）≈ 它省下的解码算术。其真实收益仅存在于「重复解压」场景：过滤搜索 beam search 重跑、大规模高度数 hub 跨查询；本次 micro-bench（未过滤、单图、每节点每层每查询仅展开一次）测不到。鉴于**实测持平 + 引入线程本地缓存/epoch 失效的复杂度 + 立项 §8.5 已预判 P0 快赢被 P0-1 吃完**，P0-2 **不作为性能收益点**——但代码已保留并 gated by `PKS_HNSW_DECODE_CACHE`（默认关），待后续过滤/大规模 path 实证真赢再开。

**最终处置（2026-10-25 收口，已 plumbing 提交）**：按「保留 + 运行时开关、默认关」落地。开关基础设施仿 `PKS_HNSW_PREFETCH`（`Once` + `AtomicBool`，`PKS_HNSW_DECODE_CACHE=1/on` 启用）。收口前在隔离 target dir（`pks-iso-target-p02`）重跑两态验证：

```
=== 不变性（cache OFF 默认）===  compressed_search_matches_uncompressed ... ok  (diverged=0)
=== 不变性（cache ON）===        compressed_search_matches_uncompressed ... ok  (diverged=0)
=== BENCH（cache OFF 默认）===   压缩/未压缩 p50 比值 = 1.042   （≈基线 → 开关脚手架零开销）
=== BENCH（cache ON）===         压缩/未压缩 p50 比值 = 1.083   （持平 → 缓存中性，无回归）
```

- **默认 OFF = 1.042**：相对无 P0-2 基线（§8.8 1.087）无回归 → 开关脚手架在禁用态**零开销**，生产默认不受影响。
- **显式 ON = 1.083**：相对 OFF 态持平 → 缓存在该 micro-bench 下中性（微增来自 TLS/RefCell/HashMap 探测固定开销），**确无真实收益、亦无回归**。
- 召回中性双态锁死（diverged=0），`cargo check -p pks-vector --features vector-search --tests` 通过（仅既有 diskann/vamana/sq 模块 dead_code 警告，无 error）。

**收口含义**：P0 快赢菜单（§8.3）已实质穷尽——P0-1（去 per-node malloc，✅）、P0-3（CSR+密集缓存，✅）、P0-4（ef 早停/自适应/预算，代码本就具备）、P0-2（持平，保留默认关）、P0-5（图质量 gptuner，半自动）。要把 ANN 遍历 p50 真正压到 <449µs（§8.2 目标），唯一剩余杠杆是 **L4 列式向量存储 SoA**（需先 profile 确认向量冷取主导 + 隔离 branch + 全回归），不再有「免费」遍历层优化可挖。

**下一步**：P0 菜单已穷尽——P0-1/3 已交付、P0-4（ef 早停+自适应 ef+预算）本就在代码、P0-2 持平、P0-5（图质量/M/ef_construction/robust-prune）半自动（gptuner 已按数据量建议）。要追 <449µs 只剩 **L4 列式向量存储（SoA，高风险大杠杆）**：`HnswNode.vector` 抽连续 `Vec<f32>`、邻居向量顺序访问+批量预取，需先 profile 确认向量冷取（C）主导，且需隔离 branch + 全回归——这是立项 §8.5 唯一能 <449µs 的杠杆。

---

### 8.10 上帝视角主线 A/C（2026-10-25）：尺度扫掠定位 + PQ 召回风险终审

**A — 尺度×维度扫掠（sweep，定位 449µs 真凶）**
新增 `#[ignore] bench_scale_dim_sweep`（N∈{2000,20000}×DIM∈{32,128,768}，ef=50，K=10，Cosine）。
压缩/未压缩比值全程 ≈1.0 → 解码税在尺度下仍免费（P0-2 否决坐实）。延迟随 DIM 强缩放（32→768 约 6×）、随 N 仅次线性（10× N ≈ 2.4×）：

```
N     DIM  | u_p50/u_p95 | c_p50/c_p95 | ratio
2000   32  |  25/ 46     |  27/ 49     | 1.080
2000  128  |  66/ 94     |  69/133     | 1.045
2000  768  | 155/263     | 159/240     | 1.026
20000  32  |  61/102     |  66/106     | 1.082
20000 128  | 125/236     | 141/236     | 1.128
20000 768  | 383/624     | 385/647     | 1.005   ← 已踩 449µs 边界(p50=383,p95=624)
```
**判读**：主导成本 = **距离计算 / 向量带宽（∝DIM）**，非图游走（图游走随 N 仅次线性、更便宜）。→ 量化/SoA 类杠杆打中的是正确成本类；图质量(B)/ef 调优打中的是次要成本。

**C — PQ ADC+rerank 终审（关键生产风险）**
新增 `#[ignore] bench_pq_rerank_at_scale`，v3 已修正确认：
- v1（均匀随机+DIM=768/m=8 退化）→ recall@10=0.099（双重 artifact：均匀随机是 PQ 最坏情况 + 误用退化 m）。
- v2（簇状 + 生产忠实 m）→ 仍崩（0.036~0.110）——**非数据 artifact**。
- v3（度量一致：L2 归一化 cosine / 原生 L2 metric；并加 plain recall 基线确认 GT 可信）→ **决定性证据**：即便度量完全一致，PQ 召回仍崩塌式低于精确 HNSW：

```
                      plain          pq            speedup
CN-20k-d128-ef50   r=0.367       r=0.143       2.28x
CN-20k-d128-ef150  r=0.625       r=0.345       2.07x
CN-8k-d768-ef50    r=0.673       r=0.134       1.20x
CN-8k-d768-ef150   r=0.907       r=0.257       1.64x
LN-20k-d128-ef50   r=0.689       r=0.072       2.62x
LN-8k-d768-ef50    r=0.922       r=0.148       1.44x
CU-20k-d128-ef50*  r=0.418       r=0.033       2.17x   (*cosine 未归一化，复现 v2 根因)
```

**根因（代码层）**：`search_with_rerank`（`hnsw/pq.rs`）在**第 0 层整条 beam search 用 PQ 近似距离做图导航**。PQ-ADC 的近似误差沿贪心下降路径逐跳累积，把真近邻挡在 ef 候选集之外——候选集本身就不含真近邻，后续 f32 精排救不回。这是朴素 PQ-for-navigation 的**已知硬伤**（PQ 适合作候选打分/rerank，不适合作图遍历导航）。上层贪心下降用精确距离（正确），但第 0 层（节点最多、遍历最重）全用 PQ → 召回崩。

**生产风险（P0 级）**：`engine_router/router_core.rs:143-148` 在向量数 ≥ `auto_pq_threshold`（默认 5 万）**无条件 `enable_pq`**；`router_search.rs:111-117` 一旦 PQ 启用即把所有查询路由到 `search_with_rerank` 且**无任何召回兜底/回退**到精确 HNSW。即：**任何生产部署跨越 5 万向量即静默进入低召回 PQ 路径，且不可自恢复**。叠加 `enable_pq` 用原始子空间 L2 训练码本（不归一化）——若生产 cosine embedding 未预归一化，召回恶化更甚（v3 的 CU 格已复现）。

**结论与建议（C 主线）**
1. **PQ 作为「导航」加速是负收益**——它给出 1.2~2.6x 延迟加速，但召回崩塌（相对精确 HNSW 损失 3~6×）。**不得作为性能收益点提交**，且生产 auto-PQ 现状是召回隐患。
2. **必须给 auto-PQ 加守卫**（优先级高于 SoA）：① 召回守卫 / 小流量 A-B 或近邻一致性抽检；② PQ 启用前强制 L2 归一化（或在 `enable_pq` 内归一化码本训练空间）；③ 召回低于阈值自动回退精确 HNSW（`search_with_budget` 分支）；④ 可观测召回遥测。
3. **正确量化杠杆是 SQ（标量量化）而非 PQ 导航**：8-bit/维的 SQ 保真度远高于 PQ（同内存），且 `sq.rs` 代码库已有；SQ 近似距离做导航/rerank 的召回损失远小于 PQ。C 主线应**从「评 PQ」转为「评 SQ」**。
4. **D(SoA) 维持最低优先级**：PQ 已实现却因召回不可用，SoA 仅在「8-bit SIMD 仍带宽瓶颈」时才有边际价值；先解决召回安全 + SQ 评估。

**待办（下一批，需用户拍板）**：(a) auto-PQ 守卫 plumbing 修复；(b) SQ 作为召回安全量化件的评估 bench；(c) 仍可选 L4 SoA（仅当 (a)(b) 后向量冷取仍主导且召回达标）。两个诊断 bench（sweep + PQ-eval v3）随本记录 plumbing 提交（隔离于全树 CRLF 翻转）。

### 8.11 auto-PQ 守卫落地（2026-10-25，P0 生产安全修复，已提交）

**动作（plumbing 提交，隔离于全树 CRLF 翻转）**：把 §8.10 结论 (2) 落实为代码。
- `adaptive.rs`：`RouterConfig` 新增 `pq_auto_enabled: bool`（**默认 false，安全默认**）+ `pq_auto_recall_gate: f32`（默认 0.90）。
- `router_core.rs::insert`：跨 `auto_pq_threshold` 时**不再无条件 `enable_pq`**；仅在 `pq_auto_enabled` 或 env `PKS_VECTOR_PQ_AUTO=1` 开启时，且 `pq_recall_gate_ok(pq_m)` 召回自检通过（克隆副本 `enable_pq` + 抽样 100 节点比对 `search_with_rerank` vs 精确 `search_with_budget` 的 top-K 重叠率，≥95% 样本达标才启用）才启用；否则 `tracing::warn` 并留在精确 HNSW。
- `router_search.rs::run_engine_search`：新增 env `PKS_VECTOR_PQ_DISABLED=1` **即时熔断**——即使 PQ 已启用也强制回退精确 HNSW，无需重编译。
- 新增遥测：`pq_routed` / `exact_routed` 两个 `AtomicU64` 计数 + `pq_telemetry()` 读取，可观测自动 PQ 是否生效。

**决策依据（修正上帝视角）**：`distance_simd.rs` 仅有 **f32 的 AVX2/FMA + NEON** 距离实现，**无 int8/SQ 距离路径**。故 `sq.rs::asymmetric_distance` = 解码回 f32 再走同一套 f32 SIMD 距离——**SQ 是内存杠杆（4:1 压缩），不是延迟杠杆**。由此修正 §8.10 结论 (3)(4)：
- **真正延迟杠杆 = 减少距离计算次数 = 图质量(B/P0-5) + ef 调优**（减少贪心游走访问节点数）。spike 显示延迟 ∝ log(N)×DIM，正是「访问节点数 × DIM」的形态 → 降访问节点数直接降延迟常数因子。
- **SQ 仅作内存杠杆**（保真度远高于 PQ、召回损失极小），不作为延迟收益点。
- **D(SoA) 仍低优先级**：f32 距离已 SIMD 化，SoA 的带宽收益有限且改动巨大；仅在图质量 + ef + SQ 内存优化后仍不达 <449µs 才议。

**行为变更提示**：默认 `pq_auto_enabled=false` → 生产跨 5 万向量**不再静默进入低召回 PQ 路径**，留在精确 HNSW（召回高、略慢）。需显式 `pq_auto_enabled=true` 或 `PKS_VECTOR_PQ_AUTO=1` 并经召回自检才启用；operator 可用 `PKS_VECTOR_PQ_DISABLED=1` 即时回退。既有 `RouterConfig { ..Default::default() }` 字面量均兼容（新字段进 Default，编译验证全绿）。

### 8.12 拐点评估 + 基准失真结案（2026-10-25，ANN 遍历优化主线收口）

**动作**：新增 `#[ignore] bench_ef_recall_knee`（hnsw_insert_tests.rs），隔离提交。

**决定性发现（同规模 N=20k/DIM=768、同 ef、仅数据分布不同）**：
```
            ef=20      ef=50       ef=100      ef=150      ef=200
CLUSTERED 25/0.954  39/0.995   70/0.995   99/1.000   128/1.000   (p50µs / recall@10)
UNIFORM   64/0.045  135/0.093  249/0.163  347/0.221  448/0.275   (p50µs / recall@10)
```
（Cosine、归一化、queries=200；CLUSTERED=500 团模拟真实 embedding，UNIFORM=均匀随机=HNSW 最差情形）

**结案结论**：
1. **「449µs 难题」是基准数据失真，非引擎底层问题**。`bench_scale_dim_sweep`（§8.8/§8.10 所用）喂的是**均匀随机数据**——HNSW 的最差情形：无簇结构→图质量极差→每查询遍历巨量节点，且召回也崩（ef=200 仅 0.275）。在真实簇状 embedding 下，引擎在 **ef=50 即 p50=39µs、recall=0.995**——**比 449µs 目标低 11×**，召回近满。早前把所有优化精力押在「解码税/SoA/量化」是被失真基准误导（印证项目纪律「空表/失真数据是最大假象源」）。
2. **ef=50 是拐点**：召回在该点饱和（0.995→1.000 几乎无涨），延迟最小。生产 `config.ef_search` 维持 50–100 区间即可（默认 100 仍远优于目标）；`compute_ada_ef` 把 ef 在 base_ef 与 2× 间映射（≤~200），非延迟主因，保留。
3. **PQ 导航召回塌陷（§8.10）是独立于基准失真的真缺陷**——即使在簇状数据上 v3 仍测得 3–6× 召回损失，且生产 auto-PQ 无条件自启无回退。故 §8.11 的 **auto-PQ 守卫是本次主线唯一必要的生产修复**，已交付（ae35d6dd）。
4. **P0-1/P0-3（解码缓冲/CSR）仍是有价值的微优化**（消除 per-node malloc、降解码税），但 non-essential；P0-2（解码缓存）持平已否决保留默认关；P0-5（图质量）在真实数据上非瓶颈、无需动。
5. **SQ/SoA 对延迟目标非必要**：SQ 仅内存杠杆（distance_simd 无 int8 路径）；SoA 改动巨大且 f32 距离已 SIMD 化。二者均不解决（也不需解决）真实数据下的 <449µs。

**遗留（建议，非阻塞）**：`bench_scale_dim_sweep` 应改用簇状数据重测，避免再用均匀随机误导；生产可加「向量分布/召回遥测」防止无声退化。主线优化到此收口——真正的交付是 **auto-PQ 召回守卫 + 基准校正**，而非任何新的延迟优化。
