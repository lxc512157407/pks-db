# 专利技术交底书：一种数据库存储引擎管道的统一 Hook 横切面挂载方法及系统

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种数据库存储引擎二进制处理管道的统一 Hook 横切面挂载方法及系统**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

数据库的横切关注点（审计、加密、监控、权限、热区管理、CDC、缓存失效）通常以以下方式实现：

1. **散写主路径**：在每个 `insert/update/delete/scan` 分支里手动调用审计/加密逻辑。结果是主路径臃肿、每次加新横切能力都要改主路径。
2. **SQL 级触发器**：PostgreSQL 的 `BEFORE/AFTER INSERT` 触发器、MySQL 的 trigger。缺点是只在 SQL 层可见，无法覆盖内部 WAL  replay、Raft apply、bitcask 行缓冲等非 SQL 路径。
3. **OS 级探针**：Linux `kprobes` / `tracepoints`、Windows ETW。缺点是粒度太粗（系统调用级），无法感知数据库内部的表名、key、操作类型。
4. **中间件/代理**：在数据库前面加一层审计代理（如 MySQL Proxy）。缺点是增加了网络跳数、无法覆盖 crash recovery WAL replay 等内部路径。

**没有一种机制能在数据库内部的二进制处理管道上，以统一 trait 接口、before/after 对称挂载点、默认 noop 零侵入的方式插入横切逻辑。**

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| AspectJ / Spring AOP | Kiczales et al., ECOOP 1997 | 面向切面编程，before/after/around 通知 | 在应用层/语言级，不感知数据库内部二进制管道 |
| SQL Triggers | SQL:1999 | BEFORE/AFTER 行级或语句级触发器 | 仅在 SQL 解析层，无法覆盖 WAL、bitcask、PaxBlock 等内部路径 |
| PostgreSQL executor hooks | PostgreSQL, 2000s | C 函数指针，插件可插入执行器 | 散落式 API，非统一 trait；无 before/after 对称设计 |
| MySQL plugin API | Oracle, 2000s | 存储引擎插件接口 | 仅存储引擎替换，无全链路横切挂载点 |
| Linux kprobes / tracepoints | Linux kernel | 系统调用级动态探针 | 操作系统级，不感知数据库内部语义（表名/key/op_type） |
| SQL Server ESE | Microsoft, 2000s | 可扩展存储引擎 | 仅存储层，无统一横切面 |

**本发明关键差异**：在**数据库内核的二进制处理管道**上，定义统一的 `PksHook` trait（10 个挂载点，默认全 noop），横切插件只 override 关心的方法，主路径零改动。挂载点按数据流顺序排列：`on_access` → `before_gate` / `after_gate` → `before_wal` / `after_wal` → `before_batch` / `on_batch` / `after_batch` → `before_node` / `after_node`。

---

## 项目实施过程

### 3.1 技术方案总览

本发明提供一种**统一 Hook 横切面系统**，核心思想是：

- **管道 + 横切面**：数据流是一条二进制处理管道，横切能力是挂在管道上的钩子。
- **统一 trait**：`PksHook` trait 定义 10 个挂载点，每个挂载点对应数据流的一个环节。
- **默认全 noop**：新增钩子不修改现有逻辑，不 override 的方法什么都不做。
- **可短路 / 可失败**：`before_gate` 可返回 `ShortCircuit` 拒绝请求；`on_batch` 可返回 `Err` 上抛。
- **Leader + Follower 都触发**：观测点类钩子（`before_node` / `after_node`）在所有副本触发，不只是 Leader。

### 3.2 PksHook trait 定义

```rust
pub trait PksHook: Send + Sync {
    fn name(&self) -> &'static str { "anon" }

    // ② 访问记录（认证之前，凡到即记）
    fn on_access(&self, _ctx: &AccessCtx, _result: AccessResult) {}

    // ③ 闸门（Leader，before 可短路）
    fn before_gate(&self, _ctx: &HookCtx) -> GateAction { GateAction::Continue }
    fn after_gate(&self, _ctx: &HookCtx) {}

    // ④ WAL（Leader，不可短路）
    fn before_wal(&self, _ctx: &HookCtx) {}
    fn after_wal(&self, _ctx: &HookCtx) {}

    // ⑤ 攒批 + Raft flow（Leader）
    fn before_batch(&self, _ctx: &HookCtx) {}
    fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> { Ok(()) }
    fn after_batch(&self, _ctx: &HookCtx, _result: &PksResult<()>) {}

    // 节点（Leader+Follower，不可短路）
    fn before_node(&self, _ctx: &HookCtx) {}
    fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {}
}
```

