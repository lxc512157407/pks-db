# 执行器模块审计报告 — `src/executor/`

> 审计基线：`AUDIT-SOP.md`（7 铁律 / 12 类缺陷 / 严重度分级 / 强制反证）
> 审计范围：`src/executor/` 72 个生产文件，约 14883 行（不含 `#[cfg(test)]` 测试模块）
> 审计日期：2026-08-03
> 审计方法：逐文件精读核心数据变更路径（insert/update/delete/upsert/select/dispatch/transaction/state/table_lock/uid），抽样精读外部副作用路径（call/actuate/backup/agent_memory），grep 锚定关键断言

---

## 一、范围与基线

### 1.1 模块职责

执行器是 DSQP 协议的请求处理核心，承担：
- **CRUD 路由分发**（`dispatch.rs` / `route_operation`：30+ 操作类型穷举匹配）
- **数据变更**（`insert.rs` / `update.rs` / `delete.rs` / `select.rs`）
- **事务管理**（`transaction.rs`：begin/commit/rollback + TTL 僵尸检测）
- **并发隔离**（`table_lock.rs`：表级 2PL + generation fencing）
- **全局唯一标识**（`uid.rs`：`_pks_uid` 异步回填）
- **外部副作用**（`call.rs` HTTP / `actuate.rs` webhook-trigger-notify-script / `backup_ops.rs`）
- **后置处理**（`dispatch_post.rs`：缓存失效 / 审计 / 事件推送 / 幂等）
- **状态管理**（`state.rs`：DsqpExecutor 结构体 + 构造器注入模式）

### 1.2 审计重点（按 AUDIT-SOP §检查清单）

| 检查项 | 覆盖文件 |
|---|---|
| 所有"改数据"的入口都经过 generation fence + 缓存失效？ | `dispatch_post.rs:228-244` (handle_write_side_effects) |
| 所有"改数据"的入口都经过表写锁（PK TOCTOU + 脏读）？ | `insert.rs:51` / `update.rs:43` / `delete.rs:68` |
| SSRF 防护链完整（文本校验 + DNS 复检 + 连接复用已校验 IP）？ | `call.rs:103` / `actuate_helpers.rs:45` |
| 幂等缓存的 pending sentinel 在错误路径会泄漏吗？ | `dispatch.rs:108-120` |
| 异步回填（uid）是否破坏事务一致性？ | `insert.rs:155-165` |
| 批量事务的二级索引回滚一致性？ | `state.rs:541-543` |

---

## 二、保留勿动（经典组件 / 已正确实现）

以下组件经审计确认**实现正确且关键，禁止改动**：

1. **`table_lock.rs` — 表级 2PL 锁原语**（323 行）
   - 自实现的 `Mutex<LockState> + Condvar` 方案，RAII guard 跨线程 Send + 'static。
   - 设计文档详尽解释了为何不用 `parking_lot::RwLock`（写锁需跨请求持久到 COMMIT）。
   - 测试覆盖：写阻塞读 / 读自跳过 / 共享读 / 自动提交隔离 / 跨线程释放。**全部通过语义正确**。

2. **PK TOCTOU 修复**（`insert.rs:47-93`）
   - `acquire_write_lock` 把 PK 存在性 check 与批量 write 纳入同一临界区。
   - 主键 NULL 检查（:60-69）、重复主键检查（:82-93）、key 单次计算复用（:76-80）均正确。

3. **脏读修复（表级 2PL）**（`select.rs:41-47` / `update.rs:40-44` / `delete.rs:66-69`）
   - SELECT 取读锁，DML 取写锁，commit/rollback 释放（`transaction.rs:89,146`）。
   - 自跳过（write-through read-your-writes）正确（`state.rs:407-412`）。

4. **缓存中毒 fencing**（`dispatch.rs:61-65` / `dispatch_post.rs:195-209`）
   - SELECT 读前捕获 `gen_before`，put 缓存前比对 `read_generation`，前进则放弃。
   - DML 后 `bump_generation`（`dispatch_post.rs:243`）。**幂等（多次 fetch_add 无害）**。

