# storage/observer + observe 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/storage/observer.rs`（251 行）+ `src/storage/observe.rs`（162 行）= 413 行
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `observer.rs` — 生产观察者系统（`ObserverSystem` + `ObserverEntry` + push 订阅 + `dispatch_event`）
- `observe.rs` — 遗留观察者系统（`ChangeBus` / `ChangeEvent` / `ChangeObserver` / `ChangeOp`）

**没审什么**：`storage/observe_tests.rs` / `storage/storage_observe_tests.rs`（仅测试 `ChangeBus`）。

**前置说明**：audit-reports/02 §5.1.2 和 audit-reports/04 已对本模块的分布式侧（`cdc_stream_for` + `CdcStream` unbounded growth）做过专项审计。本报告补全对 `ObserverSystem` 核心 + 遗留 `ChangeBus` 的逐行源码复核。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `ObserverSystem::dispatch_event` 读锁释放后再回调 | `observer.rs:127-143` | B40 修复：先 `read_or_recover` 收集 callback 向量，释放锁后再 `for callback in matched_callbacks` 调用。避免死锁 + 避免回调中持有写锁 |
| `register_push_subscription` 队列长度上限 | `observer.rs:181` | `q.len() < 1000` 硬上限，防止慢消费者 OOM |
| `ChangeBus::notify` retain 移除慢消费者 | `observe.rs:122-133` | `try_send` 失败 → `retain` 移除。慢消费者自动淘汰，不阻塞其他订阅者 |
| `ChangeBus` 有界 channel | `observe.rs:92,103` | `sync_channel(4096)` 替代无界 channel，#9 FIX 防止 OOM |
| `EVENT_SEQ` 原子序列号 | `observer.rs:23` + `observe.rs:64` | 仅用于 ID/LSN 生成，`Relaxed` ordering 足够（不依赖跨线程可见性的数据） |
| `event_buffer` 10000 条上限 | `observer.rs:117-125` | `MAX_EVENTS_PER_TABLE = 10000`，超限 `drain` 最旧事件，防止内存无限增长 |

---

## 2. 必须修（🔴）

### 🔴-1 — `observe.rs` 定义与 `protocol/event.rs` 同名 `ChangeEvent` 类型，语义不同

**位置**：
- `storage/observe.rs:22-32` — `ChangeEvent { table: String, key: Vec<u8>, op: ChangeOp, lsn: u64 }`
- `protocol/event.rs:14-20` — `ChangeEvent { event_type: ChangeEventType, table: String, id: String, data: HashMap, timestamp: u64 }`

**现象**：两个 `ChangeEvent` 结构体字段完全不同：
- `observe.rs` 版本：面向存储层变更（`key: Vec<u8>` / `op: ChangeOp` / `lsn: u64`）
- `protocol/event.rs` 版本：面向 DSQP 协议（`event_type: ChangeEventType` / `id: String` / `data: HashMap` / `timestamp: u64`）

`observer.rs` 正确使用了 `protocol::ChangeEvent`（`:20` `use crate::protocol::ChangeEvent`），生产路径无冲突。

但 `observe.rs` 的 `ChangeEvent` 仍通过 `storage/mod.rs` 导出（`pub mod observe`），任何外部代码 `use crate::storage::observe::ChangeEvent` 会拿到存储层版本，与 `crate::protocol::ChangeEvent` 同名不同结构。

**验证门**：
- 🔍 `grep -rn "storage::observe::ChangeEvent" src/ --include="*.rs"` → 仅 `observe.rs` 定义 + `observe_tests.rs` / `storage_observe_tests.rs`。**生产代码零引用**。
- 🔍 `grep -rn "ChangeObserver" src/ --include="*.rs"` → 仅 `observe.rs` 定义 + 测试文件。**生产代码零引用**。

**结论**：当前生产路径无冲突（`observer.rs` 用 `protocol::ChangeEvent`），但 `observe.rs` 的 `ChangeEvent`（存储层版本）和 `ChangeObserver` 是**死代码 + 命名空间污染**。如果有人未来 `use crate::storage::observe::ChangeEvent`，会拿到与 `protocol::ChangeEvent` 同名但字段不同的类型，编译器不会报错（取决于 use 路径），但运行时字段不匹配导致数据丢失或 panic。

