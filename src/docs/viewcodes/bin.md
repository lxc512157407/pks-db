# bin 模块审核报告

> 审核基线：AUDIT-SOP.md
> 审核日期：2026-08-07
> 审核范围：`src/bin/` 全部 18 个文件
> 审核方法：逐文件精读 + grep 跨文件重复代码检测

---

## 0. 范围与基线

### 0.1 模块职责

`src/bin/` 是 PKS-DB 的可执行二进制入口集合：
- **性能基准测试**：`benchmark.rs`（v3.7 binary optimization benchmark）、`bench_v38.rs`、`bench_vector.rs`、`sm_crypto_benchmark.rs`、`sm2_solinas_bench.rs`、`sm3_sm4_perf_test.rs`、`sm4_avx2_ct_bench.rs`、`sm4_sbox_bench.rs`、`sm9_benchmark.rs`
- **向量引擎对比**：`quick_bench.rs`、`test_10k.rs`、`test_real_data.rs`、`test_multi_engine.rs`
- **真实数据测试**：`test_real_data.rs`
- **占位/调试**：`test_output.rs`

### 0.2 生产接线

**无。** 所有 bin 文件均为独立可执行程序，不参与生产库路径。

验证：
- `grep "benchmark.rs\|quick_bench" src/lib.rs src/engine/ src/executor/` → 零命中

### 0.3 审计重点

- 代码重复（benchmark.rs 与 src/bench/ 大量重复）
- 硬编码路径
- 随机数生成器质量
- 死代码/占位符

---

## 1. 保留勿动（已验证正确）

**无。** 本模块全部为测试/基准代码，无生产关键实现需要保留。

---

## 2. 必须修 (🔴)

**无。**

本模块不参与生产路径。

---

## 3. 应该修 (🟠)

### 🟠-1 `benchmark.rs` 与 `src/bench/` 代码重复 + 结构差异

**file:line**：
- `src/bin/benchmark.rs:16-74` 与 `src/bench/benchmark_core.rs:13-119`（BenchSuite / record / write_report 结构重复但实现有差异）
- `src/bin/benchmark.rs:77-95` 与 `src/bench/benchmark_data.rs:66-85`（fmt_size / fmt_ops 完全重复）
- `src/bin/benchmark.rs:97-142` 与 `src/bench/benchmark_data.rs:92-114`（rand_simple / rand_i64 / rand_f64 **名称相同但实现不同**）
- `src/bin/benchmark.rs:3`（注释"完整模块 benchmark 已迁移到 src/bench/"但自身仍重复实现）

**现象**：`benchmark.rs` 文件头注释声称"完整模块 benchmark 已迁移到 src/bench/benchmark_*.rs；此历史 bin 只保留仍被调用的二进制优化测试"，但实际**重新实现了** BenchSuite、随机数生成器等核心基础设施，且通过 `include!("../bench/bench_binary_impl.rs")` 和 `include!("../bench/bench_report_impl.rs")` 引入了 `src/bench/` 中已标记为"兼容占位"的文件。

**100% 复核修正**：
1. **`rand_*` 并非完全重复**：`benchmark.rs:108-130` 使用 `AtomicU64` 状态的 Xorshift-like LCG（线程安全、状态连续）；`benchmark_data.rs:92-114` 使用每次调用基于 `SystemTime` 播种的独立 LCG（非原子、无状态连续性）。两处 `rand_f64` 公式相同，但底层 `rand_i64` 实现不同。
2. **`TestRow` 结构体不同**：`benchmark.rs:16` 是 `struct TestRow;`（单元结构体，0 字段）；`benchmark_data.rs:10-17` 是 5 字段结构体（`id, name, score, age, city`）。`benchmark.rs` 的 `load_test_data`（`:18-28`）读取文件但所有字段被丢弃，仅 `data.len()` 被使用。
3. **`BenchSuite::record` 精度不同**：`benchmark.rs:55-62` 用 `as_nanos()` 实现亚毫秒精度；`benchmark_core.rs:32` 用 `as_millis()`。亚毫秒操作用后者返回 `0.0 ops/s`。
4. **`BenchSuite::new` 行为不同**：`benchmark.rs:45-51` 消费 `data` 参数后丢弃，仅存 `total_rows`；`benchmark_core.rs:20-28` 将 `data` 存入结构体。
5. **行号引用错误**：审计初稿称 `benchmark.rs:18` 包含迁移注释，实际注释在 `:3`，`:18` 是 `fn load_test_data`。

**验证门**：
- 反证尝试：grep `struct BenchSuite` 在 src/bin/benchmark.rs → :39-42 重新定义
- 反证尝试：grep `struct BenchResult` 在 src/bin/benchmark.rs → :30-37 重新定义
- **反证失败，结论保留。**

**影响面**：🟠 高。维护者需在两个位置同步修改：`src/bench/benchmark_core.rs` 和 `src/bin/benchmark.rs`。任何一方修改另一方不跟进会导致行为不一致。

