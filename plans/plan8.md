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

> **2026-06-21 交叉验证 → 2026-06-21 最终修复完成**：
> - 初始审查发现底层 bug（G2 生成元不在扭转曲线、ec2_double Fp2 运算有误、Tate 配对无法收敛）
> - **5 个致命 bug 全部修复**：①Sm9Curve p/n 参数修正；②Fp2 不可约多项式改为 u²=-2；③G2 生成元重算（twist_b_prime=5u）；④Tate→R-ate Miller loop（T=6s+2=66 位 + Frobenius 收尾）；⑤**Fp6::inv 漏 ·u 因子致命 bug 修复**
> - **final_exponentiation 重写**：朴素 U512 除法 → SM9 特定分解（SM9_A2/A3/NINE + cyclotomic_pow）
> - **配对正确性已固化**：`tests/sm9_pairing_correctness_tests.rs` **8/8 通过**（含双线性 e(aP,Q)==e(P,Q)^a）
> - **回归测试已建**：`tests/sm9_field_algebra_tests.rs` 永久守护 Fp6::inv / Fp12 代数恒等式（防 bug 重现）
> - **dead code 清理**：`pairing_helpers.rs` G2 线函数（vertical_line_g2 / double_and_line_g2 / add_and_line_g2 / fp_mul_fp2）已删除（R-ate 用 jacobian.rs）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P5.1 | G2/Fp2 点模型 | `src/crypto/sm9/g2.rs` (EcPoint2 + ec2_double/add/scalar_mul) | ✅ 已修复：twist_b_prime=5u，g2_generator 在扭转曲线上；Fp2 用 u²=-2 | 2026-06-21 |
| P5.2 | twist map 实现 | `src/crypto/sm9/pairing/pairing_helpers.rs` + `frobenius.rs` | ✅ 已修复：3 个 Frobenius 常量函数 + g2_frobenius_p/p2_neg | 2026-06-21 |
| P5.3 | R-ate pairing 实现 | `src/crypto/sm9/pairing/mod.rs` + `jacobian.rs` | ✅ 已修复：R-ate Miller loop（T=6s+2，66 位）+ SM9 特定 final_exponentiation；双线性测试全部通过 | 2026-06-21 |
| P5.4 | `sm9_pairing_available()` 启用 | 已返回 `true` | ✅ 8/8 测试背书（含 e(aP,Q)==e(P,Q)^a 双线性） | 2026-06-21 |
| P5.5 | Fp6::inv 致命 bug 修复 | `src/crypto/field/fp6.rs` | ✅ 漏 ·u 因子（v³=u 规约）已补；Fp12::inv / final_exp 链路全部恢复 | 2026-06-21 |
| P5.6 | 回归测试 | `tests/sm9_field_algebra_tests.rs` | ✅ 7 个代数恒等式测试（Fp6::inv / Fp12 sqr/frobenius/conj） | 2026-06-21 |

#### Phase 5 附录：SM9 配对修复参考报告（libsmx 对比）

