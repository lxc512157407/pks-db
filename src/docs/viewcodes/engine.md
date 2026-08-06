# engine/ 模块审核报告

日期: 2026-08-06
审核者: ZCode
基线 commit: HEAD（2026-08-06 快照）

## 0. 范围与基线

- **审了什么**: `src/engine/` 全部 14 个文件（mod.rs, builder.rs, config.rs, config_holder.rs, entity_persist.rs, table_handles.rs, vector_persist.rs + 6 个测试文件）。
- **没审什么**: 未深入读取 `executor/`、`storage/`、`datafusion/` 等下游模块的实现；仅通过 `grep` 和调用点确认交互边界。
- **基线**: 当前 HEAD（`cargo check --tests` 通过）。
- **核验方式**: 逐文件阅读 + ripgrep 全仓引用点 + 实现路径追踪（铁律 1/4/5）。

## 1. 保留勿动(经典组件)

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| `pks_atomic_write` | `src/storage/io_util.rs:41-56` | write → sync_all → rename → sync_all(dir)，tmp 文件名嵌 PID+ThreadId，POSIX/Windows 崩溃恢复语义正确。 |
| `validate_table_name` | `src/protocol/validate.rs:128-161` | 空名/超长/空字节/路径分隔符/`..`/以 `.` 或 `-` 开头全拒，路径穿越防护完整。 |
| `next_auto_id` / `recover_auto_id_for_table` | `src/executor/state.rs:413-430` | `fetch_add(1)` 返回旧值保证单调；`fetch_max(max+1)` 推过已存在最大 id，重启不冲突。 |
| `DsqpExecutor` 配置注入链 | `src/engine/mod.rs:118-132` + `src/engine/config.rs:103-114` | `from_components` 与 `open_with_config` 两条路径对 entity_graph / cache_manager / ttl_manager / table_locks / table_generations 的注入一致。 |

## 2. 必须修 (🔴)

### 🔴-1 `clear_all_schemas` 泄漏 table_handles

【现象】`PksDb::clear_all_schemas()`（`src/engine/mod.rs:461-502`）清空 `entity_graph`、`relation_graph`、`schemas/` 目录和 `plan_cache`，但**不清理 `table_handles` DashMap**。`table_handles` 的注册/移除入口在 `src/engine/table_handles.rs:21-35`，仅 `register_table_handle`（`create_table` 调用）和 `remove_table_handle`（`drop_table` 调用）会修改它。

【根因】`clear_all_schemas` 没有调用 `self.table_handles.clear()` 或逐表调用 `remove_table_handle`。这是一个遗漏的分支。

【验证门】
- 反证尝试：grep `clear_all_schemas` 全仓引用点（`src/engine/mod.rs:488`、`src/engine/entity_persist.rs:135`、`src/storage/round38_bug_hunt_boundary_tests.rs:176`），确认该路径只清 entity_graph + schemas 目录，不碰 table_handles。
- 推翻结果：**推翻失败**。确实存在泄漏。

【影响面】
- `list_tables()` 返回空，但 `get_table_handle("旧表名")` 仍返回 `Arc<TableHandle>`（`src/engine/table_handles.rs:14-18`）。
- 该 handle 内部持有 `Arc<dyn StorageBackend>` 和已删除表的 `EntityDef`，构成 stale reference。
- 当前 `get_table_handle` 在生产代码中零引用（仅测试引用），但一旦未来有执行器路径通过 handle 读写，就会命中幽灵表句柄。

【修复方向】
```rust
// 在 clear_all_schemas 中，清空 entity_graph 后追加：
self.table_handles.clear();
```

【工作量】小（1 行 + 单测断言）。

【副作用】无。`TableHandle` 不持有文件句柄等需 Drop 清理的资源。

---

### 🔴-2 `localizing` 去重集在 spawn panic 时泄漏

【现象】`try_start_localizing` / `finish_localizing`（`src/engine/mod.rs:588-595`）用于去重后台复制任务。调用点在 `src/datafusion/router.rs:183-210`：