**修复方向**：
- 选项 A（推荐）：将 `benchmark.rs` 改为 thin wrapper，`use pks_db::bench::*;` 调用 `src/bench/` 的共享实现
- 选项 B：删除 `benchmark.rs`，功能已完全被 `src/bench/benchmark_binary.rs` 覆盖

---

### 🟠-2 `test_10k.rs` 与 `test_real_data.rs` 的 `load_test_data` 行为不同

**file:line**：
- `src/bin/test_10k.rs:7-29`
- `src/bin/test_real_data.rs:7-36`

**现象**：两个文件都定义了 `load_test_data(path: &str, limit: usize) -> Vec<(u64, Vec<f32>)>`，但行为不同：
- `test_10k.rs:17-20` 忽略 JSON 中的 `"vector"` 字段，用 `(id, score)` 通过 `sin()` 函数**生成** 128 维合成向量
- `test_real_data.rs:19-26` 读取 JSON 中的 `"vector"` 数组，保留真实维度

**100% 复核修正**：初稿称"实现几乎相同"。实际行为不同：`test_10k.rs` 是合成数据生成器，`test_real_data.rs` 是真实数据加载器。两者不是 drop-in 替换。

**验证门**：
- 反证尝试：逐行对比两文件 load_test_data → test_10k.rs 无 `item.get("vector")`，用 `(0..128).map(...).collect()` 生成
- **反证成立：两函数行为不同，不属于重复代码，应分别审计。**

**影响面**：🟡 低。两个 bin 独立运行，不互相调用。

---

### 🟠-3 `test_multi_engine.rs` 与 `quick_bench.rs` / `bench_common.rs` 功能重叠

**file:line**:
- `src/bin/test_multi_engine.rs:1-178`（完整 HNSW + IVF-PQ + GPU 对比）
- `src/bin/quick_bench.rs:1-27`（调用 bench_common 的简化版本）
- `src/bin/bench_common.rs:1-148`（run_hnsw_bench / run_ivf_pq_bench / print_comparison）

**现象**：三个文件实现同一目标（HNSW vs IVF-PQ 性能对比），但 `test_multi_engine.rs` 内联了全部逻辑，`quick_bench.rs` 调用 `bench_common` 共享函数。`test_real_data.rs` 也调用了 `bench_common`。

**验证门**：
- 反证尝试：grep `run_hnsw_bench` 在 src/bin/ → 仅 `bench_common.rs` 定义 + `quick_bench.rs` 和 `test_real_data.rs` 调用
- 反证尝试：grep `VectorStore::new` 在 test_multi_engine.rs → 内联实现，不调用 bench_common
- **反证失败，结论保留。**

**影响面**：🟠 中。三个入口点行为可能随时间漂移（test_multi_engine.rs 内联版本 vs bench_common 共享版本）。

---

## 4. 可以修 (🟡)

### 🟡-1 `bench_common.rs` 的 `#[allow(dead_code)] fn main() {}`

**file:line**: `src/bin/bench_common.rs:146-147`

```rust
#[allow(dead_code)]
fn main() {}
```

**现象**：`bench_common.rs` 被 `mod bench_common;` 引入为模块，但 cargo bin 发现规则仍将其视为独立 bin（`src/bin/*.rs` 每个文件一个 bin）。为避免链接错误，保留空 `main()`。

**验证门**：
- 反证尝试：grep `mod bench_common` 在 src/bin/ → `quick_bench.rs:2` 和 `test_real_data.rs:2`
- **反证失败，结论保留。**

**影响面**：🟡 低。 harmless，但结构 awkward。

---

### 🟡-2 硬编码测试数据路径 + 空数据 panic

**file:line**：
- `src/bin/benchmark.rs:19`：`"test_data_500w.txt"`
- `src/bin/test_multi_engine.rs:34`：`"test_data_10w.json"`
- `src/bin/test_real_data.rs:8`：`expect("无法打开数据文件")`
- `src/bin/test_multi_engine.rs:39`：`let dim = data[0].1.len();`（无 `data.is_empty()` guard）
- `src/bin/test_real_data.rs:47`：`let dim = data[0].1.len();`（无 `data.is_empty()` guard）

**现象（100% 复核更新）**：初稿仅记录硬编码路径。复核发现两处相同严重度的空数据 panic：
- `test_multi_engine.rs:39`：若 JSON 文件为空或解析 yields 0 有效项，`data[0]`  panic
- `test_real_data.rs:47`：同上，无空数组 guard

此外 `test_real_data.rs:47` 未验证向量维度一致性（不同 item 的 `"vector"` 数组长度不同时，`data[0].1.len()` 作为 `dim` 不准确）。

**验证门**：
- 反证尝试：grep `data\[0\]` 在 src/bin/ → 两处均无前置 `if data.is_empty()`
- **反证失败，结论保留。**

**影响面**：🟠 中。空 JSON 文件或 malformed 数据直接 panic，无错误信息。

### 🟡-3 `next_rand_u64` 使用 `Relaxed` 内存序

**file:line**: `src/bin/benchmark.rs:108-129`

