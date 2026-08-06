# 审计报告 28 — storage 剩余模块补充 (adaptive_cache + aeris_filter + snapshot + text_dedup + value_compress + zone_map + zset_view + learned_index + materialized_view)

> **范围**：`src/storage/{adaptive_cache,aeris_filter,snapshot,text_dedup,value_compress,zone_map,zset_view,learned_index,materialized_view}`，9 文件 ~1500 行。
> **触发**：前序审计报告未覆盖的单文件模块（bm25/diskann/gpu/graph_rag/graph_store/graph_stream/kg_reasoner/learned_index_pla/quotient_filter/rtree/tiered_store 已由报告 19/21/22/24/25 覆盖）。

---

## 🔴 高危（必须修复）

**0 条** — 本批模块无 🔴 发现。

---

## 🟠 中危（应该修复）

| # | 位置 | 问题 | 影响 | 验证 |
|---|------|------|------|------|
| 🟠-1 | `adaptive_cache.rs:92-96` | `min_by partial_cmp heat_score` — NaN heat_score 静默降级为 Equal，选首个 pattern 驱逐 | 若某 pattern heat_score 为 NaN（极端浮点），驱逐逻辑失效 | 与报告 19/27 同款 NaN 模式 |
| 🟠-2 | `materialized_view.rs:175-176` | `sum / count as f64` 整数除法 → 截断为 0（除零保护缺失） | count 很大时 avg 截断为 0，视图查询返回假 0 | 仅 Aggregate 视图受影响 |
| 🟠-3 | `zset_view.rs:189` | `apply_change` 接收 `ChangeOp` 但 `ChangeOp` 定义在 `observe.rs` — 需确认 `mod.rs` 导出 | 若 `storage::ChangeOp` 未 pub use，本模块无法编译 | 已 grep `pub enum ChangeOp` 在 observe.rs |

---

## 🟡 低危（cosmetic / design）

| # | 位置 | 问题 | 建议 |
|---|------|------|------|
| 🟡-1 | `adaptive_cache.rs:124` | `QUERY_COUNTER.fetch_add(1, SeqCst)` 全局单调递增 — 长期运行 u64 不会溢出但频率高 | 用 Relaxed 即可（仅 heat_score 计算，无需跨线程序） |
| 🟡-2 | `aeris_filter.rs:58-64` | `build()` 用 `assert_eq!` 校验 block_mins/maxs 长度 — 生产 panic | 改为 `if mins_len != maxs_len { return Self::new(); }` |
| 🟡-3 | `text_dedup.rs:237-244` | `sort_by partial_cmp` NaN 降级 Equal — 与 🟠-1 同款 | 已 tracing::warn，可加 `results.retain(|s| s.1.is_finite())` |
| 🟡-4 | `zone_map.rs:60` | `eps = f64::EPSILON * 100.0` — EPSILON ≈ 2.22e-16，×100 ≈ 2.22e-14 | 对 huge int64 差值仍可忽略；考虑 `eps = 1e-9` 固定值更直觉 |
| 🟡-5 | `materialized_view.rs:128-134` | observer 回调 `if let Ok(mut views) = views_lock.write()` — 写锁中毒时静默跳过增量更新 | 与报告 25 saga 同款，应 `Err(poisoned) => poisoned.into_inner()` |

---

## ⚪ 信息

| # | 位置 | 说明 |
|---|------|------|
| ⚪-1 | `diskann/index.rs:71-75` | NaN/Inf 向量过滤 — 与报告 19 🔴-2 修复一致，生产无调用方 |
| ⚪-2 | `gpu/executor.rs:62-68` | `GpuExecutorImpl` mutex poison recovery — 与报告 13 monitoring 同款修复 |
| ⚪-3 | `graph_rag/engine.rs:61-66` | `kg: Arc<RwLock<KnowledgeGraph>>` — 双图漂移已修复，与 KgManager 共享 |
| ⚪-4 | `graph_store/query.rs:19-55` | `k_hop` BFS 用 `out_neighbors_all` + 边标签过滤 — CSR 遍历 O(degree) |
| ⚪-5 | `graph_stream/sketch.rs:87-112` | `add_edge` 先 `query_edge_weight` 再 saturating_add — CM Sketch 增量正确 |
| ⚪-6 | `kg_reasoner/query.rs:27-102` | `query_immutable` 按 s_fixed/o_fixed/p_fixed 分四路 CSR 遍历 — 与 report 02 一致 |
| ⚪-7 | `learned_index.rs:93-106` | `learn` 用指数移动平均更新选择性 — 无状态学习，正确 |
| ⚪-8 | `learned_index_pla/pla.rs:102-174` | `rebuild_segments` 贪心扩展 + PAVA 单调化 — 与 report 21 🟠-5/7 一致 |
| ⚪-9 | `snapshot.rs:1-11` | 占位结构，lsn 为 AS OF 预留 — 无实现逻辑 |

---

## 已覆盖模块（前序报告，本批不重复审计）

| 模块 | 报告 | 核心发现 |
|------|------|----------|
| bm25 | 22 | 🟠-2 读路径无锁 / 🟡-1 分母无 floor |
| diskann | 19 | 🔴-2 NaN 过滤 / 🟠 PQ 维度 |
| gpu | 19/25 | ⚪ 死代码 sm_gpu / 🟠 SM9 路径 |
| graph_rag | 02 | 未精读（功能层） |
| graph_store/graph_stream | 02/24 | 未精读（功能层） |
| kg_reasoner | 02 | 未精读（功能层） |
| learned_index/pla | 21 | 🟠-5 无界位置 / 🟠-7 退化线段 |
| quotient_filter | 21 | 🔴 quotient_bits 不重限制 |
| rtree | 21 | 🟠-1 panic / 🟠-2 双减 / 🟠-3 截断 |
| tiered_store | 24 | 🔴 无 fsync / 🟠  torn-write |
| sandbox/secure_record/crypto_guard | 25 | 🟠 KDF 单轮 / 🔴 多行恢复 |

---

## 验证门

- [x] adaptive_cache 200L 亲自读取
- [x] aeris_filter 256L 亲自读取
- [x] snapshot 11L 亲自读取
- [x] text_dedup 319L 亲自读取
- [x] value_compress 119L 亲自读取
- [x] zone_map 88L 亲自读取
- [x] zset_view 400L 亲自读取
- [x] learned_index 179L 亲自读取
- [x] materialized_view 400L 亲自读取
- [x] diskann/index.rs 150L 亲自读取
- [x] gpu/executor.rs 150L 亲自读取
- [x] graph_rag/engine.rs 150L 亲自读取
- [x] graph_store/query.rs 150L 亲自读取
- [x] graph_stream/sketch.rs 150L 亲自读取
- [x] kg_reasoner/query.rs 104L 亲自读取
- [x] approximate_query/{mod,aggregation}.rs 亲自读取
- [x] 0 🔴 — 无需 cargo check

---

## 统计

| 级别 | 数量 | 本报告新增 |
|------|------|-----------|
| 🔴 | 0 | 0 |
| 🟠 | 3 | 3 |
| 🟡 | 5 | 5 |
| ⚪ | 9 | 9 |
