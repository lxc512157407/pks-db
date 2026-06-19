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

| 步骤 | 任务 | 问题编号 | 状态 | 完成日期 |
|------|------|----------|------|----------|
| P0.1 | Benchmark 数字宽松标记 | B1-B10 | ✅ | 2026-06-19 |
| P0.2 | 论文引用加 `[Full]/[Partial]/[Stub]` 标记 | A2/A3/A5 | ✅ | 2026-06-19 |
| P0.3 | RowCache 标注备用模块 | D1 | ✅ | 2026-06-19 |
| P0.4 | HybridSearcher 统一或移除 | D3 | ⚠️ 部分完成：已标注备用实现，统一留待 Phase 2 | 2026-06-19 |
| P0.5 | DABS 自适应束搜索说明 | A5 | ✅ | 2026-06-19 |

### Phase 1：GPU 执行抽象层

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P1.1 | 扩展 `GpuExecutor` trait | `src/storage/gpu/executor.rs` | ⬜ | |
| P1.2 | 双缓冲流水线 | `src/storage/gpu/pipeline.rs` | ⬜ | |
| P1.3 | Buffer 池化 | `src/storage/gpu/buffer_pool.rs` | ⬜ | |
| P1.4 | fence 同步 | `src/storage/gpu/fence_sync.rs` | ⬜ | |
| P1.5 | FlashANNS 真实分块加载 | `src/storage/gpu/distance_gpu.rs` | ⬜ | |
| P1.6 | SVFusion 真实 GPU 路径 | `src/storage/vector/svfusion/engine.rs` | ⬜ | |
| P1.7 | GPU scan_filter/batch_insert 路由修复 | `src/storage/gpu/executor.rs` | ⬜ | |

### Phase 2：列存 JOIN + 批量写入

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P2.1 | 列式 Hash Join | `src/executor/columnar_ops/columnar_join.rs` | ⬜ | |
| P2.2 | Insert 批量写入 | `src/executor/insert.rs` | ⬜ | |
| P2.3 | HybridSearch 统一实现 | `src/executor/hybrid_search.rs` | ⬜ | |
| P2.4 | FFX 向量化执行注释修正 | `src/executor/join/mod.rs` | ⬜ | |

### Phase 3：持久化/崩溃恢复

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P3.1 | Saga 结果持久化到 WAL | `src/storage/saga/executor.rs` | ⬜ | |
| P3.2 | Watermark 原始数据持久化 | `src/storage/vector/watermark.rs` | ⬜ | |
| P3.3 | GroupCommitWal Drop 修复 | `src/storage/wal/group_commit.rs` | ⬜ | |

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

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P5.1 | G2/Fp2 点模型 | `src/crypto/sm9/pairing.rs` | ⬜ | |
| P5.2 | twist map 实现 | `src/crypto/sm9/pairing.rs` | ⬜ | |
| P5.3 | tate pairing 实现 | `src/crypto/sm9/pairing.rs` | ⬜ | |
| P5.4 | `sm9_pairing_available()` 启用 | `src/crypto/sm9/pairing.rs` | ⬜ | |

### Phase 6：DBSP 增量物化视图

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P6.1 | DBSP Z-set 代数调研 | `docs/` | ⬜ | |
| P6.2 | Observer 模式升级 | `src/storage/observe/` | ⬜ | |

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

| 阻塞条件 | 影响 |
|----------|------|
| Plan 2 未完成 | SM9 配对修复缺少安全基线 |
| Plan 3 未完成 | 持久化修复缺少数据正确性基线 |
| Plan 5 未完成 | 列存 JOIN 和 GPU 路径无法接入正交架构 |

---

## 8.5 输出物

- GPU 真实执行路径
- 列存 JOIN 实现
- Saga/Watermark/WAL 持久化修复
- 内存分配优化
- SM9 配对可用
- DBSP Observer 升级
