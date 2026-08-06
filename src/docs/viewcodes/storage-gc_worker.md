# storage/gc_worker/ 模块审计报告

> 审计日期：2026-08-07
> 审计方法：AUDIT-SOP.md §3 逐类核查 + 全文件精读 + 全仓生产调用点 grep
> 范围：`src/storage/gc_worker/` 全部 3 文件（~260 行）
> **100% 源码复核：2026-08-07 完成 — 全部 9 项 findings 经 Read + grep 验证，0 项推翻**

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/gc_worker/{mod,worker,noop}.rs` + grep 全仓 `GcWorker::start`/`start_with_callbacks`/`gc_trigger_count` 调用点
- **结论**: 🔴-1 `shutdown()` 仅 unpark 不 join CONFIRMED（`worker.rs:193-198` vs `Drop:210-218`）；🔴-2 两入口线程名均为 `pks-gc-worker` CONFIRMED（`worker.rs:39,137`）；🟠-1 `region_ids` 丢弃 CONFIRMED；🟠-2 `threshold` 死参数 CONFIRMED；🟠-3 计数器提前递增 CONFIRMED；🟡-1 `start()` 死代码 CONFIRMED（grep 零生产调用）；🟡-2 `NoopGcWorker` 缺 `gc_trigger_count` CONFIRMED；🟡-3 `gc_counter` 生产未观测 CONFIRMED；🟡-4 注释"无可变状态"与 `gc_counter` Mutex 矛盾 CONFIRMED
- **订正**: 无

---

---

## 1. 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 17 | 模块声明 + 导出 NoopGcWorker / GcWorker |
| `worker.rs` | 219 | GcWorker 实现：双模式启动（start / start_with_callbacks）+ 主循环 + shutdown |
| `noop.rs` | 12 | NoopGcWorker 空实现占位 |

**设计意图：** 后台 GC worker 定期检查已封存 Region 的死数据比例，超过阈值时触发 compact。仅在 Server/Standard 模式下运行；Embedded 模式跳过。

---

## 2. 生产调用点验证

| 入口 | 生产调用点 | 状态 |
|------|-----------|------|
| `GcWorker::start` | **零生产调用**（grep: 仅 `tests_basic.rs` / `tests_multi_table.rs` / `tests_data_integrity.rs`） | 🟡 死代码路径 |
| `GcWorker::start_with_callbacks` | `src/storage/bitcask_backend/open.rs:126` (open_memory) + `:261` (open_path) | ✅ 生产在用 |
| `NoopGcWorker::start` | **零生产调用**（仅测试文件调用） | 🟡 测试专用 |
| `GcWorker::gc_trigger_count` | **零生产调用**（grep: 仅 `worker.rs` 定义 + 测试文件） | 🟡 生产未观测 |

---

## 3. 审计发现

### 🔴 严重（2 项）

#### gc_worker-🔴-1: worker.rs:193-198 — `shutdown()` 不等待线程终止；只有 `Drop` 会 join

```rust
// worker.rs:193-198
pub fn shutdown(&self) {
    self.shutdown.store(true, Ordering::Relaxed);
    if let Some(handle) = &self.thread {
        handle.thread().unpark();   // ← 仅唤醒，不 join
    }
    // 返回时线程可能仍在运行
}

// worker.rs:210-218 — 唯一阻塞点
impl Drop for GcWorker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            handle.thread().unpark();
            let _ = handle.join();   // ← 只有这里等待
        }
    }
}
```

**分类：** 3-CORRECTNESS（线程安全 / 关闭正确性）
**影响：** `shutdown()` 文档描述为"non-blocking"，但 `GcWorker` 文档字符串（mod.rs:9）说"Dropping this stops the worker."。唯一真正等待的是 `Drop`。任何调用 `shutdown()` 后依赖 GC 线程已终止的代码（如销毁共享状态）会发生竞态。这是一个陷阱 API。
**建议：** 明确文档化 `shutdown()` 是非阻塞的，并建议调用 `Drop`（或显式 `join`）等待终止；或提供 `shutdown_and_join()`。

---

#### gc_worker-🔴-2: worker.rs:39, 137 — `start()` 和 `start_with_callbacks()` 使用相同线程名导致静默二次实例失败

```rust
// start():
std::thread::Builder::new().name("pks-gc-worker".into())   // line 39

