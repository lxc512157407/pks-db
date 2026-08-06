# 审计表（`__audit_log`）开发进度

> **状态**：核心闭环已完成并推送（commit `8f700d2c`），但有两个待办阻塞"功能完整"。
> **最后更新**：2026-08-06
> **承接条件**：等权限系统找到统一写入入口后，合并规划统一钩子层（见 §4）。

---

## 1. 已完成（核心闭环 ✅）

审计从「内存环形 buffer + JSONL 文件」改造为「内置系统表 `__audit_log`」，走默认 BitcaskBackend，自动享有冷热区。

### 1.1 实现内容

| 模块 | 文件 | 说明 |
|---|---|---|
| 审计表定义 | `src/protocol/audit_table.rs`（新增） | `SYS_AUDIT_LOG` 常量 + `audit_log_entity_def()` + `ensure_audit_log_table()` |
| AuditLogManager 重写 | `src/protocol/audit_log.rs` | storage 弱引用 + crossbeam channel + 后台 writer 线程攒批落表 |
| 不可篡改机制 | `src/protocol/system_tables.rs`（新增） | `IMMUTABLE_TABLES` 列表 + `is_immutable_table()` + `is_op_allowed_on_immutable()` |
| 3 层防御 | validate.rs / pks_provider.rs / engine+state_machine | 见 §1.3 |
| 注入点 | `src/engine/mod.rs` + `config.rs` | `from_components` / `open_with_config` 调 `attach_storage` |
| 废弃旧代码 | 删除 `audit_log_persist.rs` + `AuditLogBuffer` + 全局 shim 降级 | |

### 1.2 表结构（`__audit_log`）

```
id            I64  primary_key  (自增，= 存储 key)
timestamp     String            (ISO 8601 UTC)
agent_id      String
operation     String            (DSQP operation 名)
table         String  indexed   (目标表，DDL 用 "*")
filters       Json
result        String            ("success" | "error")
rows_affected I64
trace_id      String? nullable
ip            String? nullable
extend        Json?  nullable   (★ 扩展字段：元数据/额外参数/会话信息)
```

### 1.3 不可篡改 3 层防御

| 层 | 位置 | 覆盖 |
|---|---|---|
| 第 1 层 | `protocol/validate.rs::validate_request` | 所有 DSQP 操作（Delete/Update/Upsert/DropTable/Forget 等） |
| 第 2 层 | `datafusion/pks_provider.rs` DML override | SQL DELETE/UPDATE/TRUNCATE/INSERT OVERWRITE |
| 第 3 层 | `engine/mod.rs::drop_table`+`clear_all_schemas` + `distributed/state_machine.rs` | 公共 DDL API + 分布式 WAL 回放 |

- `clear_all_schemas` 内部**排除**不可变表（重建其 entity_graph 注册，不动数据）
- `drop_table` 直接拒绝（返回 PermissionDenied）

### 1.4 关键设计决策

- **异步写入**：业务线程 `audit()` 仅 O(1) channel send；后台线程攒批（64 条 / 500ms 超时）批量 `insert_many_binary`。仿 `GroupCommitWal` 的优雅 shutdown。
- **全部 fail-open**：任何审计写入失败（channel 满/落表失败）仅 `tracing::warn`，不阻断业务。DDL 也从原来的 fail-closed 改为 fail-open，统一语义。
- **无容量上限**：不自动清理（原计划"用户用 SQL DELETE 清理"，但 DELETE 被不可篡改保护禁了 → **见 §3 待办 1**）。
- **主键 `id`**：I64 自增（`AuditLogManager` 内 `AtomicI64`，attach 时扫表恢复 max key）。**必须有 primary_key 字段**——无主键时 Bitcask scan 会漏读（已踩坑，见 §5）。
- **`extend` 字段**：Json nullable，存元数据/额外参数/会话信息/用户自定义标签。
- **`ensure_audit_log_table` 双侧校验**：同时检查 storage namespace + entity_graph 注册，避免"namespace 存在但 entity 未注册"导致 scan 漏读（见 §5 踩坑记录）。
- **循环依赖规避**：`ensure_audit_log_table` 直接走 `storage.create_table` + `register_entity`，不经 `PksDb::create_table`（否则建审计表触发审计→死循环）。

### 1.5 已通过测试

| 测试 | 数量 |
|---|---|
| `protocol_audit_log_tests`（lib，序列化 + shim + table） | 25 |
| `protocol_audit_log_tests`（集成，真实 PksDb + 不可篡改） | 12 |
| `executor_dispatch_post_tests`（审计写入验证） | 21 |
| `mcp_audit_backup_attack_tests`（MCP pks://audit 端到端） | 11 |
| `audit_fix_verification_tests` | 27 |
| `system_tables`（不可篡改 helper 单元） | 3 |
| 其他受影响测试（round25/boundary/submodules） | 已适配通过 |

