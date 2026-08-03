# 审计报告 24 — pks_backend + gc_worker + tiered_store + camal_tuner（基础后端 + GC + 分层）

**范围**：`src/storage/pks_backend/`（10 文件）+ `gc_worker/`（3 文件）+ `tiered_store/`（8 文件）+ `camal_tuner/`（4 文件），共 25 文件。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴/🟠。

> **注**：`src/storage/camal/` 不存在；实际模块是 `camal_tuner/`（CAMAL = Cost-Aware Multi-level Adaptive Learning），是参数调优层非数据缓存。真正的块缓存淘汰在 `tiered_store`。

---

## 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| eval_filter_op 类型安全 | `filter.rs:98-164` | 数值比较路由 `as_f64()`→None→false；字符串路由 `as_str()`→None→false。**类型不匹配返回 false，不 panic** |
| CompactValue PartialEq | `compact_value_impl.rs:14-52` | I64/U64 交叉比较拒负数(A-75)；I64/U64↔F64 用 i128/u128 精确比较 + is_finite&&fract()==0(BUG-4) |
| as_i64 安全 | `types.rs:190-205` | U64→i64 守卫 >i64::MAX 回绕(BUG-2) |
| from_json_value 类型安全 | `types.rs:223-247` | Null/Bool/Number(i64→u64→f64 级联)/String(SmallStr≤22 else String) |
| float_to_i64_saturating | `update.rs:69-87` | 正确 >= 边界比较(I2 修复)；除零守卫(:18) |
| Hot→Warm demote 原子 | `tier_ops.rs:37-49` | demote_block 在一个 &mut self 序列内 remove_from_hot + add_to_warm |
| promote_block 先解压后删除 | `tier_ops.rs:66-90` | A-68 修复：decompress on &warm 在 remove 之前；失败返回 None 保留 warm |
| 无 unsafe(除 SmallStr) | 全部 25 文件 | 仅 types.rs:64 SmallStr（构造器校验 UTF-8，字段私有，健全） |
| 无生产可达 panic | 全部 25 文件 | 所有 unwrap/expect 在 #[cfg(test)] 内；indexing 均有前置守卫 |

---

## 🔴-1 — Warm→Cold 淘汰在持久化缺失或失败时静默永久丢数据

**位置**：
- `pax_backend/pax_table_tiered.rs:102-109` `maybe_rebalance`
- `tiered_store/tier_ops.rs:56-63` `evict_one`、`:117-134` `evict_over_budget`

**缺陷链**（已亲自核验 pax_table_tiered.rs:102-109）：

```rust
let evicted = self.tiered.evict_over_budget();       // 所有权转移出 WarmBlock；idx 已标 cold
if let Some(ref persistence) = self.persistence {     // ← None 则整个块跳过
    for warm in evicted {
        if let Err(e) = persistence.write_block(warm.block_idx, &warm) {
            tracing::warn!(...);                      // ← Err 仅日志，warm 被 drop，不回 warm
        }
    }
}                                                     // ← evicted（含数据）在 scope 结束被 drop
```

两种丢数据场景：
1. **persistence == None**（无冷后端配置）：`evicted` Vec 在函数结束时 drop。压缩数据被销毁，但 `cold_blocks` 仍记录 idx 为 cold。→ **静默永久数据丢失**。
2. **write_block 返回 Err**（磁盘满/I/O 错误）：`warm` 被 for 循环消费（owned），错误仅 `tracing::warn!`，不重新加入 warm。idx 仍为 cold。→ **静默永久数据丢失**。

tiered_store 的 `evict_one`（tier_ops.rs:56-63）设计——先从 warm_blocks 移除 + 标 cold + 返回所有权——使得**调用方失败时无法回滚**（数据已不在 warm，API 不提供反向恢复除非显式 add_warm，而 pax_table_tiered 从不在失败时调 add_warm）。

**后果放大**：Cold→Hot 恢复（ensure_block_hot，pax_table_tiered.rs:35-60）对丢失块调 `read_block(...).unwrap_or(None)` **吞掉读取错误**，静默返回。block.evicted 保持 true、columns 为空（demote 时 clear，:99）。后续读取返回**空/陈旧数据无错误**——把写入时的丢失转化为**静默读取损坏**。

| 反证尝试 | 结论 |
|---|---|
| persistence 在生产中总是 Some | 即使总是 Some，write_block 可因磁盘满/I/O 错误失败。Err 路径同样丢数据 |
| evict_over_budget 只在内存压力时触发，很少 | 正因在压力时触发，I/O 错误概率更高（磁盘满正是压力的来源）。最坏组合 |
| lost 块可从 WAL 恢复 | WAL 已被 checkpoint 轮转（18-pax 🔴-1/17-wal）。且 demote 后 columns 已 take/clear，内存中也不再有 |
| tiered_store 提供 add_warm 恢复 API | 正确——但 pax_table_tiered.rs:102-109 **从不在失败时调用它**。API 存在 ≠ 被使用 |