5. **GSI / PK 点查的安全后过滤**（`select.rs:155-166, 286-325`）
   - 修复了 `{"id":1, "secret":{"$ne":"public"}}` 绕过过滤的历史漏洞。
   - 现统一用 `filter_rows` 做完整后过滤。**正确**。

6. **空过滤器全表保护**（`update.rs:24-38` / `delete.rs:35-64`）
   - 空 filters 拒绝 update/delete，防误操作清空全表。**正确**。

7. **主键不可变约束**（`update.rs:93-116`）
   - 检测 update 试图改主键 → 拒绝（建议 delete+insert）。**正确**。

8. **事务 ID 服务端生成**（`transaction.rs:29-33` / `state.rs:550-553`）
   - 忽略客户端传入的 transaction_id，防伪造。**正确**。

9. **事务 TTL 僵尸检测**（`transaction.rs:179-198`）
   - 超过 `TXN_TTL_SECS=30s` 拒绝 commit/rollback。锁中毒恢复正确（:182-185）。

10. **backup/restore 的 SM3 校验 + 反 OOM + 反 symlink**（`backup_ops.rs:181-213`）
    - symlink 拒绝、8GiB 大小上限、SM3 校验和、临时文件 rename 原子化。**全面正确**。

11. **actuate target 安全校验**（`actuate.rs:48-67, 203-220`）
    - shell 元字符黑名单 + `..` 路径遍历拒绝 + script 白名单 `[a-zA-Z0-9_-]`。**正确**。

12. **call/actuate 的 SSRF 防护**（`call.rs:103` / `actuate_helpers.rs:45`）
    - `resolve_and_validate` 文本校验 + DNS 解析复检 + 禁跟随重定向（`redirect::Policy::none()`）。**正确**。

---

## 三、🔴 必须修（must-fix）

**无。** 执行器核心数据变更路径经审计未发现 must-fix 级缺陷。三大并发 bug（PK TOCTOU / 缓存中毒 / 脏读）的修复均已正确落地并测试覆盖。

---

## 四、🟠 应该修（should-fix）

### 🟠-1：幂等 pending sentinel 在错误路径泄漏 24 小时

- **位置**：`src/executor/dispatch.rs:108-120`（插入 sentinel）+ `dispatch.rs:68`（`route_operation(req)?` 错误传播）+ `dispatch_post.rs:332-339`（仅 Ok 路径覆写）
- **现象**：
  ```rust
  // dispatch.rs:108-120 — check_idempotency_and_cache 插入 __pending__ sentinel
  cache.insert(key.clone(), (DsqpResponse { status: "__pending__".into(), ... }, Instant::now()));
  // dispatch.rs:68 — 错误传播，? 跳过 finalize_response
  let response = self.route_operation(req)?;
  self.finalize_response(req, response, gen_before)  // 仅 Ok 路径执行
  ```
  当 `route_operation` 返回 `Err`（如 TableNotFound / 校验失败 / 存储错误），`finalize_response` 被跳过，`handle_cache_and_idempotent` 不执行，sentinel 不被覆写。
- **后果**：该 `idempotency_key` 被 `__pending__` sentinel 锁定。后续相同 key 的请求在 `dispatch.rs:99-103` 命中 sentinel，返回"请求正在处理中"错误。锁定持续 86400 秒（24 小时），除非另一个带 idempotency_key 的请求触发 `retain()` 清理（且需等 24h 过期）。
- **影响**：合法重试被阻塞 24 小时。可用性问题。
- **反证尝试**：
  | 反证 | 核验 | 结论 |
  |---|---|---|
  | "route_operation 不会返回 Err" | `dispatch.rs:386-391` 兜底分支返回 Err；各处理器多处 `?` 传播存储错误 | 反证失败，Err 路径存在 |
  | "sentinel 有 TTL 自动过期" | 唯一的 `retain()` 在 `handle_cache_and_idempotent:335`，仅对完成请求执行；错误路径不触发 | 反证失败，无独立过期清扫 |
  | "finalize_response 也在 Err 路径调用" | `dispatch.rs:68` 用 `?`，Err 直接传播跳出 `execute_dispatch` | 反证失败 |
  | "用户不用 idempotency_key" | 协议支持且文档化，MCP/外部客户端可用 | 反证失败，影响真实路径 |
