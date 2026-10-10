# storage/crdt + crdt_merge 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/storage/crdt.rs`（301 行）+ `src/storage/crdt_merge.rs`（135 行）= 436 行
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `crdt.rs` — CRDT 类型定义（`VectorClock` / `GCounter` / `LwwRegister` / `OrSet` + `merge_data` 导出）
- `crdt_merge.rs` — JSON 递归合并（`merge_data` / `merge_data_inner`）+ `OrSet` 墓碑 GC

**没审什么**：`crdt_*_tests.rs` / `bughunt*_crdt_*.rs`（仅测试）

**前置说明**：`storage-aux.md` 曾报告 🟠-1（`OrSet::remove` 不加 tombstone）。本报告逐行复核后发现：**当前代码已包含 H65 修复**（`remove` 将 tags 移入 `tombstones`，`merge` 用 tombstone 过滤，超限自动 GC）。storage-aux.md 的结论基于旧版本代码，**已过时**。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `GCounter::value` 饱和求和 | `crdt.rs:122-128` | `saturating_add` 防 u64 求和溢出，debug 模式不 panic |
| `VectorClock::happens_before` | `crdt.rs:60-79` | 标准向量时钟定义：∀replica self≤other 且 ∃replica self<other |
| `LwwRegister::merge` 时间戳 + replica_id  tiebreaker | `crdt.rs:157-165` | 时间戳相同时 replica_id 字典序大者胜出，确定性冲突解决 |
| `OrSet::remove` H65 修复 | `crdt.rs:221-233` | tags 从 `elements` 移入 `tombstones`，超限自动 GC |
| `OrSet::merge` 墓碑索引优化 | `crdt.rs:241-291` | `ts_index: HashMap<String, usize>` 避免线性扫描，O(1) 查找 |
| `merge_data_inner` 递归深度限制 | `crdt_merge.rs:28,64` | `max_depth=32` 防恶意嵌套 JSON 栈溢出 |
| `gc_tombstones` 三步清理 | `crdt_merge.rs:104-129` | TTL 过期 → 一致性校验（活跃 tag 复活） → 上限保护（最旧优先） |
| `merge_data_inner` 数字 G-Counter 语义 | `crdt_merge.rs:40-56` | 优先 u64 比较，大整数回退 f64，取 max |

---

## 2. 必须修（🔴）

**无。** 本模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1 — `merge_data` / `VectorClock` / `LwwRegister` / `OrSet` 全模块死代码（除 `GCounter`）

**位置**：
- `crdt.rs:301` — `pub use crate::storage::crdt_merge::merge_data;`
- `crdt.rs:30-85` — `VectorClock`
- `crdt.rs:139-166` — `LwwRegister`
- `crdt.rs:168-297` — `OrSet`

**现象**：grep 全仓生产代码确认：
- `GCounter` — 被 `gc_worker/worker.rs:35,133` 使用 ✅
- `merge_data` — 仅 `bughunt02_crdt_boundary_tests.rs` / `bughunt03_crdt_boundary_tests.rs` 测试引用
- `VectorClock` — 零外部引用
- `LwwRegister` — 零外部引用
- `OrSet` — 零外部引用

**验证门**：
- 🔍 `grep -rn "merge_data\|VectorClock\|LwwRegister\|OrSet::" src/ --include="*.rs" | grep -v "crdt.rs\|crdt_merge.rs\|tests"` → 零命中。
- 🔍 `grep -rn "GCounter" src/ --include="*.rs" | grep -v "crdt.rs\|tests"` → `gc_worker/worker.rs:14,35,66,133`。

**影响面**：
- 死代码增加编译时间和维护负担。
- `OrSet` 曾被认为"未来用于多 Agent 共享数据"（模块注释 `:5-8`），但当前无接线计划。
- `pub use` 导出（`crdt.rs:301`）使外部 crate 可通过 `pks_db::storage::crdt::merge_data` 调用，但 repo 内部零使用。

**修复方向**：
- 选项 A（推荐）：保留 `GCounter`，将其余类型（`VectorClock` / `LwwRegister` / `OrSet` / `merge_data`）标记 `#[deprecated]` 或移至 `legacy/` 子模块。
- 选项 B：如果产品确实不需要 CRDT 多副本合并，删除整个 `crdt` + `crdt_merge` 模块（`GCounter` 可内联到 `gc_worker`）。

---

### 🟠-2 — `merge_data_inner` 数字取 max 与 LWW 语义冲突（理论层）

**位置**：`crdt_merge.rs:37-56`

