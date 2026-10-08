# 统一钩子体系设计（PksHook trait）

> **⚡ 当前状态（2026-08-09 更新）**：本设计已落地。`PksHook` trait + `HookRegistry`
> 已是唯一钩子体系。下文 §1 的 6 trait 基线表中，**4 个已删**
> （`LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/`ApplyBeforeHook`/`ApplyAfterHook`
> + `HookManager`），逻辑内联进适配器（今 `crates/pks-engine/src/hooks/adapters/` 目录，按插件分文件；
> 当时 8 个 PksHook 实现，现全量清册 grep `impl PksHook for` 取得）；
> §7 平替步骤 1-6 全部执行完毕。**仅保留** `WriteLogger`（审计 logger trait，被
> 审计适配器持有）+ `WalReplicationHook`（Raft 复制核心，被 `RaftFlowHook` 包装，
> `on_batch` 挂载点有意走它不接管）。下文保留原始基线描述供追溯。

> 目标：把现在散落在 2 个文件、6 个 trait、3 个 Context 的钩子体系，
> 统一成一个 `PksHook` trait + 一个 Registry。平替（A 方案），不删原实现
> 直到新实现验证通过。

## 1. 现状（平替基线，已源码核实）

| trait | 文件 | 链路位置 | 签名要点 | 短路 | Principal | 谁执行 | 实现 |
|---|---|---|---|---|---|---|---|
| `LeaderDmlBeforeHook` | auth/leader_dml_hooks.rs:101 | ③闸门前 | `before(&DmlContext)->BeforeAction` | ✅ | ✅ | Leader | Authz+Freshness |
| `LeaderDmlAfterHook` | :106 | ④WAL后 | `after(&DmlContext,&Result)` | ❌ | ✅ | Leader | AuditLeader |
| `WalReplicationHook` | distributed/wal_hook.rs:33 | ⑤攒批 | `on_batch_flushed(&[WalEntry],AckLevel)->Result` | ❌ | ❌ | Leader | Raft+Noop |
| `ApplyBeforeHook` | auth/leader_dml_hooks.rs:113 | 节点前 | `before_apply(&ApplyContext)` | ❌ | ❌ | Leader+Follower | **0(空)** |
| `ApplyAfterHook` | :118 | 节点后 | `after_apply(&ApplyContext,&Result)` | ❌ | ❌ | Leader+Follower | AuditApply |
| `WriteLogger` | :142 | (被Audit调) | `log_write(&LogContext)` | ❌ | ✅ | — | Audit+Noop |

**3 个散落事件钩子**（都在 state_machine apply 内部，是 after_node 的子事件）：
- `invalidate_hook`(:561) — apply 后缓存失效（DDL 清缓存）
- `shard_config_hook`(:503) — apply ShardConfigChange 切路由
- `acl_change_hook`(:512+) — apply CreateRole/DropRole/Grant/Revoke 更新权限

**3 个 Context**：DmlContext(请求层,有Principal) / ApplyContext(状态机层,无Principal) / LogContext(日志)

## 2. 设计决策（已与用户确认）

- **WalReplicationHook 并入主 trait**（on_batch 作为一个方法）——钩子在一起方便互相引用
- **3 个散落事件钩子纳入**——它们是 after_node 的子事件，用 op_type 区分，不单独成 trait
- **全量平替（A 方案）**——开发阶段不留技术债

## 3. PksHook trait 设计

```rust
/// 统一钩子 trait：覆盖写数据流的全链路。
///
/// 每个方法对应架构图的一个环节，默认全 noop——
/// 插件只 override 关心的方法，零侵入。
///
/// 链路位置（对应 architecture.md 数据流图），每个环节都 before/after 对称：
///   ③闸门 → before_gate (可短路) / after_gate
///   ④WAL  → before_wal / after_wal (热区注册 / 审计取值)
///   ⑤攒批 → before_batch / on_batch (Raft flow) / after_batch
///   节点  → before_node (观测/计时起点) / after_node (观测终点 / 缓存失效 / ACL变更 / 分片变更)
///
/// # 对称原则
///
/// 钩子是成对的前后。**用不用是你的事，有没有是 trait 的事**——
/// 每个环节都有 before/after 配对，默认全 noop。性能排查天然在
/// 节点前后（或任意环节前后）打点计时，不需要改 trait。
///
/// # 命名约定（铁律）
///
/// 一律 `before_x` / `after_x`（动词在前），**禁止** `x_before` / `x_after`——
/// 这样在 IDE 里输入 `before_` 就列出全部前置钩子，输入 `after_` 就列出全部后置。
/// 唯一例外 `on_batch`：它是"执行"动作（返回 `Result`，可失败、可短路 Raft flow），
/// 不是 before/after 观测点，不参与配对。
pub trait PksHook: Send + Sync {
    /// 钩子名（调试/日志标识）
    fn name(&self) -> &'static str { "anon" }