**注意**：`ChangeBus` 和 `ChangeOp` **不是死代码**：
- `ChangeBus` 在 `executor/state.rs:249` 构造，在 `executor/dispatch_post.rs:396` 调用 `notify`
- `ChangeOp` 在 `executor/dispatch_post.rs:391-393` 将 `ChangeEventType` 映射为 `ChangeOp::Insert/Update/Delete`

**修复方向**：
- 选项 A（推荐）：删除 `observe.rs` 中的 `ChangeEvent` 和 `ChangeObserver`（保留 `ChangeBus` / `ChangeOp` / `ChangeBus::notify` 供 `dispatch_post.rs` 使用）。
- 选项 B：保留但标记 `#[deprecated(note = "use ObserverSystem + protocol::ChangeEvent")]`。

---

## 3. 应该修（🟠）

### 🟠-1 — `register_filtered_observer` 死代码（`#[allow(dead_code)]` 自证）

**位置**：`observer.rs:87-103`

```rust
#[allow(dead_code)]
pub fn register_filtered_observer(
    &self,
    table: &str,
    filters: HashMap<String, serde_json::Value>,
    callback: impl Fn(&ChangeEvent) + Send + Sync + 'static,
) -> u64 {
```

**现象**：函数被 `#[allow(dead_code)]` 标记。grep 确认**零外部调用**。但实现完整：
- 创建 `ObserverEntry { filters: Some(filters), ... }`
- `dispatch_event` 的过滤器逻辑（`:132-136`）确实会调用 `event_matches_filters`

**矛盾**：实现了过滤逻辑但入口函数标记为死代码。如果确实需要过滤，应删除 `#[allow(dead_code)]` 并在 `agent_memory.rs` / `execute_observe` 中接线。如果不需要，删除整个函数。

**验证门**：
- 🔍 `grep -rn "register_filtered_observer" src/ --include="*.rs"` → 仅 `observer.rs:88` 定义。
- 🔍 `dispatch_event` 的过滤器逻辑（`:132-136`）存在且正确，证明作者**意图**使用过滤，但入口被遗忘。

**修复方向**：
- 如果产品需要 push 订阅过滤：在 `agent_memory.rs:34` `register_push_subscription` 中传递 filters。
- 如果不需要：删除 `register_filtered_observer` + `dispatch_event` 中的过滤器分支 + `event_matches_filters` 函数。

---

### 🟠-2 — `push_queues` 无容量上限（除单队列 1000 条外）

**位置**：`observer.rs:174`

```rust
crate::lock_util::write_or_recover(&self.push_queues).insert(id, Vec::new());
```

**现象**：`push_queues: RwLock<HashMap<u64, Vec<ChangeEvent>>>` 中每个 subscription_id 对应一个 `Vec`。单个队列有 1000 条上限（`:181`），但**订阅数量无上限**。

如果客户端恶意调用 `execute_observe` 创建大量订阅（每个 `subscription_id` 对应一个 `Vec::new()`），`push_queues` 会无限增长。

**当前影响**：低。`execute_observe` 无认证（单 API key 模式），但客户端需主动创建订阅，且每个订阅只占一个 `Vec` 头（空队列不占事件内存）。

**修复方向**：限制最大订阅数（如 `MAX_PUSH_SUBSCRIPTIONS = 1000`），超限返回 `PksError::ResourceExhausted`。

---

## 4. 可以修（🟡）

### 🟡-1 — `prune_events` 死代码

**位置**：`observer.rs:228-236`

```rust
#[allow(dead_code)]
pub fn prune_events(&self, table: &str, keep_last: usize) {
```

grep 确认零外部调用。功能本身正确（保留最近 N 条事件），但死代码。

---

### 🟡-2 — `drain_push_events` 订阅 ID 不验证归属

**位置**：`observer.rs:201-207`

```rust
pub fn drain_push_events(&self, subscription_id: u64) -> Vec<ChangeEvent> {
    let mut queues = crate::lock_util::write_or_recover(&self.push_queues);
    queues
        .get_mut(&subscription_id)
        .map(std::mem::take)
        .unwrap_or_default()
}
```