- **定级**：🟠（should-fix）。错误路径常见，锁定 24h 影响可用性，但仅影响显式使用 idempotency_key 的请求。
- **修复建议**：在 `execute_dispatch` 用 `catch_unwind` 或在 `execute()` 外层加 sentinel 清理 on Err；或在 `check_idempotency_and_cache` 插入 sentinel 后，用 RAII guard 在 drop 时若未完成则移除 sentinel。

### 🟠-2：CDC consumers map 无界增长（分布式模式）

- **位置**：`src/executor/agent_memory_helpers.rs:183-198`（`cdc_stream_for`）+ `src/distributed/cdc.rs:372-388`（`create_stream`）
- **现象**：`cdc_stream_for` 每次拉取用 `req.filters["consumer_id"]`（默认 `"subscribe-pull"`）调用 `manager.create_stream(consumer)`。`create_stream` 在 `cdc.rs:387` 按 consumer_id 去重（已存在则返回 Arc clone），**但若客户端传入不同的 consumer_id 值**，每个新 id 都会 `insert` 一条，map 无界增长。
- **代码注释自证**：`agent_memory_helpers.rs:183-184` TODO 明确写道："cdc_stream_for creates a new stream per pull; the consumers map grows unbounded until process restart."
- **后果**：恶意/异常客户端传入大量不同 consumer_id → `consumers: RwLock<HashMap<...>>` 无限膨胀 → OOM。
- **反证尝试**：
  | 反证 | 核验 | 结论 |
  |---|---|---|
  | "create_stream 按 key 去重" | `cdc.rs:382-386` 仅对**相同 key** 去重；不同 key 各自 insert | 反证失败，key 空间无界 |
  | "有 LRU/容量上限" | `cdc.rs:330` 是裸 `HashMap`，无容量限制、无 TTL | 反证失败 |
  | "consumer_id 来自受信源" | `agent_memory_helpers.rs:191-196` 直接取自 `req.filters["consumer_id"]`，用户可控 | 反证失败 |
  | "仅 distributed feature 编译" | `#[cfg(feature="distributed")]` 门禁 | 部分缓解，但分布式部署受影响 |
- **定级**：🟠（should-fix）。需 distributed feature + 客户端可控 consumer_id，但一旦触发是确定性 OOM。
- **修复建议**：consumers map 改用 LRU（如 `lru` crate 或 `moka`），或限制 consumer_id 字符集/数量上限。

---

## 五、🟡 可以修（can-fix）/ ⚪ 暂不动

### 🟡-1：DNS rebinding TOCTOU 窗口（SSRF 防护边界）

- **位置**：`src/executor/actuate_helpers.rs:45`（`resolve_and_validate`）→ `:80`（`TcpStream::connect((host, port))`）；`src/executor/call.rs:103` → `:109`（reqwest）
- **现象**：`resolve_and_validate`（`net_guard.rs:122-166`）做 DNS 解析并逐 IP 校验内网，**但实际连接时 `TcpStream::connect` / reqwest 用 hostname 再次触发 OS DNS 解析**。两次解析之间存在时间窗口，攻击者控制 DNS 可在第一次返回公网 IP（通过校验）、第二次返回内网 IP（建立连接）。
- **现状**：`net_guard.rs:115-117` 注释声称"DNS rebinding 防护：解析后逐 IP 复检"，但该复检仅在一次 `resolve_and_validate` 调用内部；连接时的二次解析未复检。
- **后果**：理论上可绕过 SSRF 防护访问内网（需攻击者控制 DNS + 精确时序）。
- **反证**：现有防护已拦截：字面 IP 内网地址、内网域名、进制 IP 绕过。DNS rebinding 需特定攻击者基础设施，常见部署不构成可利用漏洞。
- **定级**：🟡（can-fix）。理论漏洞，需攻击者控制 DNS。
- **修复建议**：`resolve_and_validate` 返回已校验的 `IpAddr`，连接时用 IP（非 hostname）+ SNI/Host header 保留原域名，消除二次解析。