**无法反证**。这是数据库最严重级别的缺陷——**静默永久数据丢失 + 读取损坏**。修复：write_block 失败时将 warm 重新 add_warm 并标 idx 为 warm（回滚淘汰）；persistence == None 时不淘汰（或配置期校验禁止 None + 分层）。

---

## 🟠-1 — GC 路径不咨询 MVCC 时间戳 Oracle，可能回收活跃事务引用的版本

**位置**：
- GC 编排：`gc_worker/worker.rs` + `bitcask_backend/open.rs:83-92,141-150`
- MVCC Oracle：`pks_backend/timestamp.rs`

**缺陷**：`gc_worker` 的 `check_fn` = `engine.sealed_region_count() >= threshold`，`compact_fn` = `engine.compact()`。**两者都不读取** `TimestampOracle::min_active_ts()`（timestamp.rs:64）。该 Oracle 跟踪活跃事务并暴露 min_active_ts 正是为 GC 安全设计，但 **GC 编排路径从不消费它**。

长跑事务的快照引用了被覆写/删除的 key 版本时，compact 可能回收该版本——compact 是否内部咨询 min_active_ts 在本审计范围外（在 bitcask engine 内部），但 GC 触发层**无安全检查**是确定的。

| 反证尝试 | 结论 |
|---|---|
| engine.compact() 可能内部检查 min_active_ts | 可能——但 GC 编排层不传递/检查是确定的 wiring gap。需核实 compact 实现。若 compact 也不检查，则为活跃数据被回收的 P0 |
| 生产用 start_with_callbacks 而非 start | 正确——start_with_callbacks（open.rs:93,151）的 compact_fn 就是 engine.compact()，不含 MVCC 检查 |

**修复**：compact_fn 传入 min_active_ts，或在 engine.compact 内部强制检查。

---

## 🟠-2 — min_active_ts() 锁中毒返回 u64::MAX → GC 认为"一切可回收"

**位置**：`pks_backend/timestamp.rs:64-68`（已亲自核验）

```rust
pub fn min_active_ts(&self) -> u64 {
    self.active_txns
        .read()
        .map(|active| active.iter().copied().min().unwrap_or(u64::MAX))
        .unwrap_or(u64::MAX)    // ← 锁中毒 → u64::MAX
}
```

**缺陷**：`RwLock::read()` 中毒（任意持有写锁的线程 panic）→ `.unwrap_or(u64::MAX)` → 返回 u64::MAX = "无活跃事务" = "一切可回收"。如果 GC 消费 min_active_ts（当前不直接消费，见 🟠-1），中毒后 GC 会回收活跃事务的数据。

同模块的 `is_active`（:56-60）中毒返回 false、"不在活跃集中"；`active_count`（:72-76）中毒返回 0。**一致地在中毒后假装无活跃事务**——对 GC 消费方是最危险的默认值。

| 反证尝试 | 结论 |
|---|---|
| 中毒意味着系统已损坏，数据安全是次要的 | 中毒仅表示持锁线程 panic，不代表数据损坏。GC 仍运行。假装无活跃事务 → 回收活跃数据 = 真实数据损坏。应返回 Err 或停止 GC |
| 当前 GC 不直接消费 min_active_ts | 🟠-1 的修复（接通 GC↔Oracle）会使此 bug 变活。两个 🟠 必须一起修 |

**修复**：中毒返回 Err（拒绝 GC）或至少 u64::MIN（最保守）。

---

## 🟠-3 — TimestampOracle::begin 有分配-注册窗口，并发 GC 可能漏看新事务

**位置**：`pks_backend/timestamp.rs:31-37` `begin()`

**缺陷**：`begin()` 先 `fetch_add` 分配 ts 并返回，**然后**获取写锁插入 active_txns。窗口内：一个 ts 已分配并返回给调用方，但尚未注册。并发 `min_active_ts()` reader 看不到它。如果 GC 在此窗口内用 min_active_ts 判断安全水位，可能认为该 ts 之前的数据都可回收——而新事务即将使用它。

| 反证尝试 | 结论 |
|---|---|
| 窗口极小 | 正确——但与 🟠-1/🟠-2 叠加时（GC 接通 + 中毒返回 MAX）非微不足道 |
| 先插入再分配 ts 可避免 | 或在持锁内原子分配+插入。当前实现非原子 |

