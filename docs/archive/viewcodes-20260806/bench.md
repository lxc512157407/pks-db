# bench 模块审核报告

> 审核基线：AUDIT-SOP.md
> 审核日期：2026-08-07
> 审核范围：`src/bench/` 全部 9 个文件（bench_core_impl.rs / bench_core_helpers.rs / bench_binary_impl.rs / bench_report_impl.rs / benchmark_advanced.rs / benchmark_basic.rs / benchmark_binary.rs / benchmark_core.rs / benchmark_data.rs）
> 审核方法：逐文件精读 + grep 跨文件重复代码检测

---

## 0. 范围与基线

### 0.1 模块职责

`src/bench/` 是 PKS-DB 的内部性能基准测试套件，覆盖 15 个基准测试场景：
- **基础基准（1-5）**：CSV 解析、列存储读写、LZ4 压缩、布隆过滤器、WAL 写入
- **高级基准（6-10）**：过滤优化器、行级标量过滤、自动嵌入、DiskANN、索引选择
- **二进制基准（11-15）**：LZ4 压缩对比、向量距离（CPU SIMD）、SIMD 编解码、GPU 距离、CompactValue 编解码

### 0.2 生产接线

**无。** 此模块是内部测试工具，不参与任何生产请求路径。

验证：
- `grep "bench" src/lib.rs` → 零命中（模块未在 lib.rs 声明）
- `grep "bench_" src/engine/ src/executor/ src/mcp/` → 零命中

### 0.3 审计重点

- 代码重复（同一函数在不同文件多次实现）
- 硬编码路径（test_data_500w.txt）
- 随机数生成器质量（可复现性）
- 死代码/占位符

---

## 1. 保留勿动（已验证正确）

**无。** 本模块全部为内部测试代码，无"生产关键正确实现"需要保留。

---

## 2. 必须修 (🔴)

**无。**

本模块不参与生产路径，所有缺陷均为测试代码质量问题，不影响数据安全或生产正确性。

---

## 3. 应该修 (🟠)

### 🟠-1 `bench_binary_impl.rs` 与 `benchmark_binary.rs` 功能完全重复 + 误导性结果

**file:line**: 
- `src/bench/bench_binary_impl.rs:1-4`（占位注释）
- `src/bench/benchmark_binary.rs:1-57`（完整实现 bench_binary_compression）
- `src/bench/bench_binary_impl.rs:66-151`（bench_vector_distance / bench_simd_performance / bench_gpu_distance / bench_binary_encode_decode）

**现象**：`bench_binary_impl.rs` 文件头注释声称"兼容占位：核心 benchmark 已拆分到 benchmark_binary.rs"，但文件主体**又实现了** bench_vector_distance / bench_simd_performance / bench_gpu_distance / bench_binary_encode_decode 四个方法。同时 `benchmark_binary.rs` 也实现了 bench_binary_compression。

**新增发现（100% 复核）**：`bench_gpu_distance` 在 `#[cfg(feature = "gpu")]` 且 GPU 可用时，生成未使用的 `_query`/`_data` 向量，调用 `Instant::now()` 作为 start 参数记录一个 **duration_ms=0 或 1** 但 `extra_info="GPU enabled, threshold=..., ~5-10x faster"` 的结果。这不 panic，但产生**虚假的基准数据**，比"返回 0 或 panic"更危险——误导性能决策。

**根因**：历史重构遗留。原 `bench_binary_impl.rs` 被拆分为 `benchmark_binary.rs`，但拆分不完整——部分方法留在旧文件，部分移到新文件，且旧文件保留了占位注释。

**验证门**：
- 反证尝试：grep `bench_vector_distance` 在 src/bench/ → 仅在 `bench_binary_impl.rs:121` 和 `bench_binary_impl.rs:194-257`（helper 函数）
- 反证尝试：grep `bench_binary_compression` 在 src/bench/ → 仅在 `benchmark_binary.rs:18` 和 `bench_binary_impl.rs:5`
- **反证失败，结论保留。**

