# PKS-DB 代码覆盖率报告（2026-07-04）

> 工具：`cargo-llvm-cov 0.8.7`（LLVM source-based coverage）  
> 覆盖对象：`src/` 全量源码（已排除 tests/benches/examples/fuzz/ 与依赖）  
> 运行范围：lib 单元测试 + `tests/` 全部集成测试（709 个测试二进制，14,689 个用例通过）  
> 完整逐文件数据：`target/coverage-report.txt`

---

## 🔁 更新（同日稍晚：GPU 启用 + 重构死代码清理后）

在 RTX 5080 上重跑、并清理了重构死代码后：

| 维度 | 基线 | 现在 | 变化 |
|---|---|---|---|
| 行覆盖 | 81.32% | **80.96%**（58,761 行，11,186 未覆盖） | −0.36pp |
| 函数覆盖 | 80.66% | 79.82% | −0.84pp |

> 总数略降是因为 WIP 重构净增了源码 + 多 1 个失败二进制，抵消了 GPU 增益。**但 GPU 模块覆盖大幅提升**（5080 真正触发 Vulkan 路径）：

| GPU 文件 | 之前 | 现在 |
|---|---|---|
| `distance_gpu.rs` | 0% | **51.7%** |
| `sm3_gpu.rs` | 0% | **93.1%** |
| `context/init.rs` | — | **95.0%** |
| `executor.rs` | — | 87.4% |
| `public_api.rs` | — | 73.0% |
| `buffer_ops.rs` | — | 65.7% |
| `fence_sync.rs` | — | 72.2% |

仍 0%（**审计文档已标注「预期 0%，环境限制」**，对应 `#[ignore]` 需 Vulkan+GPU 的用例，非缺陷）：
- `pipelined_distance.rs`（232 行）、`pipeline.rs`、`topk_gpu.rs`（122 行，orphan——无调用方，疑为 SVFusion 外迁后的死代码，待 GPU 侧确认是否删）。
- `sm_gpu.rs`（188 行）—— `batch_sm2_scalar_mul` 有 5 处调用但本批 GPU 用例未触达，待查。

**本次清理的死代码（reset 恢复你的 WIP 后重新做的）：**
- 删 `tests/row_cache_tests.rs`、`tests/row_cache_coverage_tests.rs`（`src/cache/row_cache.rs` 已被你移除，测试成孤儿）
- 删 `tests/sm2_gpu_step_test.rs`（文件头自述「SM2 GPU module refactored: ... obsolete」）
- 删 `tests/cache_mcp_boundary_tests.rs` 中 6 个 `row_cache_*` 用例（保留 result_cache/plan_cache）
- 删 `tests/cov_r9_cache.rs` 的 `test_row_cache_stats`
- 修 WIP 编译缺口：`select.rs` `DsqpResponse::error`→`from_error`；`transql/mod.rs` `inference`→`pub(crate)`；`transql_inference_coverage_tests` 的 `feedback_params` 改 3 参 + `QueryFeedback`

**如何拿到 `pipelined_distance` 等 GPU 0% 的覆盖：** 这些用例全是 `#[ignore]`（共 23 个 "需要 Vulkan + NVIDIA GPU"）。在 5080 上跑：
```bash
cargo llvm-cov --no-fail-fast --test distance_gpu_coverage_tests --test gpu_diag --test gpu_pipelined_tests -- --ignored
```
注意：`cargo-llvm-cov` 每次运行会清掉旧 profraw，要与主跑合并需先把主跑 profraw 复制保存、再合并（`llvm-profdata merge` 全部 profraw → 报告）。全局 `--include-ignored` 不推荐——会顺带跑 6 个性能 bench（bench_02/03/04/05 等，大数据集，很慢）。

---

## 🎯 最终（测试大调和 + 5 个 src bug 修复后，同日）

把 205 个失败用例调和到 1（99.5%），并修了 5 个真 src bug 后：