---

## 2. 已知遗留问题（非本次引入，原设计遗留）

1. **`ip` 字段全生产路径传 None**：`AuditEntry.ip` / `AuditInput.ip` 已定义，但 `dispatch_post.rs` 与所有 admin 路径都填 `None`，来源 IP 未采集。
2. **`rows_affected` 语义不准**：dispatch_post 用 `response.data.len()`，可能是结果集大小而非实际变更行数。
3. **`fsync_interval_secs` 配置已废弃**：字段保留做 serde 向后兼容，但不再生效（审计走表存储，不再用 JSONL）。

这些不影响审计可用性，可后续优化。

---

## 3. 阻塞"功能完整"的 2 个待办

### 待办 1：审计表无法清理（自相矛盾）🔴

**问题**：方案说"无上限，用户用 SQL DELETE WHERE timestamp < ... 自行管理"，但不可篡改保护把 DELETE 禁了 → 审计表只增不删、无限增长。

**推荐方案**：提供特权内部方法 `db.purge_audit_log(before: Timestamp)`，它绕过 3 层防御、专门删超期记录，且这个清理动作本身也记一条审计（`"audit_purged before=xxx"`）。这样既不可被普通 SQL 篡改，又能控制增长。

**待定**：保留期策略（固定天数？还是配置项？）等统一钩子层一起定。

### 待办 2：复杂 SQL 写操作不被审计 🟡

**问题**：`handle_write_side_effects` 只挂在 DSQP 路径。SQL 经 `PksSqlRouter` 路由时：
- **简单 SQL**（能转译的 INSERT/UPDATE/DELETE）→ 转 DSQP → **会被审计** ✅
- **复杂 SQL**（转译失败、走 `ctx.sql` 的）→ 直接调 `PksTableProvider.delete_from/update` → **不经 dispatch_post → 不审计** ❌

**当前结论**：这个问题的根因是**架构层面缺少统一的写入拦截点**，不是单纯补几个 audit 调用能根治的。与权限系统面临的是同一个问题 → **合并规划，见 §4**。

---

## 4. ⭐ 与权限系统合并规划：统一写入入口 + 钩子层（待启动）

### 4.1 背景

权限系统（Plan 23，`src/auth/`）也在找"所有写操作的统一入口"做授权校验。审计和权限是同一个问题——都需要一个**所有写操作必经的拦截点**。

探索确认：**当前代码没有这个统一 WAL/拦截层**。
- 默认引擎 Bitcask：DSQP 和 SQL 写入都直接 `storage.insert` → Bitcask journal append，**不经过任何独立 WAL**
- `GroupCommitWal` 只被 PaxBackend 用（非默认）
- `RaftLogStore` 只被分布式多节点用
- Bitcask journal 是底层落盘点，但只有 key+value 字节，**拿不到 agent_id/trace_id/ip 等审计/权限要素**

### 4.2 目标架构（用户的设想，正确）

```
请求（DSQP / SQL / 内部写）
   │
   ▼
[统一 WriteLog / 拦截层]  ← 请求一到、执行前就记录
   │
   ├─ before_write 钩子 trait  ← 权限校验、加密预处理、用户自定义逻辑
   │     （可拦截/拒绝请求）
   │
   ├─ 实际执行（storage.insert 等）
   │
   └─ after_write 钩子 trait   ← 审计记录、缓存失效、复制、用户自定义逻辑
```

审计和权限都作为这个钩子层的**内置消费者**，而不是各自在分散的入口点打补丁。

### 4.3 候选方案（待权限侧入口调研后定）

| 方案 | 说明 | 覆盖度 | 改动量 |
|---|---|---|---|
| A. 新建请求级 WriteLog + 钩子层 | 所有写操作执行前先记 log（含操作者/表/操作/filters/trace_id），提供 before/after 钩子 trait。审计、权限都是内置消费者 | 最全（DSQP+SQL+内部写） | 大 |
| B. 挂 Bitcask journal append 层 | `RegionManager::append_batch` 或 `PksEngine::insert` | 最全（所有落盘） | 中，但拿不到业务上下文（agent/trace/ip），需上层透传 |
| C. 只补 SQL 审计漏洞 | 在 `PksTableProvider` 的 insert/delete/update 镜像 audit 调用 | DSQP+SQL，不含分布式 Follower apply/内部写 | 小 |