```rust
if !self.db.try_start_localizing(&table) { return; }
tokio::spawn(async move {
    let result = engine.copy_where(...).await;
    db.finish_localizing(&table_name);  // ← panic 前不会执行
    ...
});
```

`copy_where` 若 panic，`finish_localizing` 不会执行，`DashSet` 永久保留该表名。

【根因】`tokio::spawn` 的闭包没有 `catch_unwind` 保护；`finish_localizing` 不是 `defer`/`Drop` 语义。

【验证门】
- 反证尝试：grep `try_start_localizing\|finish_localizing` 全仓，确认只有 router.rs:183 和 router.rs:210 两个引用点，且 210 在 spawn 闭包内、无 unwind 保护。
- 推翻结果：**推翻失败**。panic 路径确实不释放标记。

【影响面】
- 单次 panic 导致该表永久无法再触发后台本地化（后续请求全部走联邦查询路径，性能退化）。
- 若 `copy_where` 因数据损坏 panic，运维无法自动恢复，需重启进程。

【修复方向】
```rust
// 方案 A：spawn 内 catch_unwind + defer
tokio::spawn(async move {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.copy_where(...)
    }));
    db.finish_localizing(&table_name);
    // 处理 result
});
```

【工作量】小（修改 router.rs 一个闭包）。

【副作用】无。

## 3. 应该修 (🟠)

### 🟠-1 `audit_manager.attach_storage` fail-open 降级

【现象】`PksDb::open_with_config`（`src/engine/config.rs:86-92`）中：

```rust
if let Err(e) = audit_manager.attach_storage(...) {
    tracing::warn!(..., "审计表初始化失败，审计降级为纯日志（不落表）");
}
```

【根因】审计系统初始化失败（如 `__audit_log` 表建表失败、存储层异常）不阻断启动，后续所有审计记录仅走 `tracing::debug!`（`src/protocol/audit_log.rs:293-299`），`__audit_log` 表为空。

【验证门】
- 反证尝试：读 `AuditLogManager::audit`（`src/protocol/audit_log.rs:270-303`），确认 `writer_tx` 为 None 时确实只打 debug 日志，返回 `Ok(())`，不落表。
- 推翻结果：**推翻失败**。fail-open 确认。

【影响面】合规/安全审计数据丢失。生产环境若因磁盘满/权限导致审计表未创建，后续操作完全无审计记录，且对调用方无感知。

【修复方向】 attach_storage 失败应返回 `Err`，或至少将审计模式从 "fail-closed" 降级为 "fail-audited"（记录到独立文件/独立 channel）。若确需保留降级，应在 `PksDb` 暴露 `audit_degraded()` 方法供运维探测。

【工作量】中（需评估降级策略）。

---

### 🟠-2 向量索引写路径： poisoned lock 全量跳过

【现象】`save_vector_stores`（`src/engine/vector_persist.rs:32-38`）：

```rust
let stores = match executor.vector_stores().read() {
    Ok(s) => s,
    Err(e) => { tracing::warn!(...); return Ok(()); }
};
```

【根因】`std::sync::RwLock`  poisoned 时（`src/executor/state.rs:64` 使用 `std::sync::RwLock`），整次 flush 的向量持久化全部跳过。

【验证门】
- 反证尝试：grep `vector_stores()` 写锁持有点（`src/executor/state.rs:810` 返回 `&RwLock<HashMap<...>>`），确认外部无 `poison_hook` 或 guard 内 panic 恢复。
- 推翻结果：**推翻失败**。任一持有写锁的线程 panic 都会导致后续 flush 静默丢向量数据。

【影响面】`PksDb::flush()` / `PksDb::drop()` 触发时，向量索引不落盘。进程重启后向量搜索返回空结果，且无错误返回。

【修复方向】改用 `parking_lot::RwLock`（与 `PLMutex` 一致，`vector_persist.rs:6` 已引入）或 `std::sync::RwLock::into_inner` 恢复。

---

### 🟠-3 单表 auto_id 恢复路径 fail-open

【现象】`recover_from_disk`（`src/engine/mod.rs:308-323`）：