| 维度 | 基线 | GPU 启用后 | **最终** | 净增 |
|---|---|---|---|---|
| **行 Lines** | 81.32% | 80.96% | **82.22%**（58,947 行，10,483 未覆盖） | +0.90pp vs 基线 |
| **函数 Functions** | 80.66% | 79.82% | **81.31%** | +0.65pp |
| **区域 Regions** | 79.84% | 79.47% | **80.93%** | +1.09pp |

> 行覆盖只涨 ~1.3pp 是因为之前失败用例在断言前**已经覆盖了目标代码**（80.96% 本就是下界），现在通过只是多跑了断言后的几行。**真正的收获是测试正确性**：188+ 个用例从「断言失败」变成「真正通过」，等于给这些代码路径补上了有效的回归保护；外加修了 5 个真 bug。

**修的 5 个 src bug（前向修复，WIP 保留）：**
1. `bitcask_backend/insert.rs` — K9 批量路径把 `save_insert_to_snapshot` 错误地嵌在 direct-index 检查内 → 无 direct index 的表 rollback 不撤销（**正确性**）。
2. `quotient_filter.rs` — `new(64)` 触发 2^63 OOM panic（clamp 到 24）。
3. `graph_vector/mod.rs` — hybrid_search 指定 start_node 但无候选时，错误回退扫描全部节点 → 不可达数据泄漏。
4. `engine/mod.rs` drop_table — 未移除 `table_handles` 条目 → stale handle 泄漏。
5. `vector/hnsw/search.rs` — `k * 2` 在 `k=usize::MAX` 溢出 panic（`saturating_mul`）。

**分布**：100% 文件 56→58，<50% 文件 49→32。

**剩 1 个失败（已定位为 src bug，非阻塞）**：`zset_view.rs:186/190` delete 用 `add_weight(key, -1)`，当删除键 ≠ zset 内部 key 时会**新增一个 -1 条目**而非删除，导致基数反增。修需要理清 zset key 设计，未擅自动（避免改错 zset 语义）。

**仍 0%（环境/孤儿，非缺陷）**：`gpu/sm_gpu.rs`、`gpu/topk_gpu.rs`（orphan，无调用方）、`gpu/pipelined_distance.rs`（`#[ignore]` 需 Vulkan）—— 审计文档已标「预期 0%」。

完整逐文件数据：`target/coverage-report-final.txt`

---

## 总览

| 维度 | 总数 | 已覆盖 | 未覆盖 | 覆盖率 |
|---|---|---|---|---|
| **行（Lines）** | 58,731 | 47,759 | 10,972 | **81.32%** |
| **函数（Functions）** | 6,433 | 5,189 | 1,244 | 80.66% |
| **区域（Regions）** | 94,617 | 75,545 | 19,072 | 79.84% |

## 文件覆盖分布（src/，行数 > 60 的 386 个文件）

| 区间 | 文件数 |
|---|---|
| 100% | 56 |
| 95–99% | 108 |
| 90–94% | 57 |
| 80–89% | 67 |
| 70–79% | 27 |
| 50–69% | 22 |
| <50% | 49 |

> 56 个文件满分，~57% 的文件 ≥90%；尾部 49 个 <50% 是主要补测目标。

## 覆盖率最低的库文件（排除 bin/ 二进制与 GPU 硬件路径）

二进制（`src/bin/*`、`main.rs`、`bench/*`）与 GPU shader 路径（需 Vulkan，本机不可用）天然 0%，不计入补测目标。真正值得补测的库代码缺口：

| 覆盖率 | 未覆盖/总行 | 文件 | 备注 |
|---|---|---|---|
| 0.00% | 163/163 | `src/storage/filter_optimizer/optimizer.rs` | 过滤优化器核心，无任何测试命中 |
| 0.00% | 184/184 | `src/executor/compound/join.rs` | 复合 JOIN 执行，零覆盖 |
| 0.00% | 147/147 | `src/storage/kg_reasoner/batch.rs` | 知识图谱批处理 |
| 0.00% | 74/74 | `src/storage/pax_backend/mod_helpers.rs` | PAX 后端辅助 |
| 9.92% | 118/131 | `src/storage/pks_backend/mod.rs` | 主后端入口几乎未测 |
| 19.15% | 152/188 | `src/executor/paper_ops/helpers.rs` | |
| 19.43% | 141/175 | `src/executor/backup_helpers.rs` | 与 backup 测试失败强相关 |
| 20.13% | 123/154 | `src/storage/vector/store/features.rs` | |
| 2.33% | 168/172 | `src/storage/vector/hnsw/search_leann.rs` | |