**影响面**：🟠 中。维护者需同时维护两个文件，修改一处可能漏改另一处。bench_binary_impl.rs 的占位注释会误导人认为"核心已迁移"。

**修复方向**：将 `bench_binary_impl.rs` 中遗漏的四个方法迁移到 `benchmark_binary.rs`，删除 `bench_binary_impl.rs`。

---

### 🟠-2 `bench_core_helpers.rs` 是死代码（非重复）

**file:line**:
- `src/bench/bench_core_helpers.rs:2-22`（build_filter_context）
- `src/bench/benchmark_advanced.rs:67-82`（build_filter_context）
- `src/bench/bench_core_helpers.rs:25-49`（bench_filter_range）
- `src/bench/bench_core_helpers.rs:52-70`（bench_filter_equality）
- `src/bench/bench_core_helpers.rs:73-104`（bench_filter_combined）
- `src/bench/bench_core_helpers.rs:107-118`（build_row_filter_data）
- `src/bench/bench_core_helpers.rs:121-150`（bench_diskann_search）

**现象**：审计初稿认为此文件与 `benchmark_advanced.rs` 功能重复。100% 复核确认：`bench_core_helpers.rs` 的 6 个函数在**全仓任何文件中均无引用**（grep `build_filter_context` / `bench_filter_range` 等在 `src/` 零命中，除本文件外）。`benchmark_advanced.rs` 有同名方法（第 68-82 行 `build_filter_context`），但这是**独立的活跃代码**，与 `bench_core_helpers.rs` 无调用关系。

**根因**：历史重构遗留的未删除 helper 文件。不是"重复实现"，是"完全不可达的死代码"。

---

### 🟠-3 `bench_report_impl.rs` 与 `benchmark_core.rs` 的 `write_report` 不完全重复

**file:line**:
- `src/bench/benchmark_core.rs:52-58`（write_report 方法）
- `src/bench/bench_report_impl.rs:5-13`（write_report 方法，相同签名）

`bench_report_impl.rs` 将 `write_report` 拆分为 `write_report_header` / `write_report_data_rows` / `write_report_summary`，而 `benchmark_core.rs` 内联了相同逻辑（`write_header` / `write_table` / `write_summary` / `write_coverage`）。

**新增发现（100% 复核）**：`bench_report_impl.rs` **缺少 `write_coverage`**（`benchmark_core.rs:109-118` 的 v3.1-v3.7 模块覆盖清单）。两实现不是"相同实现"，是"相似但残缺"。

**验证门**：
- 反证尝试：grep `write_report_header` vs `write_header` → 不同函数名，相似实现
- 反证尝试：grep `write_coverage` in `bench_report_impl.rs` → 零命中
- **反证部分成立：write_report 系列函数相似，但 bench_report_impl.rs 缺少 write_coverage。**

---

## 4. 可以修 (🟡)

### 🟡-1 `src/bench/` 全目录不可达（无 mod.rs/lib.rs）

**file:line**: `src/lib.rs` 中 `grep "bench"` → 零命中；`src/bench/` 无 `mod.rs` 或 `lib.rs`

**现象（100% 复核更新）**：初稿仅指出 `bench_core_impl.rs` 是死占位符。全量复核确认：**`src/bench/` 全部 9 个文件**（benchmark_core.rs / benchmark_data.rs / benchmark_basic.rs / benchmark_advanced.rs / benchmark_binary.rs / bench_core_helpers.rs / bench_binary_impl.rs / bench_report_impl.rs / bench_core_impl.rs）均未被 `lib.rs` 声明模块，cargo 编译时不包含此目录。

**仅有的接入点**：`src/bin/benchmark.rs:144-145` 通过 `include!("../bench/bench_binary_impl.rs")` 和 `include!("../bench/bench_report_impl.rs")` 引入其中 2 个文件。其余 7 个文件（含 `benchmark_core.rs` / `benchmark_data.rs` 的核心定义）**完全不可达**。

**验证门**：
- 反证尝试：`grep "benchmark_core" src/` → 仅 `bench/benchmark_basic.rs:16`（`use super::benchmark_core::BenchSuite;`），但 `benchmark_basic.rs` 本身也不可达
- **反证成立：src/bench/ 是死目录，仅 2 个文件通过 include! 间接活跃。**