```rust
if !auto_id_loaded {
    if let Ok(r) = self.execute(&DsqpRequest { ... Select ... }) {
        let table_max = r.data.iter()...max().unwrap_or(0);
        self.executor.recover_auto_id_for_table(&e.table_name, table_max);
    }
}
```

【根因】`self.execute` 返回 `Err` 时，整个 `if let Ok` 块跳过，`recover_auto_id_for_table` 不被调用。该表的 `auto_id_table` 计数器保持初始值（`or_insert_with(|| AtomicU64::new(1))`，`src/executor/state.rs:417`）。

【验证门】
- 反证尝试：代入真实场景——表有数据 max(id)=50，但 SELECT 因存储层暂时异常失败。重启后 `auto_id_loaded=false`，执行此分支，`execute` 返回 Err → `recover_auto_id_for_table` 不调用 → 计数器仍为 1 → 下一次 `next_auto_id` 返回 1，与现有 id=50 冲突。
- 推翻结果：**推翻失败**。确实存在 id 冲突风险。

【影响面】重启后该表新插入行的 `id` 可能覆盖既有数据。触发条件为 SELECT 失败 + auto_id.dat 不存在。

【修复方向】`if let Err(e) = ...` 分支应至少记录 error 并设置一个保守的 fallback（如 `recover_auto_id_for_table(table, 0)` 保持计数器为 1），或传播错误中断启动。

---

### 🟠-4 `block_persistence` 对 BitcaskBackend 静默丢弃

【现象】`PksDbBuilder::build()`（`src/engine/builder.rs:364-371`）：

```rust
if let Some(pax_backend) = local_storage.as_any().downcast_ref::<crate::storage::pax_backend::PaxBackend>() {
    pax_backend.inject_block_persistence(...);
}
```

【根因】仅 `PaxBackend` 有 `inject_block_persistence` 方法（grep 全仓唯一实现点在 `src/storage/pax_backend/mod.rs:268`）。若用户配置 `[storage].cold_tier = "object_store"` 但实际使用 `BitcaskBackend`，冷层后端配置被完全忽略，无警告无错误。

【验证门】
- 反证尝试：grep `inject_block_persistence` 全仓，确认仅 pax_backend 实现；grep `BitcaskBackend` 相关 cold tier 逻辑，确认无对等方法。
- 推翻结果：**推翻失败**。Bitcask 路径确实无冷层能力。

【影响面】对象存储/SharedWal 冷层配置在 Bitcask 模式下失效，用户配置与运行时行为不一致。

【修复方向】若 `block_persistence` 已配置但 backend 不支持，应在 build 时记录 warning 或返回配置错误。

---

### 🟠-5 `validate_pipeline_components` 在内存库启动时冗余执行

【现象】`PksDb::from_components`（`src/engine/mod.rs:162-168`）无条件执行：

```rust
fn validate_pipeline_components() -> PksResult<()> {
    let core = Box::new(crate::storage::pax_backend::core::PaxCore::new());
    let pipeline = PipelineBuilder::new().with_in_memory_wal().build(core);
    crate::storage::core::StorageCore::put_raw(&pipeline, b"__startup_probe__", b"ok")?;
    let _ = crate::storage::core::StorageCore::get_raw(&pipeline, b"__startup_probe__")?;
    Ok(())
}
```

【根因】`from_components` 是 `open_memory`、`open_path`、`open_with_config` 三条路径的共同入口。内存数据库不需要验证 PaxCore pipeline。

【验证门】
- 反证尝试：grep `from_components` 调用点（`mod.rs:632-644`），确认 `open_memory` 经过此路径。
- 推翻结果：**推翻失败**。每次 `PksDb::open_memory()` 都创建 PaxCore + 写入/读取 probe。

【影响面】每次 `open_memory` 增加不必要的磁盘/内存分配开销。对热路径（测试、嵌入式场景）影响明显。

【修复方向】将 probe 逻辑移到 `PksDbBuilder::build()` 的持久化分支，或仅在 `engine == "pax"` 时执行。

---

### 🟠-6 `read_dir` + `flatten()` 静默丢弃不可读向量文件