// start_with_callbacks():
std::thread::Builder::new().name("pks-gc-worker".into())   // line 137
```

**分类：** 3-CORRECTNESS（线程安全）
**影响：** `std::thread::Builder::name()` 在线程名已被占用时返回错误。如果 `start()` 和 `start_with_callbacks()` 同时使用，第二次调用会失败，`.ok()?` 静默返回 `None`。当前潜在风险因为仅 `start_with_callbacks` 在生产使用；但如果未来有代码调用 `start()`，会静默丢失 GC。
**建议：** 两个入口使用不同线程名（`pks-gc-worker` / `pks-gc-worker-cb`），或统一为一个入口。

---

### 🟠 高（3 项）

#### gc_worker-🟠-1: worker.rs:85-102 — `start()` 模式中 `region_ids` 被计算后丢弃

```rust
// worker.rs:85-102
let tables: Vec<(String, Vec<u32>)> = {
    let mgrs = region_managers.read();
    mgrs.iter().filter_map(|(table, mgr)| {
        let needing_gc = mgr.regions_needing_gc();  // 返回 Vec<u32>
        if needing_gc.is_empty() { None } else { Some((table.clone(), needing_gc)) }
    }).collect()
};

for (table, region_ids) in tables {
    tracing::info!(table = %table, regions = ?region_ids, "GC triggered");
    compact_fn(&table);   // ← region_ids 被丢弃，回调只拿 &str
}
```

**分类：** 3-CORRECTNESS（GC 逻辑 bug）
**影响：** `RegionManager` 已识别出**哪些 region**需要 GC，但 `region_ids` 在日志打印后被丢弃。`compact_fn` 的回调签名 `Fn(&str)` 只接收表名。如果 compaction 开销大且仅部分 region 需要，这导致不必要的全表 compaction。
**建议：** 将 `region_ids` 传入回调（需改回调签名），或在回调内重新查询。

---

#### gc_worker-🟠-2: worker.rs:30, 60-67 — `threshold` 配置值被接受但在 `run()` 中从未使用

```rust
// worker.rs:30
let threshold = config.gc_dead_ratio_threshold;

// worker.rs:64-67 — 参数传入但函数体内从未读取
fn run(
    ...
    threshold: f64,   // ←  accepted, never referenced
    ...
) {
    loop {
        // threshold is never read in this function body
    }
}
```

**分类：** 3-CORRECTNESS（误导参数）
**影响：** 运维调整 `gc_dead_ratio_threshold` 期望控制 GC 激进程度。在 `start()` 路径中，值被静默丢弃——实际过滤在 `RegionManager::regions_needing_gc()` 内使用独立标准。`threshold` 参数是死代码，误导运维和审查者。
**建议：** 移除 `threshold` 参数及其读取，或在 `run()` 中实际使用它过滤 `needing_gc` 结果。

---

#### gc_worker-🟠-3: worker.rs:183-184 — 压缩被跳过时计数器仍增加

```rust
// worker.rs:178-185 (callback mode)
if check_fn() {
    tracing::info!("GC triggered (callback mode)");
    compact_fn();
    if let Ok(mut counter) = gc_counter.lock() {   // line 183
        counter.increment("callback");              // line 184 — 总是执行
    }
}

// open.rs:113-121 — compact_fn 可能不执行压缩就返回
let compact_fn = Arc::new(move || {
    if oracle_for_compact.active_count() > 0 {
        tracing::info!("GC compact 推迟：检测到活跃事务...");
        return;   // ← 未压缩，但 counter 已增加
    }
    if let Err(e) = engine_for_compact.compact() { ... }
});
```

**分类：** 3-CORRECTNESS（竞态 / 指标膨胀）
**影响：** `gc_trigger_count()` 返回 GC 循环**调用**压缩回调的次数，而非实际成功压缩的次数。当活跃事务导致回调提前返回时指标被夸大，使其对监控实际 GC 压力或检测压缩吞吐量毫无用处。
**建议：** 将计数器移到 `compact_fn` 成功返回后递增；或拆分为 `gc_invocations` / `gc_successes` 两个指标。

---

### 🟡 中（4 项）

#### gc_worker-🟡-1: worker.rs:20-57 — `start()` 在生产中完全是死代码

**证据：** 全仓 `grep` 显示 `GcWorker::start` 零生产调用点（全部在 `gc_worker_tests.rs` / `tests_basic.rs` / `tests_multi_table.rs` / `tests_data_integrity.rs`）。生产 exclusively 使用 `start_with_callbacks`。
**影响：** 维护负担；对 `run()` 的 bug 修复可能遗漏 `run_callbacks()`（反之亦然）。两个函数共享逻辑但独立复制。未来贡献者可能误调用 `start()` 以为它受支持。
**建议：** 标记 `start()` 为 `#[cfg(test)]` 或删除，统一为 `start_with_callbacks`。

---

#### gc_worker-🟡-2: noop.rs:1-12 — `NoopGcWorker` 缺少 `gc_trigger_count()` — 无统一 trait

```rust
pub struct NoopGcWorker;
impl NoopGcWorker {
    pub fn start() -> Self { Self }
    pub fn shutdown(&self) {}   // ← 无 gc_trigger_count()
}
```

**影响：** 任何想在 `GcWorker` 和 `NoopGcWorker` 之间多态化的代码无法调用 `gc_trigger_count()`。无统一 trait——两种类型独立实现方法。
**建议：** 提取 `GcWorkerTrait` 或至少为 `NoopGcWorker` 添加 `gc_trigger_count() -> u64`。