**影响面**：🟡 低。不影响生产正确性，但意味着 `src/bench/` 内所有"活跃"标注（见 6.2 表）实际是死代码。

---

### 🟡-2 硬编码测试数据路径

**file:line**：
- `src/bench/benchmark_basic.rs:25`：`let path = "test_data_500w.txt";`
- `src/bench/benchmark_data.rs:21-22`：`let path = "test_data_500w.txt";`
- `src/bench/benchmark_binary.rs:18`：`let path = "test_data_500w.txt";`
- `src/bench/benchmark_binary.rs:66`：同上
- `src/bin/benchmark.rs:19-20`：`let path = "test_data_500w.txt";` + `expect`
- `src/bin/benchmark.rs:153`：`docs/benchmark_results.md` 硬编码输出路径

**现象（100% 复核更新）**：初稿记录 4 处，实际全仓共 6 处硬编码 `test_data_500w.txt`（含 `src/bin/benchmark.rs` 2 处）+ 1 处输出路径硬编码。

**验证门**：
- 反证尝试：grep `test_data_500w.txt` 在 src/ → 6 处（benchmark_basic.rs:25,66 + benchmark_data.rs:21,22 + benchmark_binary.rs:18,66 + bin/benchmark.rs:19）
- **反证失败，结论保留。**

**影响面**：🟡 低。内部 benchmark 由开发者手动运行，工作目录可控。但 `benchmark_data.rs:22` 和 `benchmark.rs:20` 的 `expect` panic 信息不够清晰。

---

### 🟡-3 `rand_simple()` 使用时间种子 LCG

**file:line**：`src/bench/benchmark_data.rs:92-98`

```rust
pub fn rand_simple() -> f32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 31)) as f32 / (1 << 30) as f32
}
```

**现象**：每次调用 `rand_simple()` 都基于当前时间重新播种 LCG。同一循环内多次调用会产生相关序列（因为时间变化远小于 LCG 周期）。`rand_i64()`（`:102-109`）和 `rand_f64()`（`:112-114`）存在相同问题。

**对比（100% 复核新增）**：`src/bin/benchmark.rs:108-130` 使用**完全不同的 RNG**——基于 `AtomicU64` 状态的 Xorshift-like LCG（`wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407)`），线程安全、状态连续。两处 `rand_*` 函数名相同但实现不同，维护者容易误以为它们是同一套工具。

**验证门**：
- 反证尝试：检查 `rand_i64` / `rand_f64` → 同样基于时间种子（:102-113）
- **反证失败，结论保留。**

**影响面**：🟡 低。Benchmark 不要求密码学安全随机，但 LCG 质量差可能导致距离计算分布不均匀，影响基准测试结果的可复现性。

---

## 5. 暂不动 (⚪)

### ⚪-1 `bench` 模块未声明在 lib.rs

**file:line**: `src/lib.rs` 中 `grep "bench"` → 零命中

**说明**：`src/bench/` 目录存在但未被 `lib.rs` 声明为 `pub mod bench;`。这意味着 bench 代码**不参与主库编译**，仅作为独立文件存在。这是合理的组织方式（benchmark 代码不应污染生产二进制）。

---

## 6. 系统性观察（上帝视角）

### 6.1 历史重构痕迹明显

bench 模块经历了多次拆分：
1. 原始 `bench_core_impl.rs` + `bench_binary_impl.rs` 包含所有方法
2. 拆分为 `benchmark_basic.rs` / `benchmark_advanced.rs` / `benchmark_binary.rs`
3. 但拆分不完整：`bench_binary_impl.rs` 保留了部分方法 + 占位注释，`bench_core_helpers.rs` 保留了 helper 函数

结果：同一功能在多文件重复实现，维护者需了解历史才能判断"哪个文件是权威实现"。

### 6.2 模块状态（100% 复核修正）