### 3.3 挂载点与数据流对应关系

```
REQ → ② on_access(访问记录) → ③ before_gate(权限短路)/after_gate
   → ④ before_wal/after_wal(热区注册/审计取值)
   → ⑤ before_batch/on_batch(Raft flow)/after_batch
   → 节点 before_node/after_node(观测/缓存失效/ACL变更) → RSP
```

每个环节的 before/after 成对出现，默认全 noop。性能排查时只需 override 关心的配对，不用改 trait 签名。

### 3.4 统一上下文 HookCtx

不同挂载点填入不同字段（可选），合并了旧的 `DmlContext`（请求层）、`ApplyContext`（状态机层）和 `LogContext`（日志）：

```rust
pub struct HookCtx {
    pub op_type: WalOpType,        // Insert/Update/Delete/CreateTable/...
    pub table: String,             // 表名
    pub key: i64,                  // 主键
    pub principal: Option<Arc<Principal>>,  // ③④ 有，节点层无
    pub values: Option<Vec<CompactValue>>,  // ④ 审计取值用
    pub lsn: Option<u64>,          // 节点层有（apply 时）
    pub is_leader: Option<bool>,   // Raft 路由用
    pub leader_addr: Option<SocketAddr>,    // Raft 路由用
}
```

### 3.5 HookRegistry 执行器

`HookRegistry` 按注册顺序遍历执行钩子：

- `run_before_gate`：遇 `ShortCircuit` 立即停止，返回拒绝结果。
- `run_after_wal`：全部执行，不可失败（热区注册、审计取值挂这）。
- `run_on_batch`：任一失败即返回 `Err`（Raft flow 可失败）。
- `run_before_node` / `run_after_node`：全部执行，Leader + Follower 都触发。

### 3.6 已有插件实现

| 插件 | 挂载点 | 作用 | 源码位置 |
|------|--------|------|---------|
| `AccessLogHook` | `on_access` | 访问记录（凡到即记） | `src/hooks/adapters/access_log.rs` |
| `AuthzHook` | `before_gate` | 权限检查（可短路） | `src/hooks/adapters/authz.rs` |
| `FreshnessHook` | `before_gate` | 会话新鲜度检查 | `src/hooks/adapters/freshness.rs` |
| `HotRegionHook` | `after_wal` | 热区注册（写入瞬间） | `src/hooks/adapters/hot_region.rs` |
| `AuditValueHook` | `after_wal` | 审计取值（Old/New） | `src/hooks/adapters/audit.rs` |
| `CdcHook` | `after_wal` | CDC 变更事件捕获 | `src/hooks/adapters/cdc.rs` |
| `AuditLeaderHook` | `after_gate` | Leader 侧审计落盘 | `src/hooks/adapters/audit.rs` |
| `AuditNodeHook` | `after_node` | Follower 侧审计落盘 | `src/hooks/adapters/audit.rs` |
| `RaftFlowHook` | `on_batch` | Raft 多节点复制 | `src/hooks/adapters/raft_flow.rs` |

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `PksHook` trait 定义 | `src/hooks/mod.rs` | 192-251 | ✅ 已落地 |
| `HookCtx` / `GateAction` / `AccessCtx` | `src/hooks/mod.rs` | 76-184 | ✅ 已落地 |
| `HookRegistry` 执行器 | `src/hooks/mod.rs` | 259-395 | ✅ 已落地 |
| `AccessLogHook` | `src/hooks/adapters/access_log.rs` | — | ✅ 已落地 |
| `AuthzHook` / `FreshnessHook` | `src/hooks/adapters/{authz,freshness}.rs` | — | ✅ 已落地 |
| `HotRegionHook` | `src/hooks/adapters/hot_region.rs` | — | ✅ 已落地 |
| `AuditValueHook` | `src/hooks/adapters/audit.rs` | — | ✅ 已落地 |
| `CdcHook` | `src/hooks/adapters/cdc.rs` | — | ✅ 已落地 |
| `AuditLeaderHook` / `AuditNodeHook` | `src/hooks/adapters/audit.rs` | — | ✅ 已落地 |
| `RaftFlowHook` | `src/hooks/adapters/raft_flow.rs` | — | ✅ 已落地 |
| 挂载点接入主路径 | `src/distributed/remote_backend.rs`、`src/distributed/shared_wal.rs`、`src/distributed/state_machine.rs` | — | ✅ 9/10 已接入 |
| HookRegistry 注入 | `src/engine/builder.rs` | — | ✅ 已落地 |
| 旧 trait 删除 | — | — | ✅ 已落地（4 旧 trait + HookManager 已删） |