---

#### gc_worker-🟡-3: worker.rs:14, 202-207 — `gc_counter` 在生产代码中从未被读取

```rust
// worker.rs:14
gc_counter: Arc<Mutex<crate::storage::crdt::GCounter>>,

// worker.rs:202-207
pub fn gc_trigger_count(&self) -> u64 {
    match self.gc_counter.lock() {
        Ok(counter) => counter.value(),
        Err(_) => 0,
    }
}
```

**影响：** `gc_trigger_count()` 仅在测试文件调用。`gc_counter` 字段和 `Arc<Mutex<>>` 分配在每个 `GcWorker` 实例上生产环境从不观测。
**建议：** 如果指标对生产有用，接入 observability 层；否则标记为测试专用。

---

#### gc_worker-🟡-4: mod.rs:12 — 文档注释声称"自身无可变状态"但 `gc_counter` 是 Mutex

```rust
/// 线程安全：通过 Arc 共享 RegionManager，自身无可变状态。
mod worker;
```

```rust
// worker.rs:14 — 实际有可变状态
gc_counter: Arc<Mutex<crate::storage::crdt::GCounter>>,
```

**影响：** 模块级文档字符串断言 worker 无可变状态，但实际有：`gc_counter` 字段受 `Mutex` 保护，每个 GC 周期都被写入（lines 105-107, 183-184）。误导评论。
**建议：** 更新注释为"自身无业务可变状态（gc_counter 为 CRDT 指标，不影响 GC 正确性）"或类似。

---

## 4. 审计统计

| 严重度 | 数量 |  Top 项 |
|--------|------|---------|
| 🔴 严重 | 2 | shutdown() 不 join / 线程名冲突 |
| 🟠 高 | 3 | region_ids 丢弃 / threshold 死参数 / 计数器提前递增 |
| 🟡 中 | 4 | start() 死代码 / 无统一 trait / gc_counter 生产未用 / 注释撒谎 |

---

## 5. 建议优先级

1. **P0**：将 `start()` 标记 `#[cfg(test)]` 或删除，消除死代码路径和线程名冲突风险。
2. **P1**：修正 `shutdown()` 文档或提供 `shutdown_and_join()`，避免关闭竞态。
3. **P1**：修复 `region_ids` 丢弃 — 将 region 列表传入 compact 回调或改回调签名。
4. **P2**：移除或启用 `threshold` 参数；修复计数器在 compact 跳过时仍递增的问题。
5. **P3**：统一 `GcWorker` / `NoopGcWorker` trait；接入 `gc_trigger_count` 到 observability。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🔴-1 | `worker.rs:193-198` | 检查 `shutdown()` 是否在别处 join → 仅 `Drop::drop` 有 `handle.join()` | **推翻失败** → 确认仅 Drop 阻塞 |
| 🔴-2 | `worker.rs:39, 137` | 检查线程名是否不同 → 两者均为 `"pks-gc-worker"` | **推翻失败** → 确认同名冲突 |
| 🟠-1 | `worker.rs:85-102` | 检查 `compact_fn` 签名是否接收 region_ids → `Fn(&str)` 仅表名 | **推翻失败** → 确认丢弃 |
| 🟠-2 | `worker.rs:30, 64-67` | grep `threshold` 在 `run()` 体内 → 零引用 | **推翻失败** → 确认死参数 |
| 🟠-3 | `worker.rs:178-185` | 检查 `compact_fn` 提前返回路径 → `open.rs:115-120` 有 `return` | **推翻失败** → 确认计数器提前递增 |
| 🟡-1 | `worker.rs:20-57` | grep `GcWorker::start` 生产代码 → 零引用 | **推翻失败** → 确认死代码 |
| 🟡-2 | `noop.rs:1-12` | 检查 `NoopGcWorker` 方法集 → 仅 `start`/`shutdown` | **推翻失败** → 确认缺方法 |
| 🟡-3 | `worker.rs:202-207` | grep `gc_trigger_count` 生产代码 → 零引用 | **推翻失败** → 确认生产未观测 |
| 🟡-4 | `mod.rs:12` + `worker.rs:14` | 对比注释与字段 → `gc_counter: Arc<Mutex<>>` 是可变状态 | **推翻失败** → 确认注释撒谎 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> GC worker 不直接改数据，compact 通过 PksEngine::compact 间接修改

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> GC worker 不负责持久化，compact 路径在 engine 层

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路，不适用

[ ] 所有存储 key 的哈希强吗?
    -> gc_counter 用表名 String 作为 CRDT 维度，非安全关键路径

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> gc_counter 用 Mutex 保护；shutdown 用 AtomicBool

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> std::thread::spawn，JoinHandle 在 Drop 中 join

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 🟡-1 GcWorker::start

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> 🟡-4 mod.rs:12 注释"自身无可变状态"与 gc_counter Mutex 矛盾

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