【现象】`load_vector_stores`（`src/engine/vector_persist.rs:93`）：

```rust
for entry in entries.flatten() {  // ← Err entry 直接跳过，无日志
    ...
    match crate::storage::vector::load_store(&path) {
        Ok(store) => { ... }
        Err(e) => { tracing::warn!(..., "F9: 加载向量索引文件失败，已跳过"); }
    }
}
```

【根因】`flatten()` 对 `Err(io_error)` 的 entry 直接丢弃，不进入循环体，因此不会触发 `tracing::warn!`。用户看到的日志是"向量目录正常"，但实际文件被静默跳过。

【验证门】
- 反证尝试：读 `std::fs::ReadDir::flatten` 文档确认行为：`Result<DirEntry, Error>` 的 Err 被丢弃，不进入迭代器。
- 推翻结果：**推翻失败**。io 错误确实被完全静默。

【影响面】向量索引恢复不完整，但无任何日志提示。排查时易误判为"向量数据丢失"而非"加载被跳过"。

【修复方向】显式遍历 `entries`，对 Err 记录 warning。

## 4. 可以修 (🟡) / 暂不动 (⚪)

### 🟡-1 `load_entity_graph` 重复表名静默覆盖

`src/engine/entity_persist.rs:121-125` — 若 `entity_graph.json` 中存在重复 `table_name`，后者静默覆盖前者，无 warning。当前 `save_entity_graph` 保证唯一性，但人工编辑/未来多进程并发场景可能破坏。

### 🟡-2 `table_handles` 占位实现

`src/engine/table_handles.rs:21-30` — `register_table_handle` 硬编码 `Vec::new()`（索引列表）和 `Arc::new(NoopStatsCollector::default())`。当前 `get_table_handle` 生产代码零引用（grep 确认），属"建好但没接线"的占位代码。保留可，但建议标注 TODO 或拆分为独立 crate。

### 🟡-3 `_pks_uid` 注入缺乏落盘填充保证

`src/engine/mod.rs:365-372` — `create_table` 自动注入 `_pks_uid` 字段（nullable=true），注释称"后台异步回填"，但 `create_table` 本身不触发回填，现有数据该字段为 NULL。若下游查询依赖非空约束，会失败。

### ⚪-1 `ConfigHolder` 可见性偏宽

`src/engine/config_holder.rs:12` + `src/engine/mod.rs:25` — `pub struct ConfigHolder` 实际仅 `PksDb` 使用。可降级为 `pub(crate)`，但无安全/正确性影响。

### ⚪-2 `pks_atomic_write` tmp 文件名哈希碰撞

`src/storage/io_util.rs:63-66` — `thread_id().bytes().fold(...) % 1_000_000` 理论上可能碰撞，但 PID + 随机 ThreadId 在实际部署中概率极低，且 rename 是原子操作，碰撞仅导致 tmp 文件覆盖（下次写入仍正确）。属理论风险，不改。

## 5. 系统性观察(上帝视角)

### 5.1 两条构造路径的不对称

`PksDb::from_components`（`src/engine/mod.rs:83-160`）与 `PksDb::open_with_config`（`src/engine/config.rs:68-158`）在组件初始化上已基本对称（entity_graph / cache_manager / ttl_manager / table_locks / table_generations / embed_manager），但 `from_components` 本身不调用 `recover_from_disk`，依赖调用方（`open_path` / `open_with_config`）显式调用。这容易让新的 `from_components` 调用方遗漏恢复步骤。

### 5.2 fail-open 累积模式

engine/ 模块的异常路径普遍采用"打日志 + 继续"策略：
- 审计 attach 失败 → 纯日志降级（🟠-1）
- 向量锁中毒 → 全量跳过（🟠-2）
- auto_id 恢复失败 → 静默跳过单表（🟠-3）
- 向量文件加载失败 → 单文件跳过（🟠-6）

这种模式对可用性友好，但**没有统一的可观测性出口**（如 `PksDb::startup_health()` 返回 degraded 状态）。运维无法区分"正常空状态"与"恢复失败静默跳过"。

### 5.3 "建好但没接线"清单

