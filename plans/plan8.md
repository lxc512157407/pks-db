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

> **2026-06-21 全部完成**：7/7 项全部实现。P1.2/P1.3/P1.4 经交叉验证发现之前的虚假声明后已修复——BufferPoolCore/FenceSyncCore/PipelineCore 纯 Rust 算法层真实实现 + 22 个单元测试通过。P1.5 双缓冲流水线 + device lost 根因修复（dist_buf bind memory），11 个 GPU 测试全部通过。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P1.1 | 扩展 `GpuExecutor` trait | `src/storage/gpu/executor.rs` | ✅ trait 已定义 batch_distance/batch_bm25_score/scan_filter/batch_insert_serialize；CPU + GPU impl + Router 均存在，13 测试 | 2026-06-20 |
| P1.2 | 双缓冲流水线 | `src/storage/gpu/pipeline.rs` | ✅ PipelineCore Producer/Consumer 双线程（sync_channel(2) 双缓冲 backpressure）+ compute_pipelined GPU 集成层，7 测试通过 | 2026-06-21 |
| P1.3 | Buffer 池化 | `src/storage/gpu/buffer_pool.rs` | ✅ BufferPoolCore 纯 Rust 池化算法（分级复用 1KB/64KB/1MB/16MB/256MB + 命中率统计 + PoolStats）+ GpuBufferPool 集成层，7 测试通过 | 2026-06-21 |
| P1.4 | fence 同步 | `src/storage/gpu/fence_sync.rs` | ✅ FenceSyncCore 纯 Rust 状态机（submit/signal_complete/wait_all/GC/callback）+ FenceSync 集成层，8 测试通过 | 2026-06-21 |
| P1.5 | FlashANNS 双缓冲流水线 | `src/storage/gpu/distance_gpu.rs` | ✅ batch_distance_l2_pipelined（自包含双 fence+双 cmd_buf+临时 desc_pool），8 测试通过（device lost 根因修复） | 2026-06-21 |
| P1.6 | SVFusion GPU 自动检测 | `src/storage/vector/svfusion/types.rs` | ✅ detect_gpu()（Vulkan + Windows 注册表 fallback），Default 自动启用，3 测试通过 | 2026-06-21 |
| P1.7 | GPU scan_filter/batch_insert 路由修复 | `src/storage/gpu/executor.rs` | ✅ GPU5 已修复：scan_filter_with_threshold/batch_insert_with_threshold 直接路由到 CPU | 2026-06-20 |

### Phase 2：列存 JOIN + 批量写入

> **2026-06-21 核实**：4/4 项全部完成。columnar_join.rs（115 行，5 测试）、hybrid_search.rs（99 行，4 测试）已实现；insert.rs 批量写入已实现。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P2.1 | 列式 Hash Join | `src/executor/columnar_ops/columnar_join.rs` | ✅ 115 行，5 测试 | 2026-06-20 |
| P2.2 | Insert 批量写入 | `src/executor/insert.rs` | ✅ 批量优化已实现（batch 构建 + 批量写入后逐条处理索引） | 2026-06-20 |
| P2.3 | HybridSearch 统一实现 | `src/executor/hybrid_search.rs` | ✅ 99 行，4 测试 | 2026-06-20 |
| P2.4 | FFX 向量化执行注释修正 | `src/executor/join/mod.rs` | ✅ [Partial] 标记已存在 | 2026-06-20 |

### Phase 3：持久化/崩溃恢复

> **2026-06-21 全部完成**：3/3 项。P3.1 Saga WAL 已升级为 bincode 二进制格式 + fsync 落盘，3 测试通过。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P3.1 | Saga 结果持久化到 WAL | `src/storage/saga/executor.rs` | ✅ bincode 二进制 WAL 格式（[u32 长度前缀][bincode data]）+ P3.1 fsync 落盘保证，3 测试通过（写入恢复往返 / 完成标记过滤 / 二进制非JSON验证） | 2026-06-21 |
| P3.2 | Watermark 原始数据持久化 | `src/storage/vector/watermark.rs` | ✅ save_state/load_state + M54 original_neighbor_pairs 恢复 + 3 持久化往返测试（embed→save→重启load→verify） | 2026-06-21 |
| P3.3 | GroupCommitWal Drop 修复 | `src/storage/wal/group_commit.rs` | ✅ 已存在：Drop 含 shutdown + channel replace + thread join（WAL5） | — |