**关键发现**：`src/bench/` 无 `mod.rs`/`lib.rs`，`src/lib.rs` 未声明 `mod bench`。全目录 9 文件**均不参与主库编译**。

| 文件 | 状态 | 说明 |
|------|------|------|
| `benchmark_core.rs` | **死代码** | BenchSuite 核心定义，但无任何可达引用 |
| `benchmark_data.rs` | **死代码** | TestRow + 工具函数，无任何可达引用 |
| `benchmark_basic.rs` | **死代码** | bench 1-5，无任何可达引用 |
| `benchmark_advanced.rs` | **死代码** | bench 6-10，无任何可达引用 |
| `benchmark_binary.rs` | **死代码** | bench 11-15，无任何可达引用 |
| `bench_core_helpers.rs` | **死代码** | 6 个函数全仓零引用 |
| `bench_binary_impl.rs` | **半活跃** | 仅通过 `src/bin/benchmark.rs:144` `include!` 引入 |
| `bench_report_impl.rs` | **半活跃** | 仅通过 `src/bin/benchmark.rs:145` `include!` 引入 |
| `bench_core_impl.rs` | **死占位符** | 4 行注释，无实现 |

**唯一活跃入口**：`src/bin/benchmark.rs`（二进制 benchmark），通过 `include!("../bench/bench_binary_impl.rs")` 和 `include!("../bench/bench_report_impl.rs")` 引入 2 个文件。

---

## 7. 优先级矩阵

| 编号 | 严重度 | 模块 | 工作量 | ROI | 依赖 |
|------|--------|------|--------|-----|------|
| 🔴-bench-1 | 🔴 | `src/bin/benchmark.rs` 隐藏平行宇宙（8 文件重复/死代码） | 2-4h | 高 | 需决策：统一入口 or 删死代码 |
| 🟠-1 | 🟠 | `bench_binary_impl.rs` 虚假 GPU 结果 | 30 分钟 | 高 | 无 |
| 🟠-2 | 🟠 | `bench_core_helpers.rs` 死代码（6 函数零引用） | 20 分钟 | 中 | 无 |
| 🟠-3 | 🟠 | `bench_report_impl.rs` 缺 write_coverage | 15 分钟 | 中 | 无 |
| 🟡-1 | 🟡 | `src/bench/` 全目录不可达 | 1-2h | 中 | 需决策：加 mod.rs or 保持现状 |
| 🟡-2 | 🟡 | 硬编码路径（6 处） | 10 分钟 | 低 | 无 |
| 🟡-3 | 🟡 | LCG 随机数两套实现不一致 | 15 分钟 | 低 | 无 |
| 🟡-4 | 🟡 | `BenchSuite::record` 精度不一致（ns vs ms） | 10 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🔴-bench-1 | `src/bin/benchmark.rs:144-145` | `include!` 是唯一活跃入口，`lib.rs` 未声明 bench | 推翻失败 → 保留 |
| 🟠-1 | bench_binary_impl.rs:93-191 | `#[cfg(feature = "gpu")]` 路径产生 duration=0 但 extra="~5-10x faster" | 推翻失败 → 保留（比"返回0"更危险） |
| 🟠-2 | bench_core_helpers.rs:2-150 | grep 6 个函数名在 src/ 除本文件外零命中 | 推翻失败 → 保留（死代码非重复） |
| 🟠-3 | bench_report_impl.rs:5-102 | grep `write_coverage` → 仅 benchmark_core.rs 有 | 推翻失败 → 保留（残缺非完整重复） |
| 🟡-1 | benchmark_core.rs:13 | grep "bench" src/lib.rs → 零命中 | 推翻失败 → 保留 |
| 🟡-2 | benchmark_basic.rs:25 | grep test_data_500w.txt → 6 处硬编码 | 推翻失败 → 保留 |
| 🟡-3 | benchmark_data.rs:92 | 检查 rand_i64/rand_f64 → 同样基于 SystemTime | 推翻失败 → 保留 |
| 🟡-4 | benchmark.rs:55-62 vs benchmark_core.rs:32 | as_nanos vs as_millis 精度差异 | 推翻失败 → 保留 |
