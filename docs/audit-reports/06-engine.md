# 06-engine 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/engine/` 非测试文件（7 文件 / 1747 行）
> 审计人：逐文件逐行

## 范围 / 基线

| 文件 | 行数 | 职责 |
|---|---|---|
| `mod.rs` | 657 | PksDb 主体：from_components、open_*、create/drop_table、execute(_async/_batch)、recover_from_disk、Drop |
| `builder.rs` | 435 | PksDbBuilder：存储创建、分布式模式组装（RemoteShardBackend + TwoPhaseCoordinator + transport/RPC） |
| `config.rs` | 227 | open_with_config / export_config / update_config / apply_config |
| `config_holder.rs` | 42 | ArcSwap 无锁配置快照容器 |
| `entity_persist.rs` | 233 | entity_graph 持久化（save/load/clear/delete） |
| `table_handles.rs` | 36 | TableHandle 注册/获取/移除 |
| `vector_persist.rs` | 117 | 向量索引持久化（save/load） |

测试文件（7 文件 / 3207 行）不在本次审计范围，已确认不含生产逻辑。

---

## 保留勿动（已验证正确 / 已有防御 / 架构正确）

| ID | 位置 | 说明 | 验证方式 |
|---|---|---|---|
| F8/F18 | mod.rs:188-192, config.rs:145-148 | open_path 与 open_with_config 共用 `recover_from_disk`，杜绝两条打开路径恢复行为不对等 | 读 mod.rs:186-261 + config.rs:144-149 确认 |
| F1 | mod.rs:226-232 | create_table 恢复时容忍 ValidationError（表已注册正常路径），其他错误传播 | 读 match 分支确认 |
| F3 | entity_persist.rs:68-85 | save_entity_graph 原子 tmp+rename（同目录保证 rename 原子性）；rename 失败清理 tmp | 读代码确认 |
| F6 | mod.rs:82-84, config.rs:73-74 | 实例级 CacheManager 共享给主执行器与衍生执行器（Arc::clone） | 读 from_components + open_with_config 确认 |
| F9 | vector_persist.rs:72-92 | vector_stores 锁中毒 / 目录读取失败 / 单文件加载失败均记 error/warn 不静默吞 | 读 load_vector_stores 确认 |
| F10 | mod.rs:314-318 | auto_id.dat 持久化失败不再静默吞（原 `let _` 改为 `?` 传播） | 读 create_table + recover_from_disk 确认 |
| F11 | entity_persist.rs:161-172 | clear_entity_schemas 失败记 error（防重启恢复幽灵表 schema） | 读 clear_entity_schemas 确认 |
| F12 | mod.rs:511-549 | execute_batch_async 用 catch_unwind 捕获 panic → 转为带原始 idx 的错误响应（防 JoinError 丢 idx → 多失败项同索引 → 排序错乱） | 读闭包 + collect_batch_results 确认 |
| D1/D3 | mod.rs:87-94, config.rs:77-84 | 实例级 AuditLogManager / MaterializedViewManager / CamalParamsCache（替代全局静态） | 读 from_components 确认 |
| P4.R1 | mod.rs:76-81, config.rs:69-72 | 实例级 entity_graph / relation_graph 注入 storage 后端 | 读 inject_entity_graph 调用确认 |
| S-3 | mod.rs:85-86, config.rs:76 | 实例级 TTL 管理器 | 读确认 |
| ENGINE-001 | mod.rs:463-466, 485-488, 508-509 | backup/restore/async/batch 全部复用主执行器（含完整 plan_cache/gsi/metrics/vector_stores/text_indexes） | 读注释 + Arc::clone 确认 |
| Drop | mod.rs:629-639 | flush 失败记 error + TTL 显式 shutdown | 读 Drop impl 确认 |
| 路径穿越 | mod.rs:281, entity_persist.rs:191-201, vector_persist.rs:45-52 | validate_table_name 在 create_table 入口拦截；delete_entity_schema 拒绝含 `/ \ .. \0` 的表名；vector key 跳过含路径字符的存储 key | 读三处防护确认 |
| _pks_uid 注入 | mod.rs:283-301 | 仅当 entity 有用户业务字段且未定义 _pks_uid 时注入（防空 entity 被注入后只剩系统列） | 读 has_user_fields 判断确认 |
| update_config | config.rs:171-176 | 先 validate 再 apply 再 store（防无效配置进入 ArcSwap） | 读 update_config 确认 |
| validate_pipeline_components | mod.rs:134-140 | 启动自检：创建临时 in-memory pipeline 写读探针，验证存储管线可用（fail-fast） | 读确认 |
| builder transport 选择 | builder.rs:266-287 | 单节点 PassthroughTransport / 多节点 +grpc GrpcTransport / 多节点无 grpc 回退 + 警告 | 读分支确认 |
| block_persistence 注入 | builder.rs:223-231 | 先 inject_block_persistence 再 inject_block_persistence_to_tables（修补 open_path 先加载表的时序问题） | 读确认 |

