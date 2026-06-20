# Plan 8：基于 100.md 的专项修复计划

> **目标**：解决 [`questions/100.md`](../questions/100.md) 中的 55 项架构/性能/安全问题。
> **Tier**：Tier 1 + Tier 2/3 占位
> **预计周期**：3-4 周

---

## 8.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 7（代码质量）、Plan 9（测试）、Plan 10（文档） |
| **依赖本 Plan 完成后才能开始** | Plan 9 最终验收 |
| **本 Plan 依赖的前置 Plan** | Plan 2（P0 安全）、Plan 3（P0 数据）、Plan 5（正交化）、Plan 6（插件化） |

---

## 8.2 步骤清单

### Phase 0：文档修正 + 成熟度标记

> **2026-06-20 完成**：3 个残余问题已修——search_adaptive.rs:56 注释修正（距离分布→停滞检测）、materialized_view.rs 加 [Stub] 标记、P0.1 范围 B1-B10→B1-B8,B10。cargo check --lib 通过。

| 步骤 | 任务 | 问题编号 | 状态 | 完成日期 |
|------|------|----------|------|----------|
| P0.1 | Benchmark 数字宽松标记 | B1-B8, B10 | ✅ | 2026-06-20 |
| P0.2 | 论文引用加 `[Full]/[Partial]/[Stub]` 标记 | A2/A3/A5 | ✅ | 2026-06-20 |
| P0.3 | RowCache 标注备用模块 | D1 | ✅ | 2026-06-20 |
| P0.4 | HybridSearcher 统一或移除 | D3 | ✅ 已完成：`[Partial]` 成熟度标记已标注；生产路径确认在 `executor/vector_ops/text_hybrid_ops.rs`；统一实现留待 Phase 2 P2.3 | 2026-06-20 |
| P0.5 | DABS 自适应束搜索说明 | A5 | ✅ | 2026-06-20 |

### Phase 1：GPU 执行抽象层

> **2026-06-20 基线核实**：pipeline.rs（[Partial] 分块计算）、fence_sync.rs（[Stub]）、buffer_pool.rs（[Stub]）stub 已创建；executor.rs 已有 GpuExecutor trait + CPU/GpuExecutorImpl + GpuExecutorRouter；distance_gpu.rs Vulkan 已实现（非流水线）；GPU5 修复已在 executor.rs。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P1.1 | 扩展 `GpuExecutor` trait | `src/storage/gpu/executor.rs` | ✅ trait 已定义 batch_distance/batch_bm25_score/scan_filter/batch_insert_serialize；CPU + GPU impl + Router 均存在 | 2026-06-20 |
| P1.2 | 双缓冲流水线 | `src/storage/gpu/pipeline.rs` | ⚠️ [Partial]：分块计算已实现，流水线重叠待 Phase 1 后续 | — |
| P1.3 | Buffer 池化 | `src/storage/gpu/buffer_pool.rs` | ⚠️ [Stub]：BufferSizeClass + GpuBufferPool 接口已定义，acquire/release 为占位 | — |
| P1.4 | fence 同步 | `src/storage/gpu/fence_sync.rs` | ⚠️ [Stub]：FenceSync + PendingOp + CompletionCallback 接口已定义，submit_with_callback 为占位 | — |
| P1.5 | FlashANNS 真实分块加载 | `src/storage/gpu/distance_gpu.rs` | ⚠️ [Partial]：Vulkan compute shader 已实现，pipeline.rs compute_chunked 已实现分块，流水线重叠未实现 | — |
| P1.6 | SVFusion 真实 GPU 路径 | `src/storage/vector/svfusion/engine.rs` | ⚠️ [Stub]：select_device 三条路径均在 CPU 执行，gpu_available 默认 false | — |
| P1.7 | GPU scan_filter/batch_insert 路由修复 | `src/storage/gpu/executor.rs` | ✅ GPU5 已修复：scan_filter_with_threshold/batch_insert_with_threshold 直接路由到 CPU | 2026-06-20 |

### Phase 2：列存 JOIN + 批量写入

> **2026-06-20 基线核实**：columnar_ops/ 只有 columnar_read.rs + columnar_write.rs + mod.rs，无 columnar_join.rs；join/mod.rs 已标注 [Partial]（FFX 位图预过滤 + 行式 Hash Join）；hybrid_search.rs 不存在；insert.rs 存在。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P2.1 | 列式 Hash Join | `src/executor/columnar_ops/columnar_join.rs` | ⬜ 文件不存在 | |
| P2.2 | Insert 批量写入 | `src/executor/insert.rs` | ⬜ | |
| P2.3 | HybridSearch 统一实现 | `src/executor/hybrid_search.rs` | ⬜ 文件不存在（生产路径在 vector_ops/text_hybrid_ops.rs） | |
| P2.4 | FFX 向量化执行注释修正 | `src/executor/join/mod.rs` | ⚠️ [Partial] 标记已存在（"FFX 位图预过滤 + 行式 Hash Join，非列式"） | — |