    // ── ③ 闸门（Leader，before 可短路）────────────────────
    /// 闸门前：权限/新鲜度检查。返回 ShortCircuit = 拒绝，不进 WAL。
    fn before_gate(&self, _ctx: &HookCtx) -> GateAction { GateAction::Continue }

    /// 闸门后：闸门已通过、WAL 前。可记"放行了什么"。
    fn after_gate(&self, _ctx: &HookCtx) {}

    // ── ④ WAL（Leader，不可短路）──────────────────────────
    /// WAL 写前：最后一个"还没落盘"的观测点。
    fn before_wal(&self, _ctx: &HookCtx) {}

    /// WAL 写后：热区注册、审计取值（读Old+组New）挂这。
    /// ★ 此时数据还没被 apply 覆盖——读旧值的时机天然正确。
    fn after_wal(&self, _ctx: &HookCtx) {}

    // ── ⑤ 攒批 + Raft flow（Leader）───────────────────────
    /// 攒批前：批量组装前的观测点（计时起点）。
    fn before_batch(&self, _ctx: &HookCtx) {}

    /// 攒批执行：WAL flush 后攒成批量，多节点在这发 Raft AppendEntries。
    /// 默认 noop（单节点/无复制场景）。
    fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> { Ok(()) }

    /// 攒批后：批量已发出、进节点前的观测点（计时终点）。
    fn after_batch(&self, _ctx: &HookCtx, _result: &PksResult<()>) {}

    // ── 节点（Leader+Follower，不可短路）──────────────────
    /// 节点前：apply 前触发。观测/计时起点。
    fn before_node(&self, _ctx: &HookCtx) {}

    /// 节点后：apply 后触发。观测/计时终点、缓存失效、ACL/分片变更。
    /// Context 的 op_type 区分子事件（CreateRole/ShardConfigChange/...）。
    fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {}
}
```

## 4. 统一上下文 HookCtx

现有 3 个 Context 合一（字段可选，按位置填充）：

```rust
/// 统一钩子上下文。不同位置填不同字段。
#[derive(Debug, Clone)]
pub struct HookCtx {
    // ── 公共 ──
    pub op_type: WalOpType,
    pub table: String,
    pub key: i64,

    // ── 请求层才有（③④，Leader 路径）──
    pub principal: Option<Arc<Principal>>,   // ③④ 有，节点层无
    pub values: Option<Vec<CompactValue>>,    // ④ 取新值用（审计）

    // ── 状态机层才有（节点前/后）──
    pub lsn: Option<u64>,                     // 节点层有（apply 时），请求层无

    // ── Raft 路由信息（on_batch 用）──
    pub is_leader: Option<bool>,
    pub leader_addr: Option<std::net::SocketAddr>,
}