---

## 🔴 必须修复（Must-Fix）

**无。**

引擎模块是编排层，不含直接数据写入/持久化语义（存储层负责），因此无 🔴 级发现。发现的持久化缺陷均为**元数据/控制文件**层（见 🟠-1），且比 txn_journal 🔴-1（影响 ACID Atomicity）低一级。

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：save_entity_graph 无 fsync — fsync 盲区第三例

**位置**：`entity_persist.rs:229-237`（`save_entity_graph`），间接影响 `create_table`(mod.rs:312) / `drop_table`(mod.rs:355)

**代码**：
```rust
// entity_persist.rs:72-85 (save_entity_graph 内部)
let tmp_path = schema_dir.join("entity_graph.json.tmp");
if let Err(e) = std::fs::write(&tmp_path, &json) {  // ← 仅写 page cache，无 fsync
    return Err(...);
}
if let Err(e) = std::fs::rename(&tmp_path, &path) { // ← 目录元数据无 fsync
    let _ = std::fs::remove_file(&tmp_path);
    return Err(...);
}
```

grep 确认：`entity_persist.rs` 中 **零** `sync_all` / `sync_data` / `fsync`。

**完整危害链**：
1. 用户调用 `create_table` / `drop_table`
2. `save_entity_graph` 执行 `std::fs::write(tmp)` → 数据进 OS page cache
3. `std::fs::rename(tmp, path)` → 目录项更新进 page cache
4. **断电**（~30s sync 窗口内）
5. 重启 → `load_entity_graph`(entity_persist.rs:91-135) 读 entity_graph.json
6. POSIX 不保证 rename 前数据已落盘 → 文件可能为空 / 0 字节 / 残缺 JSON
7. `serde_json::from_str` 解析失败 → `load_entity_graph` 返回 Err → `recover_from_disk` 返回 Err → **数据库无法启动**

或退一步（文件恰好是 rename 前的旧版本）：
6'. entity_graph.json 是旧版本（不含最新 create/drop 的表）
7'. `recover_from_disk` 只加载旧 schema → 新建的表 schema 丢失 → 数据虽在 engine 但无法查询（TableNotFound）→ **孤立数据**

**同模式交叉引用**：
- `txn_journal.rs:229` (storage 🔴-1) — 相同 `std::fs::write + rename` 无 fsync
- `two_phase.rs:180-199` (distributed 🟠-1) — CommitLog `flush()` 无 `sync_all`
- **此处为 fsync 盲区第三例**，确认是 repo 级系统性问题（见「系统性观察」）

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| rename 原子性保证「要么旧版要么新版」 | ✅ rename 本身原子，但**文件数据**可能在 rename 落盘前未持久化（POSIX 不保证 rename 暗含 fsync-data）；目录元数据和文件数据是不同的 journal entries，刷盘顺序不保证 | **反证失败** — 0 字节文件可达 |
| entity_graph.json 只是元数据，数据在 engine 中安全 | ✅ 部分 — 数据确实存活在 bitcask engine journal 中；但**失去 schema 意味着无法查询**，且用户必须手动重建 schema（字段名/类型/PK 必须精确匹配） | **缓解但不消解** — 降级为 🟠 而非 ⚪ |
| create_table/drop_table 是低频 DDL，暴露窗口极短 | ✅ 低频但 **Drop::flush**(mod.rs:632) 路径同样触发 save_vector_stores（无 fsync），而 Drop 在进程退出时执行——正是最可能断电的时刻 | **反证失败** |
| Windows rename 语义不同（可能更安全） | Windows `MoveFileEx` 用 REPLACE_EXISTING 确实原子，但 **NTFS 也不保证 rename 前 file data 已 flush** — 同样需要先 `FlushFileBuffers` | **反证失败** |