**修复**：在写锁内 `fetch_add` + insert，原子化。

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `worker.rs:85-97` `run` | 快照 `regions_needing_gc()` 后释放读锁再 compact_fn。区域状态可变（TOCTOU）。仅当 compact 幂等时无害。 |
| 🟡-2 | `worker.rs:20` `GcWorker::start` (region_managers 变体) | 零生产调用方（仅测试）。生产用 `start_with_callbacks`。 |
| 🟡-3 | `tier_ops.rs` size_aware_promote_allowed false 时 | `ensure_block_hot`（pax_table_tiered.rs:63-71）no-op，evicted 块永远不被服务 → 读空数据。过大块永久饿出 Hot。 |
| 🟡-4 | `camal_tuner/mod.rs:55-59` `store_camal_params` | 两个 RwLock（params + latest_table）非原子更新。reader 可见 latest_table 但 params 中无对应条目 → 返回 None（fallback default）。无害但非原子。 |
| 🟡-5 | `camal_tuner/mod.rs:29` CamalParamsCache | HashMap 无容量上限/无淘汰。按表名增长——实际有界于 schema 大小，低风险。 |
| 🟡-6 | `filter.rs:48` RegexCache | `.lock().ok()?` 吞中毒 → None → 模式按不匹配处理。安全降级。 |
| 🟡-7 | `serialize.rs:78` `deserialize_row_from_bytes` | 构造 `Row { field_names: vec![], values: <可能非空> }` 违反 field_names.len()==values.len() 不变量。当前因 field_names=[] 不 panic（无索引）。**全树零调用方**——死代码。 |

---

## ⚪ 级（死代码）

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `serialize.rs:78` `deserialize_row_from_bytes` | 零调用方 + 违反 Row 不变量。应删。 |
| ⚪-2 | `worker.rs:20` `GcWorker::start`、`:60` `run` | 仅测试。生产用 start_with_callbacks。 |
| ⚪-3 | `noop.rs` `NoopGcWorker` | re-export 但仅测试实例化。 |
| ⚪-4 | `filter.rs:90` `clear_regex_cache` | 仅测试。 |
| ⚪-5 | `tuner.rs:265` `CamalTuner::record_observation` | 仅测试。 |

---

## 系统性观察

1. **"丢所有权 + 无回滚" API 设计**（🔴-1）：tiered_store 的 evict_one 返回 WarmBlock 所有权并在返回前标 cold——调用方失败时数据已不在 warm 且 API 不自动回滚。这是 API 设计层面的数据丢失陷阱。与 18-pax 的"写了不读"、17-wal 的"ARIES 写了不用"同类——**状态被持久化/转移但不被正确消费/恢复**。

2. **锁中毒 swallow-and-default 模式**（🟠-2、🟡-6）：timestamp.rs 中毒返回"最宽松"默认值（MAX=无事务=全可回收），regex cache 中毒返回"最严格"（不匹配）。**方向不一致**——对安全关键路径应用"最保守"默认。与 16-bitcask_backend 的 txn_journal lock `.ok()` 吞中毒同类。

3. **GC↔MVCC 断线**（🟠-1）：Oracle 设计了 min_active_ts 但 GC 不消费——与 17-wal 的 ARIES 设计了但不接通、18-pax 的 delta 设计了但不读回是同一模式：**安全基础设施存在但未连线**。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 必修 | 🔴-1 | Warm→Cold 淘汰静默丢数据 | 中（write_block 失败回滚 + None 时不淘汰） |
| P1 应修 | 🟠-1 | GC 不咨询 MVCC Oracle | 中（传递 min_active_ts 到 compact） |
| P1 应修 | 🟠-2 | min_active_ts 中毒返回 MAX | 极低（改 unwrap_or 值或返回 Err） |
| P2 可修 | 🟠-3 | begin 分配-注册窗口 | 低（锁内原子化） |
| P3 宜修 | 🟡-1~7 | TOCTOU/非原子/饿死 | 各自低 |
| 清理 | ⚪-1~5 | 删死代码 | 极低 |

---

## 反证尝试记录

- 🔴-1：4 条反证全失败。persistence 即使 Some，write_block 失败仍丢数据；tiered_store 有 add_warm 但 pax_table_tiered 不在失败时调用。
- 🟠-1：2 条反证均指向"需核实 compact 内部"而非"GC 编排层有检查"。编排层无检查是确定的。
- 🟠-2：2 条反证均指向"与 🟠-1 一起修"而非"返回 MAX 是安全的"。

---

## 验证门

- [x] 🔴-1 的 pax_table_tiered.rs:102-109 已亲自 Read 核验
- [x] 🟠-2 的 timestamp.rs:64-68 已亲自 Read 核验
- [x] eval_filter_op 类型安全已由子代理逐分支确认（as_f64/as_str → None → false）
- [x] 反证表无空行
- [x] 无 unsafe（除 SmallStr，已确认健全）