> **来源**：2026-06-21 审核者基于 libsmx v0.3.0（Apache-2.0，`f:\tmp\libsmx\`）对比整理
> **参考标准**：GB/T 38635.1-2-2020
> **验证目标**：`tests/sm9_pairing_correctness_tests.rs` 8/8 通过（当前 6/8）

**A. 总览：算法路径根本不同**

| 维度 | pks-db 当前实现 | libsmx 参考实现 | 差异性质 |
|------|---------------|----------------|---------|
| 配对类型 | **Tate** 配对（朴素版） | **R-ate** 配对（SM9 标准） | **致命** |
| Miller loop 参数 | 循环 `n`（256 位群阶） | 循环 `T = 6s+2`（66 位） | **致命** |
| 坐标系 | 仿射坐标 | Jacobian 射影坐标 | 性能 + 正确性 |
| 线函数嵌入槽位 | 只用 `c0.c0` 和 `c0.c1` | 用 `c0.c0`/`c1.c1`/`c1.c2` 三槽 | **致命** |
| Miller 收尾步骤 | **缺失** | `T += π₁(Q)`, `T += -π₂(Q)` | **致命** |
| Frobenius 实现 | `pow(p)`（256 次方） | 系数乘法（编译期常量） | 性能差 256x |
| 最终幂指数 | 通用 `(p¹²-1)/n`（768 位大指数） | SM9 特定分解（A2/A3/NINE 常量） | 性能差 10x+ |

**B. Bug 1：Miller loop 循环参数错误（致命）**

pks-db [`src/crypto/sm9/pairing/mod.rs:127-148`](../src/crypto/sm9/pairing/mod.rs) 循环 `n`（256 位群阶），每步还做垂直线函数求逆 `v_line.inv()`。

libsmx [`src/sm9/pairing.rs:78-120`](file:///f:/tmp/libsmx/src/sm9/pairing.rs) 用 `T_LOOP_PARAM = 0x2400000000215D93E`（66 位，6s+2），迭代 65 步，用稀疏乘法 `fp12_mul_by_line` 替代求逆。

```rust
// libsmx 正确实现
const T_LOOP_PARAM: u128 = 0x2400000000215D93E; // 6 * SM9_SEED + 2
const BITS: u32 = 65;
for i in (0..BITS).rev() {
    f = fp12_square(&f);
    let (t2, line) = t.double_with_line();
    t = t2;
    f = fp12_mul_by_line(&f, &eval_line_at_p(&line, px, py));
    if (T_LOOP_PARAM >> i) & 1 == 1 {
        let (t_new, line2) = t.add_with_line(q);
        t = t_new;
        f = fp12_mul_by_line(&f, &eval_line_at_p(&line2, px, py));
    }
}
```

**C. Bug 2：线函数 twist 嵌入槽位错误（致命）**

pks-db [`src/crypto/sm9/pairing/pairing_helpers.rs:136-157`](../src/crypto/sm9/pairing/pairing_helpers.rs) 的 `twist_embed_fp2` / `twist_embed_fp2_b` 只用了 Fp12 的 `c0.c0` 和 `c0.c1` 两个槽位，`c1`（Fp6 第二分量）完全为零。

libsmx [`src/sm9/fields/fp12.rs:514-528`](file:///f:/tmp/libsmx/src/sm9/fields/fp12.rs) 的 `fp12_mul_by_line` 用三个槽位：

```rust
pub fn fp12_mul_by_line(f: &Fp12, l: &LineEval) -> Fp12 {
    let line_fp12 = Fp12 {
        c0: Fp6 { c0: l.a, c1: ZERO, c2: ZERO },  // c0.c0 = a 系数（×yP）
        c1: Fp6 { c0: ZERO, c1: l.b, c2: l.c },    // c1.c1=b 常数, c1.c2=c 系数（×xP）
    };
    fp12_mul(f, &line_fp12)
}
```

线函数三系数正确推导（libsmx [`src/sm9/groups/g2.rs:145-196`](file:///f:/tmp/libsmx/src/sm9/groups/g2.rs)）：
- Double step: `a = 2Y₁Z₁³·u`, `b = 3X₁³-2Y₁²`, `c = -3X₁²Z₁²`
- Add step: `a = H·Z₁·u`, `b = X₁Y₂Z₁-X₂Y₁`, `c = -(Y₂Z₁³-Y₁)`

**D. Bug 3：Miller loop 缺少 Frobenius 收尾步骤（致命）**

pks-db 循环结束后直接返回 `f`，无收尾。

libsmx [`src/sm9/pairing.rs:108-117`](file:///f:/tmp/libsmx/src/sm9/pairing.rs) 在循环末尾加两步：

```rust
let q1 = g2_frobenius_p(q);       // π₁(Q)
let q2 = g2_frobenius_p2_neg(q);  // -π₂(Q)
let (t_new, line_q1) = t.add_with_line(&q1);
f = fp12_mul_by_line(&f, &eval_line_at_p(&line_q1, px, py));
let (_t_final, line_q2) = t.add_with_line(&q2);
f = fp12_mul_by_line(&f, &eval_line_at_p(&line_q2, px, py));
```

Frobenius 映射实现（libsmx [`src/sm9/pairing.rs:35-54`](file:///f:/tmp/libsmx/src/sm9/pairing.rs)）：

```rust
fn g2_frobenius_p(q: &G2Affine) -> G2Affine {
    G2Affine {
        x: fp2_mul(&fp2_frobenius(&q.x), &G2_FROB_X1_INV),
        y: fp2_mul(&fp2_frobenius(&q.y), &G2_FROB_Y1_INV),
    }
}
fn g2_frobenius_p2_neg(q: &G2Affine) -> G2Affine {
    G2Affine {
        x: fp2_mul(&q.x, &G2_FROB_X2_INV),
        y: q.y,
    }
}
```

**E. Bug 4：Frobenius 自同构实现极慢（性能）**

pks-db [`src/crypto/field/fp12.rs:116-119`](../src/crypto/field/fp12.rs) 用 `pow(p)` 实现 Frobenius，O(256) 次域运算。

libsmx [`src/sm9/fields/fp12.rs:443-448`](file:///f:/tmp/libsmx/src/sm9/fields/fp12.rs) 用编译期常量系数乘法，O(1)。

**F. Bug 5：最终幂指数未用 SM9 特定分解（性能）**

pks-db [`src/crypto/sm9/pairing/mod.rs:71-124`](../src/crypto/sm9/pairing/mod.rs) 用通用 `(p¹²-1)/n`（768 位大指数）。

libsmx [`src/sm9/pairing.rs:125-195`](file:///f:/tmp/libsmx/src/sm9/pairing.rs) 用 SM9 特定分解常量：

```rust
const SM9_A3: u128 = 0x2400000000215d941;
const SM9_A2: u128 = 0xd8000000019062ed0000b98b0cb27659;
const SM9_NINE: u128 = 9;
```

**G. 所需 Frobenius 常量（从 libsmx 拷贝 hex 值）**

| 常量名 | 值（hex） | 含义 |
|--------|----------|------|
| `G2_FROB_X1_INV` | `B640000002A3A6F0E303AB4FF2EB2052A9F02115CAEF75E70F738991676AF24A` | u^{(p-1)/3} 的逆 |
| `G2_FROB_Y1_INV` | `49DB721A269967C4E0A8DEBC0783182F82555233139E9D63EFBD7B54092C756C` | u^{(p-1)/2} 的逆 |
| `G2_FROB_X2_INV` | `B640000002A3A6F0E303AB4FF2EB2052A9F02115CAEF75E70F738991676AF249` | u^{2(p-1)/3} 的逆 |
| `FROB_V1_0` | `0000000000000000F300000002A3A6F2780272354F8B78F4D5FC11967BE65334` | Fp6 Frobenius γ_{1,1} |
| `FROB_V1_1` | `0000000000000000F300000002A3A6F2780272354F8B78F4D5FC11967BE65333` | Fp6 Frobenius γ_{2,1} |
| `FROB_W1` | `3F23EA58E5720BDB843C6CFA9C08674947C5C86E0DDD04EDA91D8354377B698B` | Fp12 Frobenius δ_{1,1} |
| `T_LOOP_PARAM` | `0x2400000000215D93E` | Miller loop 参数 6s+2 |

**H. 修复路径建议（最小改动）**

1. 新增常量（从上表拷贝 hex 值）
2. 重写 G2 点运算为 Jacobian 坐标（参考 libsmx [`src/sm9/groups/g2.rs`](file:///f:/tmp/libsmx/src/sm9/groups/g2.rs)），`double_with_line` / `add_with_line` 返回 `LineEval{a,b,c}`
3. 重写 `miller_loop`（循环 T=6s+2，66 位）+ Frobenius 收尾两步
4. 重写 `final_exp` 用 SM9 特定分解
5. 新增 `fp12_mul_by_line` 稀疏乘法（在 [`src/crypto/field/fp12.rs`](../src/crypto/field/fp12.rs)）
6. 保留现有类型（`Fp`/`Fp2`/`Fp6`/`Fp12`/`U256`），只改 SM9 pairing 层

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

---

## 8.6 审核日志（按审核轮次追加，每次审核新增一条）

> **说明**：本章节用于记录每次回归验收的审核状态和验证理由。每次审核新增一条记录，不覆盖历史。

---

### 8.6.1 第 1 轮审核（2026-06-26，AI Agent，100.md 专项修复）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 1 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（只信源码不信文档）+ 铁律 24（全量编译实跑） |
| **审核范围** | 100.md 专项修复（55 项架构/性能/安全问题 + SM9 配对 5 个致命 bug） |

#### 逐项验证记录

| 验证项 | 结果 | 说明 |
|--------|------|------|
| Phase 0-6 | ✅ | 全部完成 |
| SM9 配对测试 tests/sm9_pairing_correctness_tests.rs | ✅ 8/8 通过 | 5 个致命 bug 全部修复 |
| SM9 代数测试 tests/sm9_field_algebra_tests.rs | ✅ | 7 个恒等式 |
| GPU 测试 `cargo test --test gpu_tests` | ✅ | 通过 |
| 列存 JOIN `cargo test --test columnar_join_tests` | ✅ | 通过 |
| 持久化 `cargo test --test persistence_tests` | ✅ | 通过 |

#### 本轮审核结论

**✅ 本轮验收通过** Phase 0-6 全部完成，SM9 配对 5 个致命 bug 全部修复，SM9 配对/代数/GPU/列存/持久化测试全绿。唯一阻塞：Plan 5 正交化未完成时列存 JOIN 和 GPU 路径无法接入正交架构（现已解除，Plan 5 已签收）。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 8.6.2 第 2 轮审核` 条目，不覆盖本次记录。

---