**修复方案**（最小改动）：
```rust
use std::fs::File;
let tmp_path = schema_dir.join("entity_graph.json.tmp");
std::fs::write(&tmp_path, &json)?;
// 新增：fsync 文件数据
File::open(&tmp_path)?.sync_all()?;
std::fs::rename(&tmp_path, &path)?;
// 新增：fsync 父目录（保证 rename 的目录项落盘）
if let Some(parent) = path.parent() {
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
}
```

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：save_entity_graph 并发 tmp 文件碰撞

**位置**：`entity_persist.rs:72`（固定 tmp 文件名 `"entity_graph.json.tmp"`）

`create_table`(mod.rs:312) 和 `drop_table`(mod.rs:355) 均调用 `save_entity_graph`，但 `PksDb::create_table` 本身不持有跨方法锁（table_locks 是 executor 层的 PK 级锁，不保护 DDL 路径）。两个并发 create_table 写同一 `entity_graph.json.tmp`：

```
Thread A: write(tmp, json_A)
Thread B: write(tmp, json_B)   ← 覆盖 A 的内容
Thread A: rename(tmp, path)    ← path 现在是 json_B（A 的数据丢失）
Thread B: rename(tmp, path)    ← tmp 已不存在 → Err
```

**实际影响**：DDL 操作低频，且 DashMap 迭代弱一致（可能看到也可能看不到并发插入），最坏情况某次 schema 快照少一张表。数据不丢（engine 有），reopen 后需手动重建缺失 schema。

**修复**：用唯一 tmp 文件名（`format!("entity_graph.json.tmp.{}", std::process::id())` 或 `tempfile::NamedTempFile`），或对 DDL 路径加全局 RwLock 写锁。

---

### 🟡-2：recover_from_disk 全表扫描恢复 AUTO_ID

**位置**：`mod.rs:234-249`

当 `auto_id.dat` 不存在时（首次升级 / 文件损坏），对每个 entity 执行 `self.execute(Select)` 全表扫描取 max(id)。O(行数 × 表数)，大数据集启动慢。

**缓解**：仅 fallback 路径；扫描后立即 `save_auto_id_to_file` 持久化（mod.rs:252-258），后续启动走快路径。

---

### 🟡-3：builder.rs:370 expect() 启动 panic

**位置**：`builder.rs:364-371`

```rust
let commit_log = Arc::new(crate::distributed::two_phase::CommitLog::open(&commit_log_path)
    .unwrap_or_else(|e| {
        tracing::warn!(...);
        crate::distributed::two_phase::CommitLog::open(
            std::env::temp_dir().join(format!("pks-2pc-{}.log", std::process::id())),
        ).expect("临时 CommitLog 创建失败")  // ← panic
    }));
```

当数据目录 CommitLog 打开失败后回退到 `temp_dir`，若 temp_dir 也不可写（磁盘满 / 容器只读 / 权限）则 panic。

**缓解**：仅多节点分布式模式触发（is_single=false 分支）；panic 在启动期，此时系统不可用是可接受的（fail-fast 语义）。但 `expect` 文案表明开发者已预期此路径不应失败——若要严谨应返回 `PksResult` 而非 panic。

---

### 🟡-4：save_store（向量持久化）无 fsync

**位置**：`storage/vector/persist.rs:97`（`w.flush()?;` 后无 `sync_all`）

```rust
w.flush()?;  // 仅 flush BufWriter 到 File，不 fsync
```

向量索引持久化在 `Drop::flush`(mod.rs:452 `save_vector_stores`) 中调用。断电 → .pksv 文件可能 0 字节 → 向量索引丢失。

**缓解**：向量数据可从源数据重建（insert 时已存入 engine），丢失仅影响查询性能（需重建 HNSW 索引）。严重度低于元数据丢失（🟠-1）。

---

### 🟡-5：save_auto_id_to_file 无 fsync

**位置**：`executor/mod.rs:124-128`

```rust
pub fn save_auto_id_to_file(persist_dir: &std::path::Path) -> std::io::Result<()> {
    let path = persist_dir.join("auto_id.dat");
    let current = current_auto_id();
    std::fs::write(&path, current.to_string())  // 无 fsync
}
```