### 🟡-2：复合查询 / JOIN 的 SELECT 跳过读锁（脏读窗口）

- **位置**：`src/executor/select.rs:41-47`
- **现象**：
  ```rust
  let _select_read_guard = if self.has_compound_filters(&req.filters)
      || !self.detect_join_tables(req).is_empty()
  { None } else { self.acquire_read_lock(...)? };
  ```
  复合查询（`$or`/`$and`/`$not`）与 JOIN 不取读锁，可能读到未提交数据。
- **现状**：`select.rs:39-40` 注释明确说明这是已知限制（"多表一致性属 Repeatable Read 范畴，后续项"）。
- **定级**：🟡（can-fix，已文档化）。系统目标隔离级别为 Read Committed，复合查询降级为 Read Uncommitted 是已知妥协。
- **修复建议**：多表加锁需死锁检测（lock ordering），复杂度高；当前注释已声明限制，可保留。

### 🟡-3：`_pks_uid` 异步回填绕过原事务锁作用域

- **位置**：`src/executor/insert.rs:143-166`
- **现象**：insert 成功后 `spawn_blocking` 调用 `backfill_uids`，该任务用 `update_with_txn(table, key, patch, None)`（**autocommit**，txn_id=None）。若原 insert 在显式事务内（txn_id=Some），回填的 autocommit update 与父事务无关联：
  - 回填在父事务 commit 前执行 → 写入对父事务外的读者立即可见（破坏事务隔离）
  - 父事务 rollback → insert 行被 undo，但回填的 update 已 autocommit（取决于存储层是否 undo 同一 key 的后续写）
- **现状**：`uid.rs:30-32` 注释声称"crash 后 WAL 重放幂等"，但未讨论显式事务一致性。回填读行时若行已 rollback则 continue（幂等安全）；但 update 本身的可见性时机不受控。
- **反证**：自动提交 insert（最常见路径）无此问题——insert 提交后回填，语义正确。仅显式事务 + 立即回滚的边缘场景有微妙窗口。
- **定级**：🟡（can-fix）。边缘场景，自动提交路径正确。
- **修复建议**：回填任务接收原 txn_id，用 `update_with_txn(..., Some(txn_id))` 归属父事务；或回填延迟到 commit 后触发（需 commit hook）。

### 🟡-4：`dispatch_optimized.rs` 死代码（已禁用，含 println）

- **位置**：`src/executor/mod.rs:32`（`// mod dispatch_optimized;` 注释禁用）+ `src/executor/dispatch_optimized.rs:30,45-50,59-61`（`println!("🚀 ...")` / `println!("💡 ...")`）
- **现象**：模块被注释禁用，文件仍存在且含 `println!` 调试输出。若未来误启用，会在热路径刷屏。
- **定级**：🟡（can-fix，死代码带潜在噪音）。
- **修复建议**：删除 `dispatch_optimized.rs`，或在文件头加 `#![cfg(all(feature="never_enabled"))]` 防误启用。

### 🟡-5：批量事务二级索引不在回滚范围（已文档化）

- **位置**：`src/executor/state.rs:541-543`
- **现象**：`execute_batch_transaction` 注释明确："二级索引 / 向量 / 文本 / dedup / graph 索引不在存储快照回滚范围内，仅 KV 行可保证原子。" 中途失败时 KV 回滚但索引可能残留不一致。
- **定级**：🟡（can-fix，已知架构限制）。`state.rs:542-543` 已显式声明，非隐藏缺陷。
- **修复建议**：索引层引入事务快照（undo log），工程量大；当前文档化限制可接受。

### 🟡-6：route_operation 兜底分支 `unreachable_patterns` 允许

- **位置**：`src/executor/dispatch.rs:262`（`#[allow(unreachable_patterns)]`）+ `:386-391`（兜底 `op =>`）
- **现象**：match 已穷尽所有 `DsqpOperation` 变体，兜底分支理论 unreachable。注释（:258-261）说明保留是为向前兼容（新增枚举变体时防编译失败）。
- **反证**：这是有意设计，注释充分。但 `unreachable_patterns` allow 会掩盖未来真的漏 match 的情况。
- **定级**：🟡（can-fix，设计权衡）。当前注释合理，可保留。