### 4.2 设计原则

1. **统一命名**：`before_x` / `after_x`（动词在前），禁止 `x_before` / `x_after`。
2. **默认全 noop**：新增钩子不修改现有逻辑。
3. **可短路**：`before_gate` 可以提前拒绝，不进主流程。
4. **可失败**：`on_batch` 可以返回 `Result`，失败不影响其他节点。
5. **Leader+Follower 都触发**：观测点类钩子在所有副本触发。

### 4.3 架构图

```
┌─────────────────────────────────────────────────────────────┐
│                    PksDb 主路径                               │
│  REQ → ACCESS → GATE → WAL → BATCH → NODE → RSP             │
└─────────────────────────────────────────────────────────────┘
       │          │        │        │        │        │
       ▼          ▼        ▼        ▼        ▼        ▼
   ┌───────┐  ┌──────┐ ┌──────┐ ┌──────┐ ┌──────┐ ┌──────┐
   │on_access│ │before│ │before│ │before│ │before│ │before│
   │       │ │gate  │ │wal   │ │batch │ │node  │ │node  │
   └───────┘  └──────┘ └──────┘ └──────┘ └──────┘ └──────┘
   ┌───────┐  ┌──────┐ ┌──────┐ ┌──────┐ ┌──────┐ ┌──────┐
   │Access │ │Authz │ │HotReg│ │Audit │ │Raft  │ │Audit │
   │LogHook│ │Hook  │ │ion   │ │Value │ │Flow  │ │Node  │
   │       │ │Fresh │ │Hook  │ │Hook  │ │Hook  │ │Hook  │
   └───────┘  └──────┘ └──────┘ └──────┘ └──────┘ └──────┘
                   ▲        ▲        ▲        ▲        ▲
                   └────────┴────────┴────────┴────────┘
                            HookRegistry
```

**图 1**：统一 Hook 横切面挂载系统架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种数据库存储引擎管道的横切面挂载方法，其特征在于，包括：

- **定义统一 Hook trait**：在数据库内核中定义一个包含至少 7 个挂载点的 trait，每个挂载点对应二进制处理管道的一个环节，所述挂载点包括访问记录、闸门前后、WAL 前后、攒批前后和节点前后；
- **默认 noop 实现**：trait 的每个方法提供空操作默认实现，插件仅重写关心的挂载点；
- **Hook 注册中心**：维护一个按注册顺序执行的钩子列表，每个挂载点提供对应的执行方法；
- **短路与失败机制**：闸门前的挂载点支持返回短路决策，拒绝请求不进 WAL；攒批挂载点支持返回错误，上抛至调用方；
- **双层次触发**：节点前后挂载点在 Leader 和 Follower 均触发，用于观测和一致性维护；
- **注入与隔离**：主路径仅通过注册中心间接调用钩子，不感知任何具体插件类型。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述统一 Hook trait 还包括 Raft 路由查询方法，用于钩子查询当前节点是否为 Leader 及 Leader 地址。
3. 根据权利要求 1，其特征在于，所述访问记录挂载点在认证之前触发，记录所有到达请求，包括认证失败和权限拒绝的请求。
4. 根据权利要求 1，其特征在于，所述 WAL 后挂载点在数据持久化后、状态机 apply 前触发，此时旧值尚未被覆盖，用于同步采集审计 Old/New Value。
5. 根据权利要求 1，其特征在于，所述攒批挂载点接收已攒成批的写条目列表，在多节点场景下触发 Raft AppendEntries 并发复制。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