**倾向**：方案 A（最正的架构，一劳永逸），但需等权限侧入口调研结论后合并定稿。

### 4.4 关键文件（实现时参考）

- **写操作入口**：`src/executor/dispatch.rs:71 route_operation`（DSQP 分发）、`src/datafusion/pks_provider.rs:188/244/281`（SQL DML override）
- **底层落盘**：`src/storage/bitcask/region/manager/ops.rs:22 append_batch`、`src/storage/bitcask/engine/insert.rs:90 insert`
- **现有钩子（可参考不可直接复用）**：`src/distributed/wal_hook.rs:33 WalReplicationHook`（只有 after、只在 distributed、签名缺审计上下文）
- **审计现状**：`src/executor/dispatch_post.rs:285`（DSQP 写后审计）、`src/protocol/audit_log.rs:270 audit()`
- **WalEntry 结构**：`src/storage/wal/types.rs`（lsn/txn_id/op_type/table/key/data，**无操作者身份**）

### 4.5 待权限侧确认的问题

1. 权限校验的统一入口找到了吗？是不是也想挂在请求级、执行前？
2. 权限需要的上下文（Principal/角色/租户）怎么从 HTTP/gRPC 边界透传到执行层？
   - 当前 `dispatch_guard.rs` 已有从 `req.via` 解析 Principal 的尝试（Plan 23 S23.0），可复用
3. 权限和审计是否共享同一个 before/after 钩子 trait，还是各自独立 trait？

---

## 5. 踩坑记录（供后续开发参考）

### 坑 1：无 primary_key 字段导致 Bitcask scan 漏读

**现象**：`insert_binary` 返回 Ok，`get(key)` 返回 Some（数据在），但 `scan` 返回 0 行。

**根因**：审计表 EntityDef 最初没声明 `primary_key: true` 字段。Bitcask 的 `scan_impl`（`backend_impl.rs`）依赖 entity_graph 中的 schema 注册才能 `deserialize_row_with_graph`；无主键时该路径异常。

**修复**：显式声明 `id: I64, primary_key: true` 字段（值 = 存储 key）。

### 坑 2：`ensure_audit_log_table` 只查 storage.scan 导致 entity 未注册

**现象**：表存在（`list_tables` 能看到）、`get` 能读到，但 `scan` 空、`query_audit_log` 空。

**根因**：原实现 `ensure_audit_log_table` 用 `storage.scan(SYS_AUDIT_LOG)` 判断表是否存在——但 `scan` 对空表返回 `Ok(empty)` 而非错误，且某些路径（如 insert_binary 的懒建 namespace）会使 namespace 存在但 entity 未注册。导致走了"表已存在"分支，跳过了 `create_table` + `register_entity`。

**修复**：双侧校验——同时检查 `entity_graph.contains_key(SYS_AUDIT_LOG)` 和 `storage.scan`，任一缺失都补注册。

### 坑 3：文件状态跟踪混乱（ZCode harness）

**现象**：`Write` 覆盖整个 `audit_log.rs` 后，Read 仍显示旧内容；多次 Edit 表面成功但内容未落盘。

**教训**：大文件重写后必须 `grep`/`Read` 核实关键字段（如 `extend`、`AuditEntryWithKey`）确实存在，不能信任工具的"已更新"提示。

---

## 6. 变更清单（commit `8f700d2c`）

**新增**：
- `src/protocol/audit_table.rs`（表定义 + ensure）
- `src/protocol/system_tables.rs`（不可篡改机制）

**重写**：
- `src/protocol/audit_log.rs`（AuditLogManager 异步 channel 版 + AuditEntry/Input 加 extend）

**删除**：
- `src/protocol/audit_log_persist.rs`
- `src/storage/audit_log_tests.rs`（buffer 内部测试，已无意义）

**修改**：
- `src/protocol/mod.rs`（模块声明 + re-export）
- `src/protocol/validate.rs`（第 1 层防御）
- `src/datafusion/pks_provider.rs`（第 2 层防御）
- `src/engine/mod.rs`（注入 + 第 3 层防御 + DDL fail-open + 公共查询方法）
- `src/engine/config.rs`（注入对齐）
- `src/distributed/state_machine.rs`（第 3 层防御）
- `src/config/subconfigs.rs`（AuditConfig 标记 deprecated）
- `src/executor/dispatch_post.rs` + `src/mcp/admin/{export,import,migration}.rs`（补 extend: None）
- 各测试文件

**注**：同一 commit 还包含权限系统骨架（`src/auth/` + dispatch_guard/net_guard 接入），那是并行工作。