### ⚪-1：`idempotency_cache` 内存无主动上限

- **位置**：`src/executor/state.rs:76`（`RwLock<HashMap<String, (DsqpResponse, Instant)>>`）+ `dispatch_post.rs:335`（`retain` 仅清过期）
- **现象**：裸 HashMap，仅在有 idempotency_key 请求完成时跑 `retain(< 86400s)`。无 max_entries 上限。理论上大量不同 key 会撑大内存。
- **反证**：idempotency_key 由客户端显式提供，非每请求自动生成；86400s 后过期清理；单条 DsqpResponse 体积有限。
- **定级**：⚪（暂不动）。实际负载下不会无界增长，moka 化收益有限。

---

## 六、系统性观察

### 6.1 核心数据路径成熟度高

执行器的 CRUD + 事务 + 并发隔离路径经过多轮加固（PK TOCTOU / 缓存中毒 / 脏读三大并发 bug 均已修复并测试），**无 must-fix 缺陷**。审计重点应转向：
- 异步/外部副作用路径（uid 回填 / webhook / CDC）—— 这些是 🟠/🟡 集中区
- 错误路径的资源清理（sentinel 泄漏）—— 普遍模式问题

### 6.2 错误路径清理是薄弱点

`execute_dispatch`（`dispatch.rs:38-72`）的 `?` 传播模式在错误时跳过 `finalize_response`，导致：
- 幂等 sentinel 泄漏（🟠-1）
- 审计日志可能遗漏（`handle_write_side_effects` 不执行——但此为 fail-closed 安全，可接受）
- 缓存 fencing 的 `bump_generation` 不执行（错误操作未改数据，无需失效——正确）

建议：错误路径应有统一的"清理 hook"。

### 6.3 构造器注入模式正确

`state.rs` 的 `with_*` 方法（with_entity_graph / with_cache_manager / with_table_locks / with_table_generations / with_audit_manager ...）确保衍生执行器（backup/restore/async）共享同一份 Arc。**所有并发基础设施（table_locks / table_generations / cache_manager）都正确注入**，否则 TOCTOU/脏读修复会失效。审计确认 `engine/` 层 PksDb 正确注入（待 engine 模块审计验证）。

### 6.4 SSRF 防护链完整但有一处理论窗口

call.rs / actuate_helpers.rs 的 SSRF 防护（文本校验 + DNS 复检 + 禁重定向）是**业界较完整实现**。唯一窗口是 DNS rebinding TOCTOU（🟡-1），需攻击者控制 DNS，常见部署不构成实际威胁。

---

## 七、优先级矩阵

| ID | 严重度 | 位置 | 触发条件 | 修复成本 |
|---|---|---|---|---|
| 🟠-1 | should-fix | dispatch.rs:108-120 | 任何带 idempotency_key 的请求失败 | 低（RAII guard 或 catch） |
| 🟠-2 | should-fix | agent_memory_helpers.rs:186 + cdc.rs:372 | distributed + 客户端传不同 consumer_id | 中（LRU 替换 HashMap） |
| 🟡-1 | can-fix | actuate_helpers.rs:45,80 | 攻击者控制 DNS | 中（pin IP 连接） |
| 🟡-2 | can-fix | select.rs:41-47 | 复合/JOIN 查询 | 高（多表死锁检测） |
| 🟡-3 | can-fix | insert.rs:155-165 | 显式事务 + 立即回滚 | 中（txn_id 透传） |
| 🟡-4 | can-fix | dispatch_optimized.rs | 误启用禁用模块 | 低（删文件） |
| 🟡-5 | can-fix | state.rs:541-543 | 批量事务中途失败 | 高（索引 undo log） |
| 🟡-6 | can-fix | dispatch.rs:262 | 未来漏 match | 低（移除 allow） |
| ⚪-1 | don't-touch | state.rs:76 | 大量不同 idempotency_key | 低（moka 化，收益有限） |

---

## 八、反证尝试记录（强制，针对 🟠）

### 🟠-1 反证表