/// 闸门决策
pub enum GateAction {
    Continue,
    ShortCircuit(PksResult<()>),
}
```

## 5. 现有插件 → PksHook 映射（平替）

| 现有实现 | 平替为 | override 哪个方法 |
|---|---|---|
| `AuthzBeforeHook` | `AuthzHook` | `before_gate` |
| `FreshnessBeforeHook` | `FreshnessHook` | `before_gate` |
| `AuditLeaderAfterHook` | `AuditLeaderHook` | `after_wal` |
| `RaftReplicationHook` | `RaftFlowHook` | `on_batch` + `is_leader`/`leader_addr` |
| `AuditApplyHook` | `AuditNodeHook` | `after_node` |
| `AuditLogManagerLogger` | 保留为 WriteLogger（被 Audit 钩子内部调用） | — |
| **新：热区注册** | `HotRegionHook` | `after_wal` |
| **新：审计取值** | `AuditValueHook` | `after_wal`（读Old+组New，扔异步队列） |
| **新：性能探针** | `PerfProbeHook` | 任意环节的 before/after 配对（见下） |
| `invalidate_hook`(散落) | `CacheInvalidateHook` | `after_node`（按 op_type=DDL 触发） |
| `shard_config_hook`(散落) | `ShardConfigHook` | `after_node`（按 op_type=ShardConfigChange） |
| `acl_change_hook`(散落) | `AclChangeHook` | `after_node`（按 op_type=CreateRole/...） |

> **对称的意义**：before_gate/after_gate、before_wal/after_wal、before_batch/on_batch/after_batch、
> before_node/after_node 全配对。现有插件只 override 单边（如 Authz 只用 before_gate），
> 但 trait 提供**完整的配对**——将来性能探针要测"WAL 写入耗时"就 override before_wal +
> after_wal，要测"闸门到节点总延迟"就 before_gate + after_node，不用改 trait。

## 6. Registry（统一管理器）

```rust
/// 统一钩子注册中心。替代现在的 HookManager + 散落 Box<dyn Fn>。
/// 每个环节都有 before/after 对称的执行方法。
pub struct HookRegistry {
    hooks: RwLock<Vec<Arc<dyn PksHook>>>,
}

impl HookRegistry {
    // ── ③ 闸门 ──
    /// 按顺序执行 before_gate，遇 ShortCircuit 停止。
    pub fn run_before_gate(&self, ctx: &HookCtx) -> Option<PksResult<()>> { ... }
    /// 全部执行 after_gate。
    pub fn run_after_gate(&self, ctx: &HookCtx) { ... }

    // ── ④ WAL ──
    /// 全部执行 before_wal。
    pub fn run_before_wal(&self, ctx: &HookCtx) { ... }
    /// 全部执行 after_wal（热区注册、审计取值等）。
    pub fn run_after_wal(&self, ctx: &HookCtx) { ... }

    // ── ⑤ 攒批 ──
    /// 全部执行 before_batch（计时起点）。
    pub fn run_before_batch(&self, ctx: &HookCtx) { ... }
    /// 执行 on_batch（Raft flow）。
    pub fn run_on_batch(&self, entries: &[WalEntry], ack: AckLevel) -> PksResult<()> { ... }
    /// 全部执行 after_batch（计时终点）。
    pub fn run_after_batch(&self, ctx: &HookCtx, result: &PksResult<()>) { ... }

    // ── 节点 ──
    /// 全部执行 before_node（观测/计时起点）。
    pub fn run_before_node(&self, ctx: &HookCtx) { ... }
    /// 全部执行 after_node（观测终点、缓存失效、ACL/分片变更）。
    pub fn run_after_node(&self, ctx: &HookCtx, result: &PksResult<()>) { ... }
}
```

## 7. 平替步骤（不删原实现，验证后才换）

1. 新建 `src/hooks/mod.rs`，定义 `PksHook` + `HookCtx` + `GateAction` + `HookRegistry`
2. 逐个写新插件实现（AuthzHook/FreshnessHook/AuditLeaderHook/RaftFlowHook/AuditNodeHook）
3. 新旧并存：builder 同时注册新旧，加 cfg flag 切换
4. 跑全量测试，确认新钩子链行为等价
5. 切换：builder 改用 HookRegistry，删除旧 6 trait + 2 HookManager + 3 散落 Box<dyn>
6. 再跑全量测试

## 8. 性能排查观测点（PerfProbeHook 示例）

```rust
impl PksHook for PerfProbeHook {
    fn name(&self) -> &'static str { "perf_probe" }

    fn before_node(&self, ctx: &HookCtx) {
        // 计时起点（按 lsn/table/op_type 打点）
        self.timings.write().insert(ctx.lsn, Instant::now());
    }

    fn after_node(&self, ctx: &HookCtx, _result: &PksResult<()>) {
        // 计时终点，记录每批处理耗时
        if let Some(start) = self.timings.write().remove(&ctx.lsn) {
            let elapsed = start.elapsed();
            tracing::info!(lsn=?ctx.lsn, op=?ctx.op_type, ?elapsed, "node_apply");
        }
    }
}
```

覆盖的观测指标：
- **每批处理耗时**（before_node → after_node）
- **WAL 到 apply 延迟**（after_wal 记时间戳，before_node 算差值）
- **闸门拒绝率**（before_gate 返回 ShortCircuit 计数）
- **复制延迟**（on_batch 发出到 majority ACK 的耗时）