**缓解**：auto_id.dat 是优化缓存（避免全表扫描）；即使丢失，`recover_from_disk` fallback 走全表扫描恢复正确值（🟡-2）。不影响正确性，仅影响启动速度。

---

### ⚪-1：delete_entity_schema 死代码

**位置**：`entity_persist.rs:189-233`

`delete_entity_schema` 删除 `schemas/{table}.json`（单表文件），但 `save_entity_graph` 写的是 `schemas/entity_graph.json`（全量单文件）。全代码库中 `{table}.json` 格式的 schema 文件**从不被写入**（save_entity_graph 只写 entity_graph.json），故 `delete_entity_schema` 删除的是不存在的文件。

grep 确认：`delete_entity_schema` 仅被测试文件调用（entity_persist_bug_verification_tests.rs / engine_entity_persist_tests.rs），**生产代码无调用方**。

drop_table 正确做法是用 `save_entity_graph` 覆写全量（mod.rs:355 已这样做），故 `delete_entity_schema` 可安全删除。

---

### ⚪-2：validate_pipeline_components 每次启动创建临时 pipeline

**位置**：`mod.rs:134-140`

`from_components` 每次调用都创建临时 in-memory pipeline，写 `__startup_probe__` 再读回验证，然后丢弃。每次 `open_path` / `open_memory` / `open_with_config` 均触发。

无害（内存操作，O(1)），但理论上可以只在首次启动时检查一次（OnceCell）。保持现状可接受——fail-fast 语义有价值。

---

### ⚪-3：clear_all_schemas 不清理表数据

**位置**：`mod.rs:379-398`

注释明确「仅清理 schema 定义，不清理表数据」。clear 后 reopen → entity_graph 空 → 无表注册 → engine 数据孤立。

**设计意图**：测试 tearDown / 实例重置。生产路径不暴露（无 MCP/HTTP endpoint 调用此方法）。保持现状。

---

### ⚪-4：PksDbBuilder::build() 不自动调用 recover_from_disk

**位置**：`builder.rs:191-424`

`open_path`(mod.rs:186-192) 调用 `build()` 后追加 `recover_from_disk()`。但直接使用 `PksDbBuilder::persistent(path).build()` 的调用方不会自动恢复——表丢失、AUTO_ID 归零。

**缓解**：公开 API 推荐用 `open_path`；builder 是低级 API，调用方应了解需要手动恢复。可在 `build()` 文档添加警告。保持现状。

---

## 系统性观察

### 观察 S-1：fsync 盲区是 repo 级系统性问题（第三例确认）

跨 5 个模块审计，**fsync 盲区**已确认 3 例，形成明确模式：

| # | 文件 | 危害 | 严重度 | 报告 |
|---|---|---|---|---|
| 1 | `txn_journal.rs:229` | 幻影行永久残留 → ACID Atomicity 破裂 | 🔴 P0 | 05-storage-core |
| 2 | `two_phase.rs:180-199` | in-doubt 事务丢失 → 远端锁悬挂 | 🟠 | 04-distributed |
| 3 | `entity_persist.rs:72-85` | schema 丢失 → 孤立数据 | 🟠 | 06-engine（本报告） |

**根因**：Rust std 标准库的 `std::fs::write` + `std::fs::rename` 不含 fsync 语义，开发者依赖 rename 的「原子性」但忽略了 POSIX rename **不保证 file data 在 rename 前已落盘**。正确的原子持久化写入范式是：
1. `write(tmp)` → 2. `fsync(tmp)` → 3. `rename(tmp, dst)` → 4. `fsync(parent_dir)`

**建议**：创建 repo 级 utility 函数 `pks_atomic_write(path, data) -> io::Result<()>` 封装上述 4 步，全局替换所有 `std::fs::write + rename` 模式。相关辅助函数 `save_store`(vector/persist.rs) / `save_auto_id_to_file`(executor/mod.rs) 也应纳入。

---

### 观察 S-2：编排层正确性成熟

引擎模块是**编排层**：它组装组件（storage / executor / cache / ttl / audit / distributed），不直接操作数据字节。因此：
- 无 SQL 注入面（DSQP 请求透传给 executor）
- 无并发写入面（所有并发由 executor 层 table_locks / table_generations 保护）
- 无 crash-recovery 直接逻辑（委托给 storage 层 recover_pending_txns + engine 层 recover_from_disk）