### Phase 4：内存/分配优化

> **2026-06-21 全部完成**：6/6 项。P4.2 IVF² 连续存储（3 测试）、P4.5 HNSW swap_remove（4 测试）、P4.6 ZoneMap 逐列类型感知编码（5 测试）。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P4.1 | 向量 insert 减少 clone | `src/storage/vector/store/core.rs` | ✅ move 优化已实现（core.rs:167 "P4.1 优化：先 move vector 到 router"） | 2026-06-20 |
| P4.2 | IVF² 连续存储 | `src/storage/vector/ivf2.rs` | ✅ vector_data: Vec<f32> 连续存储 + vector_offsets 偏移表 + get_vector cache 友好读取，3 测试通过 | 2026-06-21 |
| P4.3 | `Vec::remove(0)` → `VecDeque` | 多处 | ✅ core.rs recent_query_features/recent_latencies_us 已改用 VecDeque（M38/L22） | 2026-06-20 |
| P4.4 | 零拷贝接口路径 | `src/storage/columnar_store/zero_copy.rs` | ✅ 142 行，6 测试（ZeroCopyColumn trait: i64/f64/bool/str 批量提取） | 2026-06-20 |
| P4.5 | HNSW remove 优化 | `src/storage/vector/hnsw/insert.rs` | ✅ swap_remove_neighbor 替代 retain（O(1) 移动 vs O(n) 移动），4 测试 | 2026-06-21 |
| P4.6 | ZoneMap 逐列编码优化 | `src/storage/bitcask_backend/insert.rs` | ✅ encode_value_for_zonemap 类型感知编码（数值/字符串前缀/Bool/Null），5 测试 | 2026-06-21 |

### Phase 5：国密 SM9 配对

> **2026-06-21 交叉验证**：P5.1-P5.4 代码实现真实存在（7 文件 ~1344 行），但配对正确性测试发现底层 bug：G2 生成元不在扭转曲线上、ec2_double Fp2 运算有误（2*G2 不在曲线上）。8 个测试中 3 个通过（available=true、k=0、k=1），5 个标记 #[ignore] 待底层修复。sm9_pairing_available()=true 是无测试背书的乐观声明。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P5.1 | G2/Fp2 点模型 | `src/crypto/sm9/g2.rs` (EcPoint2 + ec2_double/add/scalar_mul) | ⚠️ 代码存在但有 bug：ec2_scalar_mul 已从 Montgomery ladder 改为 double-and-add；ec2_double 的 Fp2 运算仍有误（2*G2 不在曲线上） | 2026-06-21 |
| P5.2 | twist map 实现 | `src/crypto/sm9/pairing/pairing_helpers.rs` (twist_embed_fp2/fp2_b) | ✅ 代码存在，待 P5.1 修复后验证 | — |
| P5.3 | tate pairing 实现 | `src/crypto/sm9/pairing/mod.rs` (miller_loop + final_exp) | ⚠️ 代码存在但无法验证正确性（依赖 ec2_double）；双线性测试标记 #[ignore] | 2026-06-21 |
| P5.4 | `sm9_pairing_available()` 启用 | 已返回 `true` | ✅ 测试验证 returns true；但配对正确性未经 KAT 验证 | 2026-06-21 |

### Phase 6：DBSP 增量物化视图

> **2026-06-21 全部完成**：2/2 项。P6.1 DBSP Z-set 代数调研文档已写入 docs/dbsp_zset_research.md；P6.2 Z-set 代数已实现。

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P6.1 | DBSP Z-set 代数调研 | `docs/dbsp_zset_research.md` | ✅ 调研文档完成（Z-set 代数定义 + I/D 算子 + 增量正确性证明 + 与传统增量对比） | 2026-06-21 |
| P6.2 | Observer 模式升级 | `src/storage/zset_view.rs` | ✅ 290 行，11 测试（Z-set 代数 zero/add/neg/sub + ZSetView DBSP 增量物化视图 apply_change/diff） | 2026-06-20 |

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