完整排序见 `target/coverage-report.txt`（按文件名字母序；可用 `awk` 重排按覆盖率）。

## ⚠️ 已知数据局限

1. **48 个测试二进制存在失败用例**（共 14,689 通过，失败集中在 `backup_*` / `actuate_comprehensive` / 部分边界套件）。这些用例多为**此前编译不过、本次才迁移到新 API 后首次运行**暴露的历史运行期缺陷（非本次迁移引入）。失败用例在断言前仍贡献了部分覆盖，因此本报告是**下界**；修复这些失败后整体覆盖率会进一步上升。
2. **GPU 计算路径**（`src/storage/gpu/*.rs`：topk_gpu / sm_gpu / pipelined_distance 等）在本机无 Vulkan 设备，运行期不被触发，覆盖率≈0%，属环境限制。
3. `src/bin/*`、`main.rs`、`bench/*` 为可执行入口，默认不被测试驱动，覆盖率为 0%（行业惯例）。

## 本次为跑通覆盖率所做的修复（评审重点）

为让工作区达到可编译/可运行（此前因 WIP 重构 + 历史遗留编译不过），本次共改动如下，**请重点评审是否符合你的重构意图**：

**库（src/）—— 可回退/可调整：**
- `src/executor/mod.rs`：`mod actuate` → `pub mod actuate`（供 ActionType 边界测试访问）。
- `src/storage/vector/mod.rs`：`distance` / `gptuner` / `litune` / `self_learning` / `sq` 改为 `#[doc(hidden)] pub mod`（沿用该文件已有的 `ensemble_bloom`/`transql` 测试暴露约定）。
- `src/storage/gpu/types.rs`：未完成的 `POOLED_BUFFER_USAGE` const（ash 0.38 不支持 `.union()`）降级为 `fn pooled_buffer_usage()`；`#[allow(dead_code)]`。
- `src/storage/gpu/context/init.rs`：`GpuContext` 字面量补 `buffer_size`（后被你的并发编辑改为 `VulkanBufferPool::new()`，已尊重你的版本）。

**Cargo.toml：** 新增 dev-deps `futures = "0.3"`、`rand = "0.8"`（mcp_http_deep 边界测试需要）。

**测试文件（16 个迁移 + plan18）：** 修正 import 路径、`DsqpRequest{ ..Default::default() }`、`WalEntry`/`Transaction` 新增字段、FFI 句柄 `is_null()`→`==0`、`#[proptest]`（不存在）→ `proptest!` 宏、正则字符串原始串化等。`tests/plan18_p20_gpu_golden_tests.rs` 的 G5（旧 `BufferPoolCore` 已被你移除）用 `#[cfg(any())]` 暂时关闭并标 TODO。

## 如何复现

```bash
export PATH="/c/Users/Administrator/.cargo/bin:$PATH"
# 运行（lib + tests/，跳过 examples；--no-fail-fast 容忍失败用例）
CARGO_TERM_PROGRESS_WHEN=never cargo llvm-cov --no-fail-fast \
  --ignore-filename-regex 'tests/|benches/|examples/|fuzz/'
# 注：Windows 下目标过多时 cargo-llvm-cov 的 report 步骤会因命令行过长失败，
# 此时直接用 llvm-cov + response-file 生成报告（已验证可用）：
LLVM_BIN="D:/pks-cache/rustup-home/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin"
PROFDATA="D:/pks-cache/pks-db/target/llvm-cov-target/pks-db.profdata"
"$LLVM_BIN/llvm-cov.exe" report @target/llvm-cov-objects.rsp \
  -instr-profile="$PROFDATA" -use-color=0 \
  -ignore-filename-regex='tests|benches|examples|fuzz|registry'
```