```rust
fn next_rand_u64() -> u64 {
    let mut state = BENCH_RNG_STATE.load(Ordering::Relaxed);
    // ...
    match BENCH_RNG_STATE.compare_exchange_weak(
        state,
        next,
        Ordering::Relaxed,
        Ordering::Relaxed,
    ) { ... }
}
```

**现象**：`AtomicU64` 使用 `Relaxed` 内存序。对于单线程 LCG 足够（无数据竞争），但多线程同时调用时（如并行 benchmark），`Relaxed` 不保证可见性——不同线程可能看到过时的 state，导致重复随机序列。

**验证门**：
- 反证尝试：grep `Ordering::` 在 benchmark.rs → 仅 Relaxed
- **反证失败，结论保留。**

**影响面**：🟡 低。当前 benchmark 不涉及多线程并行调用同一 RNG，但结构上不安全。

---

### 🟡-4 `benchmark.rs` 死数据加载路径

**file:line**：`src/bin/benchmark.rs:16-28` + `src/bin/benchmark.rs:153`

**现象（100% 复核新增）**：`load_test_data` 读取 `test_data_500w.txt` 最多 1M 行，但 `TestRow` 在 `:16` 是 `struct TestRow;`（单元结构体）。所有字段在构造时被丢弃，返回的 `Vec<TestRow>` 在 `:153` 仅用 `data.len()` 取行数。整个数据加载、解析、分配路径是死代码。

**根因**：历史重构后 `TestRow` 从 5 字段结构体退化为单元结构体，但 `load_test_data` 未同步简化。

**验证门**：
- 反证尝试：grep `TestRow` 在 benchmark.rs → 仅 `:16` 定义 + `:18` 函数签名 + `:153` `data.len()`
- **反证成立：load_test_data 是死代码。**

**影响面**：🟡 低。不影响正确性，但浪费 I/O 和内存分配（1M 次 `collect()` 无意义）。

## 5. 暂不动 (⚪)

### ⚪-1 `test_output.rs`

**file:line**: `src/bin/test_output.rs:1-4`

```rust
fn main() {
    println!("=== 测试输出 ===");
    println!("测试成功！");
}
```

**说明**：最简单的 smoke test，无任何缺陷。

---

## 6. 系统性观察（上帝视角）

### 6.1 bin 模块"三套并行"

bin 模块存在三套并行的向量引擎对比测试：
1. `benchmark.rs`（v3.7 binary optimization，15 个 bench，含 include!）
2. `test_multi_engine.rs`（内联 HNSW + IVF-PQ + GPU）
3. `quick_bench.rs` + `bench_common.rs`（共享函数，简化输出）

三套代码功能重叠 80%，但独立演化。任何 benchmark 结果变更需三份修改。

### 6.2 与 src/bench/ 的关系混乱

- `benchmark.rs` 同时包含 `src/bench/` 的完整重实现 + `include!` 引入 `bench_binary_impl.rs` 和 `bench_report_impl.rs`
- `src/bench/bench_binary_impl.rs` 自身与 `benchmark_binary.rs` 重复

**整体判断**：这是历史重构的典型"拆了一半"状态。原始 `benchmark.rs` 被拆分为 `src/bench/benchmark_*.rs`，但 `benchmark.rs` 未删除（仍作为独立 bin 可运行），且拆分不完整导致 `bench_binary_impl.rs` 成为中间态残留。

---

## 7. 优先级矩阵

| 编号 | 严重度 | 模块 | 工作量 | ROI | 依赖 |
|------|--------|------|--------|-----|------|
| 🟠-1 | 🟠 | benchmark.rs 与 src/bench/ 重复 | 1 小时 | 高 | 需统一架构决策 |
| 🟠-2 | 🟠 | test_10k/test_real_data load_test_data 重复 | 20 分钟 | 中 | 无 |
| 🟠-3 | 🟠 | test_multi_engine 与 bench_common 功能重叠 | 30 分钟 | 中 | 无 |
| 🟡-1 | 🟡 | bench_common main() 死代码 | 5 分钟 | 低 | 无 |
| 🟡-2 | 🟡 | 硬编码路径 | 10 分钟 | 低 | 无 |
| 🟡-3 | 🟡 | Relaxed 内存序 | 10 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | benchmark.rs:39 | grep `struct BenchSuite` 在 src/bin/benchmark.rs → 重新定义 | 推翻失败 → 保留 |
| 🟠-1 | benchmark.rs:144 | include! 引入 bench_binary_impl.rs 和 bench_report_impl.rs | 推翻失败 → 保留 |
| 🟠-2 | test_10k.rs:7 | 逐行对比 load_test_data 两处实现 → 核心逻辑重复 | 推翻失败 → 保留 |
| 🟠-3 | test_multi_engine.rs:11-112 | grep `run_hnsw_bench` 在 test_multi_engine.rs → 零命中，内联实现 | 推翻失败 → 保留 |
| 🟡-1 | bench_common.rs:147 | grep `mod bench_common` → quick_bench.rs 和 test_real_data.rs 引入 | 推翻失败 → 保留 |
| 🟡-3 | benchmark.rs:108 | grep `Ordering::` 在 benchmark.rs → 仅 Relaxed | 推翻失败 → 保留 |