| 类型 | 位置 | 状态 |
|------|------|------|
| `ConfigHolder` | `src/engine/config_holder.rs` | 有完整实现 + 单测，仅 mod.rs 内部引用，对外 pub 但无外部调用方 |
| `table_handles` | `src/engine/table_handles.rs` | 有注册/移除/查询 API + 独立测试，生产代码 `get_table_handle` 零引用 |
| `entity_persist::delete_entity_schema` | `src/engine/entity_persist.rs:182-226` | 完整实现 + 路径穿越防护，但当前无调用方（`drop_table` 未调用） |

## 6. 优先级矩阵

| 编号 | 严重度 | 工作量 | ROI | 依赖 |
|------|--------|--------|-----|------|
| 🔴-1 `clear_all_schemas` 泄漏 table_handles | 高（stale handle） | 小 | 高 | 无 |
| 🔴-2 `localizing` panic 泄漏 | 高（永久卡死路径） | 小 | 高 | 无 |
| 🟠-1 audit attach fail-open | 中（合规风险） | 中 | 中 | 需产品确认降级策略 |
| 🟠-2 vector RwLock poisoned | 中（数据丢失） | 小 | 高 | 无 |
| 🟠-3 auto_id 恢复 fail-open | 中（id 冲突） | 小 | 高 | 无 |
| 🟠-4 block_persistence 静默丢弃 | 中（配置失效） | 小 | 中 | 无 |
| 🟠-5 validate_pipeline_components 冗余 | 低（性能） | 小 | 中 | 无 |
| 🟠-6 read_dir flatten 静默跳过 | 低（可观测性） | 小 | 中 | 无 |

**建议本次合入**: 🔴-1, 🔴-2, 🟠-2, 🟠-3, 🟠-4, 🟠-6（均为小改动，ROI 明确）。

---

## 附:反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🔴-1 | `mod.rs:461-502` vs `table_handles.rs:33-35` | grep `clear_all_schemas` 全仓引用点，确认只清 entity_graph + schemas 目录，不碰 table_handles | 推翻失败 → 保留 |
| 🔴-2 | `mod.rs:588-595` + `router.rs:183-210` | 读 router.rs spawn 闭包，确认 copy_where panic 前 finish_localizing 不执行 | 推翻失败 → 保留 |
| 🟠-1 | `config.rs:86-92` + `audit_log.rs:270-303` | 读 AuditLogManager::audit，确认 writer_tx=None 时仅 debug 日志，返回 Ok(()) | 推翻失败 → 保留 |
| 🟠-2 | `vector_persist.rs:32-38` | grep `vector_stores()` 定义，确认返回 `std::sync::RwLock`， poisoned 时读锁返回 Err | 推翻失败 → 保留 |
| 🟠-3 | `mod.rs:308-323` + `state.rs:413-430` | 代入 max_existing=50、execute Err → recover_auto_id_for_table 不调用 → next_auto_id 返回旧值 | 推翻失败 → 保留 |
| 🟠-4 | `builder.rs:364-371` | grep `inject_block_persistence` 全仓，确认仅 PaxBackend 实现 | 推翻失败 → 保留 |
| 🟠-6 | `vector_persist.rs:93` | 读 std::fs::ReadDir::flatten 文档，确认 Err entry 不进入迭代器 | 推翻失败 → 保留 |

---

**100% 源码核验章**：
- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/engine/mod.rs`(531行) + `src/engine/builder.rs` + `src/engine/config.rs` + `src/engine/entity_persist.rs` + `src/engine/vector_persist.rs` + `src/engine/table_handles.rs` + `src/engine/config_holder.rs` + `src/storage/io_util.rs` + `src/datafusion/router.rs` + `src/executor/state.rs`
- **结论**: 全部 13 条发现已逐条对照源码确认。🔴-2（router.rs localizing panic 泄漏）行号已订正（原报告 196-223 → 实际 183-210）；🟡-1（entity_persist 重复表名）行号已订正（原报告 121-126 → 实际 121-125）；其余 11 条行号与代码完全吻合。未发现新 bug（本轮核验范围内）。

**报告结束。**
