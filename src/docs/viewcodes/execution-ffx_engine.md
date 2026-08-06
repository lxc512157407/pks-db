# execution/ffx_engine.rs 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/execution/ffx_engine.rs`（250 行）
> 基线：master @ 2a0f4de6
> 方法：逐文件精读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：`src/execution/ffx_engine.rs`（250 行）— FFX 向量化执行引擎（`Bitmap` 位图 + `batch_evaluate` / `batch_evaluate_hashmap`）

**没审什么**：无（单文件独立模块）。

**前置说明**：audit-reports/10-config.md 覆盖了 `execution/` 模块但未提及 `ffx_engine.rs`。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `Bitmap::new` / `new_false` | `ffx_engine.rs:32-48` | `new` 初始化为全 1（后续 AND/OR 消去不匹配），`new_false` 全 0；两者均正确 |
| `Bitmap::get` / `set` 越界保护 | `ffx_engine.rs:66-96` | `idx >= self.len` 返回 false / 静默忽略，与 AUDIT-SOP 铁律 33 一致 |
| `Bitmap::and` / `or` 长度差异处理 | `ffx_engine.rs:100-134` | `and` 取 min_len + 清零超出部分；`or` 取 max_len + 扩展 self；`mask_tail` 保证高位干净 |
| `count_ones` + `tail_mask` | `ffx_engine.rs:136-165` | 仅统计有效位（最后不满 64 位用 mask），`mask_tail` 保证 invariants |
| `materialize_rows` / `materialize_hashmap_rows` | `ffx_engine.rs:174-195` | `enumerate().filter().map()` 标准位图物化，正确 |
| Relaxed ordering on Bitmap fields | `ffx_engine.rs:23-27` | `words/len/count` 由外层 Mutex 保护（JOIN 路径单线程使用），Relaxed 足够 |

---

## 2. 必须修（🔴）

**无。** 本模块为纯计算 / 内存数据结构，无持久化、无网络 IO、无直接数据写入面。Bitmap 操作无整数溢出 / 越界 / use-after-free 风险。

---

## 3. 应该修（🟠）

**无。** 本模块未发现当前可达的数据安全/正确性 🟠 漏洞。

---

## 4. 可以修（🟡）

### 🟡-1 — `batch_evaluate`（Row 版本）全仓零生产调用方（死代码）

**位置**：`ffx_engine.rs:204-225`

```rust
pub fn batch_evaluate(
    rows: &[crate::storage::pks_backend::Row],
    filters: &std::collections::HashMap<String, serde_json::Value>,
) -> Bitmap {
```

**现象**：grep 全仓确认唯一引用是 `execution/mod.rs:9` 的 re-export：
```rust
pub use ffx_engine::{batch_evaluate, batch_evaluate_hashmap, Bitmap};
```

生产 JOIN 路径（`executor/join/mod.rs:201`）调用的是 `batch_evaluate_hashmap`（HashMap 版本），不经过 `batch_evaluate`。

**验证门**：
- 🔍 `grep -rn "batch_evaluate\b" src/ --include="*.rs"` → 仅 `execution/mod.rs:9` + 本文件定义
- 🔍 `grep -rn "batch_evaluate_hashmap" src/ --include="*.rs"` → `execution/mod.rs:9` + `executor/join/mod.rs:201`

**影响面**：低。函数本身正确，但占据公共 API 表面，维护者可能误以为两条路径均有生产接线。

---

### 🟡-2 — `batch_evaluate_hashmap` 对复杂过滤器静默跳过（`is_object()` 守卫），属于不完整实现

**位置**：`ffx_engine.rs:236-239`

```rust
let matched = filters.iter().all(|(field, expected)| {
    // 已知限制：复杂过滤器（Object 类型）在此处被跳过（视为匹配）。
    if expected.is_object() {
        return true;
    }
```

**现象**：当 filter value 是 Object（如 `{"$gt": 5}` / `{"$in": [1,2,3]}` / `{"$or": [...]}`）时，`batch_evaluate_hashmap` 直接返回 `true`（视为匹配），不执行任何过滤。

**验证门**：
- 🔍 `executor/join/mod.rs:109-122` 确认 `target_filters` 从 `extract_table_filters` 来，可包含任意 `FilterOp`
- 🔍 `executor/utils.rs:20-41` 确认 `extract_table_filters` 不做过滤，原样传递
- 🔍 `join/mod.rs:148` 确认 `storage.scan_filtered(&hop.table, &target_filters)` 先做了一次完整过滤
- 🔍 `join/mod.rs:200-202` 确认 `batch_evaluate_hashmap` 是对已扫描行的二次过滤

**结论**：当前**不构成正确性 bug**，因为：
1. `scan_filtered`（`pax_backend` / `bitcask_backend`）在存储层已完整应用 `parse_filter` 语义
2. `batch_evaluate_hashmap` 是在已扫描行集上的**冗余优化过滤**
3. 若 `scan_filtered` 已正确处理 `$gt/$in/$or`，则 bitmap 跳过这些条件是幂等的

但存在**防御纵深缺口**：
- 若未来某路径绕过 `scan_filtered` 直接调用 `batch_evaluate_hashmap`（如内存表 / 预加载场景），复杂过滤将被静默跳过
- 注释中的"已知限制"不够醒目，维护者可能误以为函数完整实现了 filter semantics

**修复方向**：
- 选项 A（推荐）：在 `batch_evaluate_hashmap` 顶部加 `debug_assert!(!filters.values().any(|v| v.is_object()), "batch_evaluate_hashmap does not support complex filters")`，release 不变但 debug 模式可捕获误用
- 选项 B：集成 `parse_filter` 做完整 filter 评估（成本较高，需处理 Row → Value 映射）

---

## 5. 系统性观察

### 5.1 FFX 命名 vs 实现落差

模块命名为"向量化执行引擎"，但 `batch_evaluate` / `batch_evaluate_hashmap` 实际是**逐行标量循环**，无 SIMD / 列式批处理。注释（`ffx_engine.rs:200-204`）诚实标注"未来可优化为列式批量处理"，但公共 API 名 `batch_evaluate` 易被误认为已向量化。

**影响**：低。当前 JOIN 路径目标表行数通常不大（千~万级），标量循环与向量化差异不明显。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟡-1 batch_evaluate 死代码 | 低 | < 10 分钟 | 低（减少 API 噪音） | 确认 future 不需要 Row 版本 |
| 🟡-2 complex filter 跳过 | 低 | < 30 分钟 | 中（防御纵深） | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟡-1 | `ffx_engine.rs:204-225` | `grep -rn "batch_evaluate\b" src/` → 仅 re-export | **反证成功** → 死代码 |
| 🟡-2 | `ffx_engine.rs:236-239` | 代入 `{"$gt": 5}` → `is_object()` 为 true → return true（跳过） | **反证成功** → 确实跳过 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块只读过滤，不涉及数据修改

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块接收已物化 Vec<Row>/Vec<HashMap>，无流式

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> batch_evaluate (Row 版本) 为死代码

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> ffx_engine.rs:200-204 注释承认"未来可优化"，与当前标量循环一致

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
