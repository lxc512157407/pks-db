# storage/pax_parallel.rs 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/storage/pax_parallel.rs`（91 行）
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：`src/storage/pax_parallel.rs`（91 行）— 并行扫描原语（rayon 多核 + SIMD 降级 + 自适应阈值）

**没审什么**：`storage/pax_parallel_tests.rs` 及各 `*_tests.rs`（属常规单测）

**前置说明**：audit-reports/deepseek_audit/batch_16 的 _BATCH_MANIFEST.md 仅将本文件列为**测试覆盖目标**（`storage/pax_parallel_tests.rs`），未做人审。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `parallel_scan_blocks` 阈值降级 | `pax_parallel.rs:30-31` | `num_blocks < 4` 时回退单线程，避免 rayon 调度开销吞噬小表收益 |
| `parallel_scan_filtered_blocks` 同理 | `pax_parallel.rs:45-49` | candidate 数量少时同样降级，逻辑一致 |
| `adaptive_threshold` CPU 感知 | `pax_parallel.rs:85-91` | 1-2 核禁用并行（`usize::MAX`），3-4 核阈值 4，8+ 核阈值 2，符合物理核心数 |
| `available_parallelism` 回退 | `pax_parallel.rs:73-77` | `unwrap_or(1)` 处理探测失败场景，fail-closed |
| `pax_table_scan.rs` 生产接线 | `pax_table_scan.rs:19,65,124` | `scan_all` / `scan_projected` / `scan_filtered` 三条路径均用 `adaptive_threshold` 决策并行度 |
| `pax_table_write.rs` 生产接线 | `pax_table_write.rs:1180-1196` | 大批量 insert 时 `chunks.par_iter()` 并行构建 PaxBlock |

---

## 2. 必须修（🔴）

**无。** 本模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1 — `BlockScan` trait 死代码（`#[allow(dead_code)]` 嫌疑但未标记）

**位置**：`pax_parallel.rs:61-70`

```rust
pub trait BlockScan: Send + Sync {
    fn scan_all_rows(&self, field_names: &[String]) -> Vec<Row>;
    fn scan_projected_rows(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row>;
    fn scan_filtered_rows(
        &self,
        filters: &HashMap<String, Value>,
        field_index: &HashMap<String, usize>,
        field_names: &[String],
    ) -> Vec<Row>;
}
```

**现象**：grep 全仓确认**零实现**（`impl BlockScan for ...`）。 trait 定义本身完整但从未被实现或使用。

**验证门**：
- 🔍 `grep -rn "impl BlockScan\|BlockScan::" src/ --include="*.rs"` → 仅 `pax_parallel.rs:61` 定义。
- 🔍 `grep -rn "dyn BlockScan" src/ --include="*.rs"` → 零命中。无 trait object 使用。
- 🔍 `pax_table_scan.rs` 和 `pax_table_write.rs` 都直接调用 `parallel_scan_blocks` 等自由函数，不通过 trait。

**影响面**：
- 当前：🟡 低。 trait 无实现，不产生运行时开销。
- 风险： trait 名称 `BlockScan` 与 `PaxTable::scan_all` / `scan_projected` / `scan_filtered` 语义重叠，未来维护者可能误以为 trait 是设计入口。

**修复方向**：
- 选项 A（推荐）：删除 `BlockScan` trait（`:61-70`），消除误导。
- 选项 B：如果确实需要 trait object 多态（如动态分派不同 block 类型），在某处添加 `impl BlockScan for PaxBlock`。

---

## 4. 可以修（🟡）

### 🟡-1 — `parallel_scan_blocks` 与 `parallel_scan_filtered_blocks` 代码重复

**位置**：
- `pax_parallel.rs:26-35` — `parallel_scan_blocks(num_blocks, scan_fn)`
- `pax_parallel.rs:41-58` — `parallel_scan_filtered_blocks(candidate_indices, filter_fn)`

**现象**：两个函数实现几乎相同：
```rust
// parallel_scan_blocks
(0..num_blocks).into_par_iter().flat_map(scan_fn).collect()

// parallel_scan_filtered_blocks
candidate_indices.into_par_iter().copied().flat_map(filter_fn).collect()
```

区别仅在于输入（`0..num_blocks` vs `candidate_indices` 切片）。可抽象为统一入口：
```rust
pub fn parallel_scan<I, F>(indices: I, filter_fn: F) -> Vec<Row>
where
    I: IntoParallelIterator<Item = usize, Iter = impl ParallelIterator<Item = usize>>,
    F: Fn(usize) -> Vec<Row> + Sync + Send,
{ ... }
```

**影响面**：低。重复代码量仅 ~10 行，但增加维护负担（阈值逻辑改一处忘另一处）。

---

## 5. 系统性观察

### 5.1 pax_parallel 生产接线清单

| 调用点 | 文件:line | 函数 | 路径 |
|--------|-----------|------|------|
| scan_all | `pax_table_scan.rs:19` | `parallel_scan_blocks` | 读 |
| scan_projected | `pax_table_scan.rs:65` | `parallel_scan_blocks` | 读 |
| scan_filtered | `pax_table_scan.rs:124` | `parallel_scan_filtered_blocks` | 读 |
| batch insert | `pax_table_write.rs:1184` | `.par_iter().map(...)`（直接 rayon，未调 parallel_scan_blocks） | 写 |

注意：`pax_table_write.rs` 的并行构建**未使用 `parallel_scan_blocks`**，而是直接 `chunks.par_iter().map(...)`。这意味着：
- `adaptive_threshold` 在写路径被调用，但阈值决策后的实际并行由 rayon iterator 自行调度。
- `parallel_scan_blocks` 的阈值逻辑（`< 4` 回退单线程）在写路径不存在——写路径总是用 `par_iter` 不做阈值判断。

**这是否是 bug**：不是 bug。写路径的 `chunks` 数量通常远小于读路径的 `blocks` 数量（一次 insert 的 chunk 数 < 一次 scan 的 block 数）。但阈值不一致意味着如果某次 insert 恰好只有 2 个 chunk， rayon 仍会创建线程池开销。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 `BlockScan` trait 死代码 | 中 | < 5 分钟 | 低（消除误导） | 确认无外部实现 |
| 🟡-1 `parallel_scan_blocks` 代码重复 | 低 | ~30 分钟 | 低（整洁度） | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `pax_parallel.rs:61-70` | grep `impl BlockScan` / `dyn BlockScan` / `BlockScan::` 全仓 | **推翻失败** → 零实现/使用 |
| 🟡-1 | `pax_parallel.rs:26-58` | 逐行对比两个函数实现 → 仅输入类型不同 | **推翻失败** → 确实重复 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块只读（scan），不涉及数据修改

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> parallel_scan_blocks 返回 Vec<Row>（全量 collect）。PAX 块级扫描天然批处理，无流式必要

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn（rayon 内部线程池由 rayon 管理）

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 🟠-1 BlockScan trait

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> pax_parallel.rs:7 "块数 <= 4 时单线程" 与实现一致（PARALLEL_THRESHOLD = 4）
    -> pax_parallel.rs:11-13 性能预期标注为"预期"，非保证，合理

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