```rust
Value::Number(n) => {
    let local_u = n.as_u64();
    let remote_u = remote_val.as_u64();
    match (local_u, Some(u64)) {
        (Some(l), Some(r)) => {
            if r > l { *entry = remote_val.clone(); }  // G-Counter: 取 max
        }
        _ => {
            if let Some(rn) = remote_val.as_f64()
                && rn > n.as_f64().unwrap_or(0.0)
            {
                *entry = remote_val.clone();
            }
        }
    }
}
```

**现象**：数字字段统一用"取较大值"策略。这对 G-Counter（计数器）是正确的，但对 LWW 寄存器（时间戳）是错误的——LWW 应该取时间戳更大的值，而不是数值更大的值。例如：
- local: `{"timestamp": 100, "value": "old"}` 
- remote: `{"timestamp": 99, "value": "new"}`
- G-Counter 语义：`max(100, 99) = 100` → 保留 `"old"` ✅
- 但如果是 LWW：timestamp=99 本应胜出（更"新"的写入），但数值 99 < 100 → 保留 `"old"` ❌

**验证门**：
- 🔍 `merge_data` 全仓零生产调用，此问题当前不可达。
- 🔍 `LwwRegister::merge`（`:157-165`）已实现正确的 LWW 语义（时间戳比较），但 `merge_data_inner` 不走 `LwwRegister::merge` 路径。

**修复方向**：如果 `merge_data` 未来被用于 LWW 场景，需引入类型标签区分"计数器"和"时间戳"，或改用 `LwwRegister::merge` 逻辑。

---

## 4. 可以修（🟡）

### 🟡-1 — `OrSet::add` tag 去重使用 `Vec::contains`（O(n)）

**位置**：`crdt.rs:212-216`

```rust
let entry = self.elements.entry(element.to_string()).or_default();
if !entry.contains(&tag.to_string()) {
    entry.push(tag.to_string());
}
```

`Vec::contains` 是 O(n)。如果某个元素的 tag 数量很大（重试场景），每次 `add` 都是 O(n)。可替换为 `HashSet<String>` 获得 O(1) 去重。

**当前影响**：低。`OrSet` 零生产调用，且 tag 数量通常很小。

---

## 5. 系统性观察

### 5.1 storage-aux.md 的 🟠-1 已过时

storage-aux.md 报告 `OrSet::remove` 不加 tombstone。当前代码已通过 H65 修复：
- `remove` 将 tags 移入 `tombstones`
- `merge` 用 `ts_index` 过滤 tombstoned tags
- `gc_tombstones` 三步清理（TTL / 一致性 / 上限）

建议更新 storage-aux.md 或在本文档中标注"storage-aux.md 🟠-1 已修复"。

### 5.2 CRDT 模块"架构正确但零接线"

模块设计（`[Partial]`）自述为"为多 AI Agent 共享数据提供无冲突复制"，但：
- `GCounter` 被 `gc_worker` 使用（生产接线）
- 其余类型零接线

这是 repo 中"设计先行、接线滞后"的典型模式。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 死代码清理 | 中 | < 30 分钟 | 低（消除维护负担） | 产品决策：CRDT 未来是否使用 |
| 🟠-2 merge_data 数字语义冲突 | 低 | ~1 小时 | 低（零调用方） | 无 |
| 🟡-1 OrSet::add O(n) 去重 | 低 | < 15 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `crdt.rs:221-233` | 对比 storage-aux.md 🟠-1 描述 vs 当前代码 → 当前代码有 tombstone 逻辑 | **反证成功** → storage-aux.md 结论已过时 |
| 🟠-1 | `crdt.rs:301` | grep `merge_data` / `VectorClock` / `LwwRegister` / `OrSet::` 生产代码 | **推翻失败** → 除 `GCounter` 外全死代码 |
| 🟠-2 | `crdt_merge.rs:37-56` | 代入 LWW 时间戳场景（timestamp 100 vs 99）验证 merge_data 行为 | **推翻失败** → max 数值比较与 LWW 语义冲突 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> merge_data 零生产调用，不适用

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> merge_data 递归合并全量 JSON，无 batch_size 控制。但 max_depth=32 防栈溢出

[ ] 所有存储 key 的哈希强吗?
    -> elements/tombstones 用 HashMap/HashSet，哈希抗碰撞性依赖 Rust 标准库

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机（纯函数合并）

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 🟠-1 merge_data / VectorClock / LwwRegister / OrSet

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> crdt_merge.rs:64 "depth >= max_depth" 与 merge_data(:21) max_depth=32 一致

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