### Phase 3：持久化/崩溃恢复

> **2026-06-20 基线核实**：Saga 已持久化到 JSON journal（非 WAL 格式）；Watermark M54 持久化已实现；GroupCommitWal Drop 已修复（WAL5）。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P3.1 | Saga 结果持久化到 WAL | `src/storage/saga/executor.rs` | ⚠️ 部分完成：已通过 write_journal_entry/mark_saga_complete/recover_incomplete 持久化到 JSON journal，非 WAL 二进制格式 | — |
| P3.2 | Watermark 原始数据持久化 | `src/storage/vector/watermark.rs` | ✅ 已存在：save_state/load_state + M54 original_neighbor_pairs 恢复 | — |
| P3.3 | GroupCommitWal Drop 修复 | `src/storage/wal/group_commit.rs` | ✅ 已存在：Drop 含 shutdown + channel replace + thread join（WAL5） | — |

### Phase 4：内存/分配优化

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P4.1 | 向量 insert 减少 clone | `src/storage/vector/store/core.rs` | ⬜ | |
| P4.2 | IVF² 连续存储 | `src/storage/vector/ivf2.rs` | ⬜ | |
| P4.3 | `Vec::remove(0)` → `VecDeque` | 多处 | ⬜ | |
| P4.4 | 零拷贝接口路径 | 接口层 | ⬜ | |
| P4.5 | HNSW remove 优化 | `src/storage/vector/hnsw/insert.rs` | ⬜ | |
| P4.6 | ZoneMap 逐列编码优化 | `src/storage/bitcask_backend/insert.rs` | ⬜ | |

### Phase 5：国密 SM9 配对

> **2026-06-20 基线核实**：P5.1-P5.4 全部已实现。代码位于 `src/crypto/sm9/pairing/` 目录（7 文件，~1344 行），非单文件 `pairing.rs`。Plan 8 原状态表过时。

| 步骤 | 任务 | 实际文件 | 状态 | 完成日期 |
|------|------|----------|------|----------|
| P5.1 | G2/Fp2 点模型 | `src/crypto/sm9/g2.rs` (EcPoint2 + ec2_double/add/scalar_mul) | ✅ 已存在 | — |
| P5.2 | twist map 实现 | `src/crypto/sm9/pairing/pairing_helpers.rs` (twist_embed_fp2/fp2_b) | ✅ 已存在 | — |
| P5.3 | tate pairing 实现 | `src/crypto/sm9/pairing/mod.rs` (miller_loop + final_exp) | ✅ 已存在 | — |
| P5.4 | `sm9_pairing_available()` 启用 | 已返回 `true` | ✅ 已存在 | — |

### Phase 6：DBSP 增量物化视图

> **2026-06-20 基线核实**：observe.rs（158 行 ChangeBus）和 observer.rs（~250 行全局回调）并存，materialized_view.rs（[Stub]）为命令式增量。P6.1 DBSP 调研文档不存在。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P6.1 | DBSP Z-set 代数调研 | `docs/` | ⬜ | |
| P6.2 | Observer 模式升级 | `src/storage/observe/` | ⬜（仍为单文件 observe.rs，另有一份 observer.rs 并存） | |

---

## 8.3 验证命令

```bash
# GPU 测试
cargo test --lib gpu
cargo test --test gpu_tests

# 列存 JOIN 测试
cargo test --lib columnar_ops
cargo test --test columnar_join_tests

# 持久化测试
cargo test --test persistence_tests

# 全量回归
cargo test
```

---

## 8.4 阻塞升级路径

> **2026-06-20 更新**：Plan 2/3 已验收通过，不再阻塞。当前唯一阻塞：Plan 5（正交化）。

| 阻塞条件 | 影响 |
|----------|------|
| ~~Plan 2 未完成~~ | ~~SM9 配对修复缺少安全基线~~ → ✅ Plan 2 已关闭 |
| ~~Plan 3 未完成~~ | ~~持久化修复缺少数据正确性基线~~ → ✅ Plan 3 已关闭 |
| Plan 5 未完成 | 列存 JOIN 和 GPU 路径无法接入正交架构 |

---

## 8.5 输出物

- GPU 真实执行路径
- 列存 JOIN 实现
- Saga/Watermark/WAL 持久化修复
- 内存分配优化
- SM9 配对可用
- DBSP Observer 升级