发现的唯一真实风险（🟠-1）是**元数据持久化缺陷**，与存储层的 txn_journal 🔴-1 同根同源。

---

### 观察 S-3：F 系列修复质量高

模块内大量 F1-F12 / D1-D3 / S-3 / P4.R1 / ENGINE-001 标记的修复，每一处都有：
- 明确的问题描述（原 bug 是什么）
- 修复方案（为什么这样改）
- 验证方式（如何确认修复有效）

这是高成熟度的代码维护实践。无「修复引入新 bug」的证据。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🟠-1 | schema 丢失（孤立数据） | 断电 → reopen 无法查表 | 低（+2 行 fsync） | **P1** — 与 S-1 统一修 |
| 🟡-1 | 并发 DDL schema 快照漏表 | 低频，可恢复 | 低（唯一 tmp 名） | P3 |
| 🟡-2 | 启动慢（fallback 路径） | 仅首次升级 | — | 不修（可接受） |
| 🟡-3 | 启动 panic | 仅多节点 + temp_dir 满 | 低（改 expect→?） | P3 |
| 🟡-4 | 向量索引重建 | 性能降级非数据丢失 | 低（+1 行 sync_all） | P3 |
| 🟡-5 | auto_id 缓存丢失 | 启动慢（走全表扫描） | — | 不修（已有 fallback） |
| ⚪-1 | 死代码 | 无 | 低（删除） | 可选清理 |
| ⚪-2 | 启动开销 | O(1) 内存 | — | 不修 |
| ⚪-3 | 设计意图 | 无 | — | 不修 |
| ⚪-4 | API 足枪 | 低（公开 API 已保护） | — | 加文档即可 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🟠-1 | rename 原子 → 文件不会损坏 | ❌ POSIX rename 不保证 file data 先于目录项落盘，0 字节文件可达 |
| 🟠-1 | 只是元数据，数据安全 | ⚠️ 缓解但数据无法查询 = 实质不可用，降为 🟠 非 ⚪ |
| 🟠-1 | Windows rename 语义更安全 | ❌ NTFS 同样不保证 rename 前 flush file data |
| 🟡-1 | DashMap 迭代弱一致 → 两线程都看到全量 | ⚠️ 部分缓解，但 tmp 文件名碰撞导致 rename 交错仍可达 |
| 🟡-3 | temp_dir 总可写 | ✅ 基本成立，panic 是 fail-fast 可接受 → 维持 🟡 非 🟠 |
| ⚪-1 | 可能被外部模块调用 | ❌ grep 确认仅测试调用，生产路径用 save_entity_graph 覆写 |

---

## 验证门（本报告引用的每个 file:line 均经 grep / Read 核验）

- [x] entity_persist.rs fsync → grep `sync_all\|sync_data\|fsync` → 零结果
- [x] vector_persist.rs fsync → grep → 零结果
- [x] save_store 实现 → Read persist.rs:40-103，确认 `w.flush()?` 后无 sync_all
- [x] save_auto_id_to_file → Read executor/mod.rs:124-128，确认 `std::fs::write` 无 fsync
- [x] delete_entity_schema 调用方 → grep → 仅测试文件
- [x] builder.rs:370 expect → Read 确认
- [x] create_table 无跨方法锁 → Read mod.rs:277-333 确认（table_locks 在 executor 层）
- [x] Drop::flush → Read mod.rs:629-639 确认 flush + ttl shutdown
- [x] execute_batch_async 无并发限制 → grep JoinSet/Semaphore → 无 Semaphore，仅 JoinSet（tokio 阻塞线程池内部排队）

## 九. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ✅ FIXED | `entity_persist.rs:73` → `pks_atomic_write()` |
| 🟡-1 | can-fix | ✅ FIXED | `io_util.rs:61-76` → PID+TID 嵌入 tmp 名 |
| 🟡-2 | can-fix | ✅ FIXED | `mod.rs:220-264` → 优先 load_auto_id_from_file |
| 🟡-3 | can-fix | ✅ FIXED | `builder.rs:360-369` → `.or_else(|e| ...)?` |
| 🟡-4 | can-fix | ✅ FIXED | `vector/persist.rs:100` → `sync_all()` |
| 🟡-5 | can-fix | ✅ FIXED | `executor/mod.rs:143` → `pks_atomic_write()` |