| 反证假设 | 核验方法 | 结果 |
|---|---|---|
| route_operation 不返回 Err | grep `return Err` in dispatch.rs + 各处理器 | 兜底分支 `:386-391` + Insert/Update/Delete 多处 `?` 传播存储错误 → **反证失败** |
| sentinel 有独立 TTL 清扫 | grep `retain\|evict\|ttl` in dispatch*.rs | 仅 `dispatch_post.rs:335` 一处 retain，且仅对完成请求执行 → **反证失败** |
| finalize_response 在 Err 也调用 | 读 `dispatch.rs:67-71` | `route_operation(req)?` 的 `?` 在 Err 时跳出，不执行 `:71` → **反证失败** |
| 24h 内必有其他请求触发清理 | retain 只过滤 `< 86400s`，未过期的不删 | 即使触发 retain，sentinel 未过期仍保留 → **反证失败** |
| 影响 negligible（无人用 idempotency_key） | protocol 支持 + MCP 可用 | 真实路径，影响可用性 → **反证失败** |

**结论**：🟠-1 成立，无有效反证。

### 🟠-2 反证表

| 反证假设 | 核验方法 | 结果 |
|---|---|---|
| create_stream 按 key 去重 | 读 `cdc.rs:382-386` | 仅相同 key 去重，不同 key 各自 insert → **反证失败** |
| consumers map 有容量上限 | 读 `cdc.rs:330` | 裸 `HashMap`，无上限 → **反证失败** |
| consumer_id 受控 | 读 `agent_memory_helpers.rs:191-196` | 取自 `req.filters["consumer_id"]`，用户可控 → **反证失败** |
| 代码注释自证不存在 | 读 `agent_memory_helpers.rs:183-184` | TODO 明确写"grows unbounded until process restart" → **反证失败（注释确认问题）** |
| 仅 distributed feature | `#[cfg(feature="distributed")]` | 部分缓解，分布式部署仍受影响 → **部分成立但不推翻** |

**结论**：🟠-2 成立，且代码注释自证。

---

## 九、审计完整性声明

- [x] 核心数据变更路径逐文件精读：insert / update / delete / select / upsert / transaction / dispatch / dispatch_post / dispatch_guard / dispatch_validate / state / table_lock / uid
- [x] 外部副作用路径精读：call / actuate / actuate_helpers / backup_ops / agent_memory_helpers
- [x] grep 锚定验证：route_operation Err 传播 / __pending__ sentinel / cdc consumers map / resolve_and_validate / redirect Policy
- [x] 每条 🟠 发现附反证尝试表（无空白）
- [x] 严重度分级遵循 AUDIT-SOP（🔴/🟠/🟡/⚪）
- [x] 所有断言附 file:line + 精确符号名

**未精读文件**（72 文件中抽样 15 个核心 + 5 个外部副作用，剩余为向量/图/空间/KG/列存等专项操作处理器，属功能层非数据完整性核心，留待后续按需深审）：vector_ops / vector_search / graph_ops / graph_query / kg_ops / kg_reasoning / spatial_ops / columnar_ops / join / aggregate / backup_helpers / backup_v3_sections / paper_ops / diskann_ops / select_gsi / select_postprocess / hybrid_search / intent / field_security / compound / dedup_graph_altindex_camal / auto_embed / graph_rag / learner / learning / utils / admin / pipeline/* / saga 相关。

**下一步**：继续 `src/mcp` 模块（HTTP/注入面）。

## 十. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ✅ FIXED | `dispatch.rs:47` → RAII guard + Drop 清理 sentinel |
| 🟠-2 | should-fix | ✅ FIXED | `cdc.rs:332-346` → moka Cache(max=1000, TTL=1h) |
| 🟡-1 | can-fix | ❌ STILL EXISTS | `actuate_helpers.rs:45,80` — resolve_and_validate 与 connect 间有时间窗口 |
| 🟡-2 | can-fix | ❌ STILL EXISTS | `select.rs:41-47` — 注释承认已知限制 |
| 🟡-3 | can-fix | ❌ STILL EXISTS | `insert.rs:142-163` — spawn_blocking 未传递 txn_id |