**现象**：任何客户端只要知道 `subscription_id`（全局自增，可猜测），就能 drain 任意订阅的事件队列。注释（`:198-200`）承认此问题："未来引入多用户/多租户时，需在此处校验 subscription_id 归属"。

**当前影响**：🟡 低。单 API key 模式下所有请求共享同一 key，IDOR 不成立。

---

## 5. 系统性观察

### 5.1 双观察者系统并存

```
storage/observe.rs (部分死代码) — ChangeBus(生产) / ChangeOp(生产) / ChangeEvent(死代码) / ChangeObserver(死代码)
storage/observer.rs (生产)      — ObserverSystem / ChangeEvent(协议层) / push 订阅
executor/agent_memory_helpers   — 调用 ObserverSystem
executor/dispatch_post.rs       — 调用 ChangeBus::notify
```

`ChangeBus` 和 `ChangeOp` 通过 `dispatch_post.rs` 接入生产路径；`ChangeEvent`（存储层）和 `ChangeObserver` 是死代码。

### 5.2 ObserverSystem vs ChangeBus 功能对比

| 功能 | ObserverSystem (生产) | ChangeBus (生产) |
|------|----------------------|-------------------|
| Push 订阅 | `register_push_subscription` | `subscribe` (无过滤) |
| Pull 拉取 | `pull_events` | `ChangeObserver::recv` (channel，死代码) |
| 事件缓冲 | `event_buffer` + 10000 上限 | 无缓冲（直接 channel） |
| 过滤 | `event_matches_filters` | 无 |
| 慢消费者处理 | 1000 条上限 + drop | retain 移除 |
| 生产接线 | agent_memory + cdc | dispatch_post.rs → ChangeBus::notify |

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🔴-1 `observe.rs` 命名冲突（ChangeEvent + ChangeObserver 死代码） | 高 | < 10 分钟（删除死代码部分） | 中（消除未来混淆） | 确认无外部引用 |
| 🟠-1 `register_filtered_observer` 死代码 | 中 | < 15 分钟 | 中（过滤逻辑已实现但未接线） | 产品决策：是否需要过滤 |
| 🟡-1 `prune_events` 死代码 | 低 | < 5 分钟 | 低 | 无 |
| 🟡-2 `drain_push_events` IDOR | 低 | ~30 分钟 | 低（单 key 模式不适用） | 多租户架构 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🔴-1 | `observe.rs:22-32` vs `protocol/event.rs:14-20` | grep `storage::observe::ChangeEvent` 全仓 → 仅测试文件 | **推翻失败** → 确实是死代码 |
| 🔴-1 | `storage/mod.rs` | 检查 `pub mod observe` 导出 → 确认导出 | **推翻失败** → 命名空间确实存在 |
| 🔴-1 | `executor/state.rs:249` | grep `ChangeBus::new()` → 生产代码使用 | **反证成功** → ChangeBus 不是死代码 |
| 🔴-1 | `executor/dispatch_post.rs:391-397` | grep `ChangeOp` / `change_bus.notify` → 生产代码使用 | **反证成功** → ChangeOp 不是死代码 |
| 🟠-1 | `observer.rs:87-103` | grep `register_filtered_observer` 全仓 → 零调用 | **推翻失败** → 确实是死代码 |
| 🟠-1 | `observer.rs:132-136` | 读 `dispatch_event` 过滤器逻辑 → 存在且正确 | **反证成功** → 过滤逻辑已实现但入口未接线 |
| 🟡-2 | `observer.rs:201-207` | 读注释 `:198-200` → 明确承认 IDOR 风险 | **反证成功** → 确实是已知未修复 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> ObserverSystem 无 generation fence，但它是事件观察者，不修改数据

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> dispatch_event 逐个事件遍历，非批处理。事件数通常 < 1000，可接受

[ ] 所有存储 key 的哈希强吗?
    -> push_queues 用 u64 subscription_id 作为 key，event_buffer 用 String table 作为 key，非哈希索引

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> RwLock 保护所有状态，dispatch_event 读锁释放后再回调（避免死锁）

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> observe.rs: ChangeEvent(存储层) + ChangeObserver
    -> observer.rs: register_filtered_observer + prune_events

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> observer.rs:181 注释"1000 条上限"与实现一致
    -> observe.rs:92,101 注释"有界 channel 4096"与实现一致

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```

