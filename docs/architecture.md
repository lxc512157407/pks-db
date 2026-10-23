# 架构设计

## 核心问题

PKS-DB 是一个**多形态数据库**，一套内核覆盖五种部署形态：

1. **嵌入式数据库**：嵌入式，不需要独立进程，宿主应用直接链接
2. **传统数据库（C/S）**：客户端/服务器架构，网络访问，兼容 SQL 入口
3. **分布式数据库**：Multi-Raft 多分片，RPC 节点间复制，水平扩展
4. **原生 AI 数据库**：MCP stdio + JSON 协议（DSQP），AI Agent 原生友好，混合检索
5. **云原生数据库**（存算分离 + 对象存储冷层 + 无状态计算节点 + K8s Operator 编排，弹性伸缩）

五种形态共享同一套**分层 + 横切面架构**和**二进制处理管道**，通过配置切换行为（单节点 skip Raft / 分布式启用 Raft / AI 模式启用 DSQP / 传统模式启用 SQL / 云原生启用存算分离）。

面对这些问题，我们选择**分层 +横切面架构**。

## 设计思想：管道与横切面

PKS-DB 的架构核心不是“五层堆叠”，而是**一条二进制处理管道**。
五种部署形态（嵌入式 / 传统 C/S / 分布式 / AI 原生 / 云原生）共享同一根管道，
通过入口协议（MCP / DSQP / SQL）和分布式层（单节点 / Multi-Raft / 存算分离）切换行为。

### 3.1 二进制边界原则

```
入口（序列化） → [ 二进制处理管道 ] → 出口（序列化）
```

- **入口**：客户端请求经五协议面进入——HTTP/MCP 三端点（`/mcp` stdio、`/dsqp` JSON-RPC、`/sql`）+ 三线协议（RESP/Redis、pgwire/PostgreSQL、mywire/MySQL），分别归一为 `DsqpRequest` / `DsqpOperation` 或对拍层等价结构（线协议面各自在端口边界序列化，与 HTTP 三端点同属唯一序列化边界）。
- **出口**：查询结果从统一的 `DsqpResponse` 序列化返回客户端。这是**唯一**的序列化出口。
- **中间全链路**：WAL、bitcask、PaxBlock、列写、行写、磁盘写入，**全部是二进制数据**。不经过任何序列化/反序列化。

**意义**：因为中间全链路是二进制流，所以处理函数可以插入到管道的**任意位置**，不需要关心序列化边界。

### 3.2 钩子 = 横切面

管道上的每个关键节点都有一个**钩子挂载点**。横切关注点不侵入主流程，只挂在钩子上：

- **审计**挂在 `after_wal`（数据已落 WAL、尚未被覆盖的瞬间）
- **热区注册**挂在 `after_wal`（写入瞬间即生效）
- **加密**挂在 `before_wal` / `after_node`
- **监控**挂在 `before_x` / `after_x` 全链路

新增横切能力时，只需新增钩子实现，不修改管道主流程。

### 3.3 写入 = 数据处理

写入不是“写动作”，是对数据的处理：

- **少量写入**：走行缓冲（bitcask），追加写快，后台异步旋转成列
- **多量写入**：直接组装列块（PaxBlock），零拷贝落盘

到达 PaxBackend 时，数据已经被抽象为统一的内部表示。存储层只负责持久化，不关心数据形态。

### 3.4 存储 = 抽象终点

存储层是管道的终点，也是**唯一持久化层**。所有写入路径（单节点/分布式、行写/列写）最终汇聚到 PaxBackend，通过可插拔后端（本地盘/对象存储/RPC）落地。

### 3.5 钩子设计原则

1. **统一命名**：`before_x` / `after_x`（动词在前），禁止 `x_before` / `x_after`
2. **默认全 noop**：新增钩子不修改现有逻辑
3. **可短路**：`before_gate` 可以提前拒绝，不进主流程
4. **可失败**：`on_batch` 可以返回 `Result`，失败不影响其他节点
5. **Leader+Follower 都触发**：观测点类钩子在所有副本触发，不只是 Leader

### 3.6 插件优先开发原则（后续开发的统一思想，强制）

> **这是开发规范，不是建议。** 新功能默认按此范式开发；现有功能改造时也优先
> 朝这个方向重构（如 SM2/SM9 加密、CDC、脱敏、监控都可作为插件挪出去）。

钩子管道已建好（[`crates/pks-hooks/`](../crates/pks-hooks/)：`PksHook` trait **14 挂载点**（写路径 11 + 读路径 3；写路径含批量闸门变体 `before_gate_many`，`native_impl.rs` 批量入口调用）+ `HookRegistry`；具体插件在 [`crates/pks-engine/src/hooks/adapters/`](../crates/pks-engine/src/hooks/adapters/)——按插件分文件）。生产 `impl PksHook` 全仓共 **18 个**：engine adapters 16 + `pks-executor` 的 ColumnSecurityHook + `pks-distributed` 的 ReconciliationHook（全量清册以 grep 为准：`grep -rn "impl PksHook for" crates/ --include="*.rs" | grep -v test`），Plan34 拆分后 root `src/hooks/` 仅余转发 shim。
**任何横切能力，先做成插件，再挂到挂载点——而不是写进主路径。**

> **覆盖面现状**：写路径 11 挂载点全在役（含批量闸门变体 `before_gate_many`）；读路径三挂载点（`on_query`/`before_scan`/
> `on_result`）已随 plan40 P0 落地（2026-08-30），列级安全已从 select 主路径迁出为
> `ColumnSecurityHook`（on_result，executor 装配点自注册）——**"读侧横切暂留主路径"
> 的过渡期状态已结束**，新读路径横切能力一律走挂载点。事务·DDL / 生命周期 / 分布式
> 事件挂载点（P1/P2/P3）仍未落地，路线图见
> [`docs/plans/plan40-hook-mountpoint-roadmap.md`](plans/plan40-hook-mountpoint-roadmap.md)。
> **挂载点生命周期纪律**：加一必审一（plan40 §4）——每加新挂载点必须同时审查
> 现有挂载点是否该合并/删除。2026-09-06 曾裁决 `before_batch`/`before_wal` 零消费者、
> 推迟处置；2026-10-22 复核该裁决已失效——两者均有生产消费者
> （`shared_wal/local.rs` 的 `run_before_batch` / `run_before_wal`）。
>
> **默认装配面（`build_hook_registry`，distributed 面）**：always-on 为
> Authz/Rls/OwnershipGate/Freshness/AuditLeader/AuditNode/AccessLog/IntentDefense
> + `inject_value_hot_hooks` 的 AuditValueHook/HotRegionHook；条件装配为
> JwtAuthHook（`auth-oauth` 编译）、CdcHook（启用 CDC）、AlertWebhookHook
> （设置 `PKS_ALERT_WEBHOOK_URL`）。读路径插件里，`ColumnSecurityHook` 由
> executor 在**配置了非空列级安全策略时**自注册；**`QueryAuditHook`/`MaskingHook`
> 是 plan40 P0 的示例插件，默认不在任何装配点注册**——需要查询审计/输出脱敏
> 的业务须显式 `HookRegistry::with(...)` 装配，未装配即不存在（插件语义，不是缺陷）。

**开发三步法**：

1. **实现成 `PksHook`**：新功能只 override 它关心的挂载点方法（其余继承默认 noop）。功能逻辑全部在插件里，主路径零改动。
2. **按需安装挂载**：插件在 builder / 配置里注册进 `HookRegistry`。"安装了才挂上，没安装就不存在"——主路径不知道、不依赖任何具体插件。
3. **组合而非堆叠**：同一挂载点可挂多个插件，按注册顺序执行。用户按场景挑插件组合，内核不臃肿。

**为什么强制插件优先**：
- **不臃肿**：不需要的能力不挂载 = 二进制/运行时都不背它。嵌入式裁剪、分布式加固、AI 模式增强各取所需。
- **灵活组合**：同一挂载点（如 `after_wal`）可同时挂热区注册、审计取值、加密——互不干扰，注册即生效。
- **可独立验证**：每个插件有独立单测；主路径测试不绑死具体横切实现。
- **演进无风险**：换插件实现不影响主路径；旧插件退役只需停止注册。

**已有插件先例**（都是 `PksHook` 实现，挂在具体挂载点）：
| 插件 | 挂载点 | 作用 |
|:---|:---|:---|
| `AccessLogHook` | `on_access`（②认证前） | 访问记录（凡到即记） |
| `AuthzHook` / `FreshnessHook` | `before_gate`（③闸门） | 权限 / 会话新鲜度（可短路） |
| `HotRegionHook` | `after_wal`（④WAL后） | 热区注册 |
| `AuditValueHook` | `after_wal`（④WAL后） | 审计 Old/New 取值 |
| `AuditLeaderHook` / `AuditNodeHook` | `after_gate` / `after_node` | 审计落盘 |
| `RaftFlowHook` | `on_batch`（⑤攒批） | Raft 复制 |
| `CdcHook` | `after_wal`（④WAL后） | CDC 变更事件（复用 capture_old_new 投递真实 after 载荷） |

**反模式（禁止）**：
- ❌ 把横切逻辑写进 `leader_dml` / `dispatch_sm9` / executor 主路径的每个分支（这就是钩子要消除的）。
- ❌ 让主路径 import 具体插件类型——主路径只认 `HookRegistry`，不认任何 `XxxHook`。
- ❌ 插件直接改主路径状态（绕过挂载点）。插件只能读 `HookCtx` / `AccessCtx`、调暴露的接口。

**落地检查**：新功能 PR 必须回答——"这功能能做成插件挂载吗？为什么写进主路径？" 答不上来就走插件路径。详见 CONTRIBUTING.md（仓库根） 与 [AUDIT-SOP §8 PR 自检](AUDIT-SOP.md)。

---

## 分层 + 横切面架构

```
┌─────────────────────────────────────────────────────────────┐
│  L5  Protocol Abstraction — /mcp / /dsqp / /sql 统一抽象为 DsqpRequest │
│       — ★ 序列化边界：协议 JSON ⇄ 二进制内部表示                │
│       — 入口选择：AI 原生(/mcp) / 传统 C-S(/dsqp,/sql) / 线协议(/resp,/pgwire,/mywire)      │
├─────────────────────────────────────────────────────────────┤
│  L4  Features       — Agent Memory / CRDT / Saga / Pipeline │
├─────────────────────────────────────────────────────────────┤
│  L3  Search Engine  — BM25 + HNSW + RRF 混合                │
├─────────────────────────────────────────────────────────────┤
│  L2  Index Layer    — Bloom / Zone Map / B-Tree              │
├─────────────────────────────────────────────────────────────┤
│  L1  Storage Engine — PaxBackend (PAX 列存)                  │
│       — 写入 = 数据处理：少量行缓冲 / 多量列块，统一抽象        │
│       └ L0 热区: bitcask 行缓冲 (写快, 旋成列)               │
├─────────────────────────────────────────────────────────────┤
│  L0  Hook System — 统一横切面                                 │
│       — 14 个钩子挂载点（写路径 11 含 before_gate_many + 读路径 3），默认全 noop │
│       — 审计/热区/加密/监控 均横向插入，不打断主流程          │
└─────────────────────────────────────────────────────────────┘
```

### 物理 crate 布局（Plan34 workspace 拆分，2026-08）

逻辑分层之上还有物理包边界——31 个成员 crate + 根包 `pks-db`（facade，保号：bins/benches/examples/跨域集成 tests 全留根，`pub use pks_x as x` 重导出使下游零感知；plan34 拆分时点为 27，其后 +`pks-loom-models`（2026-09-05，并发测试建模）/ +`pks-resp`（2026-09-20，RESP 第四协议面 plan43）/ +`pks-deterministic-sim`（2026-09-28，确定性模拟）/ +`pks-mywire`（2026-10-06，MySQL 线第五协议面））。速查（完整依赖图见 [plan34-workspace-crate-split.md](plans/plan34-workspace-crate-split.md)）：

| 层 | crate |
|:--|:--|
| L0 契约 | `pks-common`（error/entity/codec/线上类型）· `pks-obs` · `pks-hooks` · `pks-plugin-core` |
| L1 独立引擎 | `pks-crypto` · `pks-gpu` · `pks-bitcask`（L0 行缓冲）· `pks-fulltext` |
| L2 存储/协议 | `pks-storage`（PAX 核心）· `pks-protocol`（DSQP 运行件）· feature crate×7（`pks-vector`/`pks-graph`/`pks-spatial`/`pks-learned-index`/`pks-approx`/`pks-matview`/`pks-ai`，feature 1:1 = optional dep） |
| L3 执行 | `pks-distributed` · `pks-executor` · `pks-auth` |
| L4/L5 组装+出口 | `pks-engine`（装配+具体 hooks 插件）· `pks-config` · `pks-sql-compat` · `pks-datafusion` · `pks-mcp` · `pks-pgwire` · `pks-resp`（RESP 第四协议面） |

root `src/` 各域目录（storage/executor/crypto/…）现在是**薄转发层**（`pub use pks_x::…`），既有 `crate::x::y` 内部路径全库零改动。

### L1 — Storage Engine（存储引擎）

**真正的引擎是 PaxBackend（PAX 列存）**，不是 Bitcask。Bitcask 只是 PaxBackend 的 **L0 热区行缓冲**——一个常被误读为"独立 KV 引擎"的组件，实际是引擎内部的写入入口。

**两层分工**（源码 [`pax_backend/mod.rs:168`](../crates/pks-storage/src/pax_backend/mod.rs)）：
- **L0 热区 = Bitcask**：写入先落 bitcask region，**追加写快、立即可读**（durability + 热区可见同时达成）。`BitcaskBackend` 自身 `Sync`，直接持有不加外层 Mutex（否则会序列化所有写、摧毁多核扩展性）。
- **冷区 = PAX 列存**：后台观察 sealed region 热度，**冷区异步旋转成 PaxBlock**（`rotate_hot_to_cold`：行缓冲 → 一次性转置成列块 × N，~20µs，然后丢弃原行）。读时优先查 bitcask，miss 再走 pax 列存、只读目标列 + zone_map 跳过不匹配块（延迟物化）。
- **热区 ↔ 冷区双向**：写满/不再读 → 降级冷区；被读一次产生引用 → 升迁回热区（详见数据流图「热区↔冷区双向」）。

**WAL 在分布式入口，引擎层没有 WAL**。引擎层曾有过 `pax_wal` 模块，已删除（重复——入口 `GroupCommitWal` 已攒批，引擎层 WAL 是冗余）。现在 WAL 唯一在入口：分布式入口 `GroupCommitWal`（默认 1ms 攒批窗口，可配 max_batch_wait）；单节点入口的 bitcask region **本身就是 WAL**（log-structured，`regions.append` 写数据文件先于 `index.replace` 更新内存，append-before-index 即原子性）。这就是"单节点 = 分布式特例"：同一套骨架，单节点只是不做 Raft 复制。

**自研改进**：
- **真正的 Group Commit**：入口 `GroupCommitWal` 攒批（区别于 emdb 的 Group 退化为 OnEachFlush）
- **Region-ready 分区架构**：bitcask region 分片，支持水平扩展
- **ArcSwap 无锁 mmap 读取**：bitcask 热区读不阻塞写
- **PaxBlock 零拷贝**：冷区列块内存布局 = 磁盘布局 = 传输布局（无 Serialize，只在请求边界序列化）

**模块结构**：
- PaxBackend 引擎：[`pax_backend/`](../crates/pks-storage/src/pax_backend/) — `mod.rs`（引擎主体）/ `backend_impl/`（insert/update/delete）/ `pax_blocks/`（列块，旋转生成）/ `hot_region/`（热区 ref+TTL+EWMA）/ `wal_codec/`（WAL entry 编解码，替代已删 pax_wal）。注：这五个原先都是单文件，已随体量增长拆为同名目录（2026-10 核验）。
- L0 热区缓冲：[`bitcask/engine/`](../crates/pks-bitcask/src/bitcask/engine/) — `mod.rs` / `insert/`（single/many 已拆目录）/ `get.rs` / `scan.rs` / `direct_scan.rs` / `namespace_mgmt.rs`
- 冷区后端可插拔：[`pax_backend/`](../crates/pks-storage/src/pax_backend/) 的 `BlockPersistence`（LocalFile 默认 / object-store / RPC 存算分离）

**不选什么**：B-Tree 原地更新（写放大严重）、LSM-Tree（compaction 开销大）、独立 KV 引擎当存储层（bitcask 做行写入口够用，但查询要列存——故 PAX）。

## 请求数据流与三日志体系

> **这条线必须先理顺**——历史上绝大多数"数据安全/崩溃丢数据"的审核反复绕回的根因，
> 都是把三条**完全不同**的日志线搅在一起讨论。审核任何数据安全问题时，**第一步必须先
> 分清讨论的是访问记录、WAL、还是审计日志**（详见 [AUDIT-SOP](AUDIT-SOP.md)「三日志铁律」）。

### 完整数据流

> **二进制管道原则**：只有入口（① 客户端请求）和出口（返回客户端）是序列化边界（JSON/DSQP/SQL ⇄ 二进制；可选 Arrow IPC：请求侧 `data_arrow` 字段承载 Arrow IPC base64，出口 `response_format=arrow` 响应 `data_arrow` 字段）。在入口和出口之间的所有操作——WAL、bitcask、PaxBlock、磁盘写入——全部是二进制数据。因此处理函数可以插入到管道的**任意位置**，不关心序列化边界。
>
> **写路径**：REQ → ACCESS → GATE → WAL →（批量快路径 / 并发攒批）→ 节点组装 → 列写/行写 → COLD → ANODE → RSP
>
> **读路径**：REQ → ACCESS → GATE →（热区命中 / 冷区穿透）→ RSP
>
> **Arrow 载荷现状（v1.6，feature `payload_formats` 默认关）**：出入口各有一条可选 Arrow 通道——请求侧 `bulk_insert` 可用 `data_arrow` 字段承载 Arrow IPC stream 的 base64（内部 CTAS 直灌已走此通道，2026-09-15 起替代 NDJSON 中转，四层往返已消除）；响应侧 Select/Aggregate 可协商 `response_format=arrow`，成功响应由 `data_arrow` 承载。协议规范见 [`dsqp.md` 载荷格式协商](dsqp.md)；未编译该 feature 时按非法值拒绝（fail-closed）。
>
> 下面 mermaid 图以**写路径**为主，读路径是简化版（跳过 WAL/攒批/节点组装/冷区写入）。

一个写请求从客户端到落盘，经过 ①~⑤。**关键：WAL 在 ④ 就分流——批量 vs 并发**。批量（数量已知，一次 N 行）**根本不进攒批窗口**：直接组装、组装好就写（本就齐了，等窗口纯属拖时间）。并发（N 个单写撞进 1ms（默认，可配 max_batch_wait）group commit 窗口）才进 ⑤ 攒批，并在**窗口等待的空闲里异步提前拼列**（提前组装 / speculative column build）。窗口关闭（`on_batch`）时手里已有两份：行数组 + 投机拼好的列；达到列写阈值就直接用这列（命中，白捡），未达阈值就用行写同时丢掉投机列（未中，但那是死时间里做的，不亏）。**当前代码状态（2026-09-19 更新）**：投机列拼装**已实现**——形态为存储层旁路（`SpeculativeColumns`，喂-拼-取-弃）：insert/replace 单行写入时喂入 staging，攒满 chunk 由 rayon 异步预拼 PaxBlock；`rotate_hot_to_cold` 时 key 集合与热区一致才消费（跳过 V2/V3 解码+rebuild），否则丢弃回退原路径。落位存储层而非 WAL 窗口的原因：after_wal 钩子仅单节点分布式路径携带行数据（`HookCtx::from_entry` values=None），存储层入口覆盖全部部署形态。批量快路径（直接组装写）不变。钩子的输出 = 节点边界：节点接到的**永远是批量**（数量多少而已），节点内不再攒、不再等窗口，直接判断行写还是列写。全链路有插桩钩子（虚框），用于调试和性能排查：

```mermaid
flowchart TD
    REQ["① 客户端请求<br/>★序列化边界：JSON/DSQP/SQL ⇄ 二进制<br/>并发(一个个来 N 次) / 批量(一次 N 行)"]
    ACCESS["② 访问记录 AuditLogManager<br/>★凡到即记(含认证失败/权限拒绝)"]
    GATE{"③ SM9 认证 + 权限闸门<br/>没过直接拒<br/>钩子: before_gate(可短路)"}
    WAL["④ WAL 写日志 — 原子落盘(崩溃不丢)<br/>= 权限的写记录<br/>★此处分流: 批量 or 并发<br/>★二进制域：无序列化<br/>钩子: after_wal"]
    DECB{"批量?<br/>(数量已知)"}
    FAST["批量快路径<br/>直接组装, 组装好就写<br/>★不经攒批窗口(本就齐了, 等什么)"]
    WIN["⑤ 并发攒批窗口（默认 1ms，可配 max_batch_wait）<br/>逐条来 → 行数组<br/>★异步投机拼列（已实现：存储层 SpeculativeColumns 旁路，rotate 消费）<br/>钩子: before_batch / on_batch / after_batch<br/>多节点 on_batch 发 Raft flow, 单节点跳过"]
    HOT["热区注册 — after_wal 钩子(和WAL同级)<br/>★写入瞬间注册, 读路径直接命中不穿透<br/>★二进制域：无序列化<br/>淘汰: TTL + 引用计数 (EWMA 热度预测)"]
    ACAP["审计取值 — after_wal 钩子(同步)<br/>★二进制域：无序列化<br/>★此刻数据未覆盖, 读Old+组New<br/>组装好的记录扔异步队列"]

    subgraph NODE["节点内 (接到的永远是批量,直接处理无需等待)"]
        direction TB
        BNODE["── before_node ──<br/>★二进制域：无序列化<br/>Leader+Follower都触发(观测/计时起点)"]
        DEC{"这批达到列写阈值?"}
        COL["达到 → 列写 PAX<br/>★二进制域：无序列化<br/>(批量=直接组装 / 并发=投机命中白捡: SpeculativeColumns)"]
        ROW["未达 → 行写旋转<br/>★二进制域：无序列化<br/>并发投机未中(死时间里白做不亏)<br/>(行缓冲→转置成列)"]
        COLD["冷区 — 可插拔, 异步写<br/>★二进制域：无序列化<br/>本地盘 / 远程机器 / 对象存储"]
        AUDIT["审计落盘 — 冷区层异步(WORM)<br/>★二进制域：无序列化<br/>★不阻塞主路径 + SM3 哈希链防篡改<br/>★retention_days>0 启动 GC 线程（超期先归档 WORM 再删）"]
        CDC["CDC 事件捕获 — after_wal 钩子<br/>★二进制域：无序列化<br/>(CdcHook 复用 capture_old_new)"]
        OBSERVER["ObserverSystem 分发<br/>★二进制域：无序列化<br/>(watch/subscribe 消费事件)"]
        ANODE["── after_node ──<br/>★二进制域：无序列化<br/>Leader+Follower都触发(观测/计时终点)"]
        RSP["⑧ 返回匹配数据<br/>★序列化边界：二进制 ⇄ JSON/DSQP（可选 Arrow IPC）"]
    end

    REQ --> ACCESS --> GATE
    GATE -- "权限通过" --> WAL
    WAL --> DECB
    WAL -->|"after_wal"| HOT
    WAL -->|"after_wal"| ACAP
    WAL -->|"after_wal"| CDC
    DECB -- "批量(数量已知)" --> FAST
    DECB -- "并发(逐条来)" --> WIN
    FAST --> BNODE
    WIN --> BNODE
    BNODE --> DEC
    DEC -- "达到阈值" --> COL
    DEC -- "未达阈值" --> ROW
    COL --> COLD
    ROW --> COLD
    ACAP -. "异步扔队列" .-> AUDIT
    CDC -. "dispatch_local" .-> OBSERVER
    COLD --> ANODE
    ANODE --> RSP
    HOT -- "TTL到 + 无访问 → 降级" --> COLD
    COLD -- "被读→产生引用→升迁热区" --> HOT
    COLD -. "写失败 → WAL 回放补上" .-> WAL

    classDef reqNode fill:#f1f5f9,stroke:#64748b,stroke-width:1.5px,color:#0f172a
    classDef accessNode fill:#dbeafe,stroke:#1d4ed8,stroke-width:2.5px,color:#1e3a8a
    classDef gateNode fill:#fee2e2,stroke:#b91c1c,stroke-width:2.5px,color:#7f1d1d
    classDef walNode fill:#fecaca,stroke:#b91c1c,stroke-width:3px,color:#7f1d1d
    classDef hookNode fill:#fef9c3,stroke:#ca8a04,stroke-width:2.5px,color:#713f12
    classDef auditNode fill:#ede9fe,stroke:#7c3aed,stroke-width:1.5px,color:#4c1d95
    classDef obsNode fill:#fffbeb,stroke:#d97706,stroke-width:2px,stroke-dasharray:5 3,color:#78350f
    classDef decNode fill:#fef9c3,stroke:#ca8a04,stroke-width:1.5px,color:#713f12
    classDef fastNode fill:#dcfce7,stroke:#16a34a,stroke-width:2.5px,color:#14532d
    classDef colNode fill:#dcfce7,stroke:#16a34a,stroke-width:1.5px,color:#14532d
    classDef rowNode fill:#fef3c7,stroke:#d97706,stroke-width:1.5px,color:#78350f
    classDef hotNode fill:#bbf7d0,stroke:#15803d,stroke-width:1.5px,color:#14532d
    classDef acapNode fill:#ede9fe,stroke:#7c3aed,stroke-width:1.5px,color:#4c1d95
    classDef coldNode fill:#ddd6fe,stroke:#6d28d9,stroke-width:1.5px,color:#4c1d95
    classDef serBoundary fill:#dbeafe,stroke:#1d4ed8,stroke-width:2.5px,color:#1e3a8a
    class REQ,RSP serBoundary
    class ACCESS accessNode
    class GATE gateNode
    class WAL walNode
    class DECB decNode
    class FAST fastNode
    class WIN hookNode
    class AUDIT auditNode
    class BNODE,ANODE obsNode
    class DEC decNode
    class COL colNode
    class ROW rowNode
    class HOT hotNode
    class ACAP acapNode
    class CDC acapNode
    class OBSERVER obsNode
    class COLD coldNode
```

### 分布式并发写路径

> 单节点模式跳过 Raft flow；分布式模式通过 `WalReplicationHook::on_batch_flushed` 触发多节点复制。
> 并发特性体现在：多个客户端同时写 → Leader 本地 WAL 攒批 → Raft flow 并发复制给所有 Follower。

```mermaid
flowchart LR
    subgraph 单节点["单节点模式 (跳过 Raft flow)"]
        direction LR
        S1["① 请求<br/>★序列化边界"] --> S2["④ WAL 攒批<br/>★二进制域"] --> S3["⑥ 节点处理<br/>列写/行写"] --> S4["⑦ 冷区持久化"] --> S5["⑧ 返回<br/>★序列化边界"]
    end

    subgraph 分布式["分布式并发写路径 (Multi-Raft)"]
        direction TB
        D1["④ WAL 攒批<br/>★二进制域"] --> D2["on_batch 钩子<br/>★并发攒批窗口（默认 1ms）"]
        D2 --> D3["Raft flow<br/>ParallelRaft Phase 2<br/>本地fsync ∥ 网络复制"]
        D3 --> D4["apply 本地状态机"]
        D3 -->|"并发 AppendEntries"| D5["Follower 1<br/>本地 WAL + apply"]
        D3 -->|"并发 AppendEntries"| D6["Follower 2<br/>本地 WAL + apply"]
    end

    classDef serBoundary fill:#dbeafe,stroke:#1d4ed8,stroke-width:2.5px,color:#1e3a8a
    classDef binNode fill:#dcfce7,stroke:#16a34a,stroke-width:2px,color:#14532d
    classDef hookNode fill:#fef9c3,stroke:#ca8a04,stroke-width:2px,color:#713f12
    classDef raftNode fill:#fef9c3,stroke:#ca8a04,stroke-width:2px,stroke-dasharray:5 3,color:#78350f
    class S1,S5 serBoundary
    class S2,S3,S4,D1,D4,D5,D6 binNode
    class D2 hookNode
    class D3 raftNode
```

**关键并发点**（对应代码）：
- `replicate_batch()`（`replication/replicate/batch.rs`）：ParallelRaft Phase 2，本地 fsync 与网络复制并行执行，总延迟 = `max(T_fsync, T_rtt)`
- `replicate_to_followers()`（`replication/replicate/peers.rs`）：每个 Follower 一个线程并发发送 AppendEntries
- `RaftReplicationHook::on_batch_flushed`（`wal_hook.rs`）：Multi-Raft 按 shard 分组，不同 shard 走不同 Raft 日志，完全独立并发
- `GroupCommitWal`（`group_commit.rs`）：多个客户端并发写入，在同一个 1ms（默认，可配 max_batch_wait；预设 high_throughput=2ms / embedded_emmc=100ms）窗口内被合并为一次 fsync

**为什么攒批是钩子、且在节点外**：WAL 的 after 钩子（现源码名 `on_batch_flushed`，[`wal_hook.rs`](../crates/pks-distributed/src/wal_hook.rs)；统一钩子 trait 后叫 `on_batch`）在 WAL flush 后触发，接收的是已攒成批的 `&[WalEntry]`，做的就是"攒批 + Raft flow 复制"。把攒批抽象成这个钩子，意味着**节点接到的永远是批量**——节点设计因此简化：只管处理批量（判行写/列写），不再自己收集、不再等窗口。**批量根本不触发这个钩子**（数量已知，直接组装写，不经窗口）；只有并发走 ⑤。多节点的 Raft flow 也是钩子的一部分（攒成批后一次性复制，比逐条复制高效）；单节点这个 flow 被跳过，只攒批——这就是"单节点=分布式特例"：同一套骨架，单节点只是少了 flow 复制。

**批量直接写、并发提前组装（投机列拼装）**：WAL 在 ④ 就知道这批是**批量**还是**并发**——这是后续路径的分水岭，画成和"判列写阈值"一样的判断框（`批量?`）。

- **批量（数量已知，一次 N 行）→ 快路径，根本不进攒批窗口**。数量一开始就知道，没有窗口要等、没有要攒的——经窗口纯属拖时间。闸门一过，直接判阈值、组装、写。
- **并发（N 个单写撞进 1ms（默认，可配 max_batch_wait；预设 high_throughput=2ms / embedded_emmc=100ms）窗口）→ 进窗口，且在等待的空闲里异步提前拼列（提前组装 / speculative column build）**。每来一条同时做两件事：累进行数组 + 异步拼进列格式。窗口关闭（`on_batch`）时手里已有**两份**：行数组（确定的）+ 投机拼好的列（可能有用可能没用）。然后判阈值——
  - **达到列写阈值** → 投机命中，列直接用，拼装成本白捡。
  - **未达阈值** → 投机未中，用行写旋转，同时丢掉投机列。

> **实现注记（2026-09-19）**：投机列拼装已落地为存储层旁路形态（`pax_backend/speculative_columns.rs`，SpeculativeColumns 喂-拼-取-弃）：拼列时机从"WAL 窗口 idle"移至"写入即喂 + rayon 异步拼"，消费时机从"窗口关闭判阈值"移至"rotate_hot_to_cold 集合校验"。语义等价（命中白捡/未中不亏），落位差异的原因见上文"当前代码状态"。**⚠️ 2026-10-22 复核**：`sort_cold_flush_by_pk` 默认开后，rotate 对投机列 take 即丢弃（保持排序布局），默认配置下消费路径不命中。

为什么这是净赚：拼列的活塞进**本来就在死等的 group commit 窗口**里，不是额外开销。命中=白赚一段拼装时间；未中=窗口本就是死的，丢掉的是死时间里的产物，不拖慢主路径。经典的 speculative execution。**批量不投机**——数量一开始就知道，拼完窗口多半还没关，投机的期望收益低。

**全链路插桩钩子（用于调试和性能排查）**：每个环节都 `before_x`/`after_x` 成对，默认全 noop，可随时加探针——

- ② 访问记录：`on_access`（认证之前，凡到即记；attempt/auth_failed/rate_limited/denied/success 各阶段重复触发，**不是 before/after 观测点，是事件钩子**）
- ③ 闸门：`before_gate`（可短路，拒绝就不进 WAL）/ `after_gate`
- ④ WAL：`before_wal` / `after_wal`（热区注册、审计取值挂这）
- ⑤ 攒批：`before_batch` / `on_batch`（攒批执行，多节点发 Raft flow，可失败返回 `Result`，**不是观测点故不成对**）/ `after_batch`
- 节点：`before_node` / `after_node`，**Leader 和每个 Follower 都触发**（所以"好多节点"都有观测点），打点计时、记录每批耗时

图中虚框 `before_node` / `after_node` 是节点前/后的观测点。要测"闸门到节点总延迟"就 `before_gate` + `after_node`，不用改 trait。命名一律 `before_x`/`after_x`（动词在前），禁 `x_before`/`x_after`——IDE 里输入 `before_`/`after_` 即列出全部前后置钩子。详见下节「钩子体系」。

**统一 Hook trait 已落地（旧 trait 已全删）**：`crates/pks-hooks/src/lib.rs`（root `src/hooks/mod.rs` 转发）定义统一 `PksHook` trait（**14 挂载点**（写 11+读 3）：`on_access`(②) + before_gate/before_gate_many（批量闸门变体，Authz/Rls/OwnershipGate 实现并被 `native_impl.rs` 批量入口调用）/after_gate/before_wal/after_wal/before_batch/on_batch/after_batch/before_node/after_node + 读路径 on_query/before_scan/on_result（plan40 P0），默认全 noop）+ `HookCtx`/`AccessCtx` + `HookRegistry`。`crates/pks-engine/src/hooks/adapters/`（按插件分文件）把横切能力直接实现为 `PksHook`（engine 侧 **16 个适配器**：Authz/Freshness/IntentDefense/AuditLeader/AuditNode/AuditValueHook/RaftFlow + AccessLogHook(on_access 访问记录)、HotRegionHook(after_wal 热区注册)、CdcHook(after_wal CDC 事件捕获)、JwtAuthHook(on_access)、RlsHook+OwnershipGateHook(before_gate 写路径 RLS)、AlertWebhookHook(on_access)、QueryAuditHook/MaskingHook(读路径 on_query/on_result)；另有两个 engine 外适配器：`pks-executor` ColumnSecurityHook(on_result 列级安全)、`pks-distributed` ReconciliationHook(after_batch 对账探测)——**全仓合计 18 个**；全量清册 `grep -rn "impl PksHook for" crates/ --include="*.rs" | grep -v test`），逻辑内联不再委托旧 impl。`HookRegistry` 存入 `PksDb.hook_registry`（入口层共享），HTTP/mcp 层和分布式层共同触发。详见 [`docs/deep-dive/hook-system-design.md`]。旧 4 trait（`LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/`ApplyBeforeHook`/`ApplyAfterHook` + `HookManager`）已删；仅留 `WriteLogger`（审计 logger trait，被审计适配器持有）+ `WalReplicationHook`（Raft 复制核心，被 `RaftFlowHook` 包装）。

**挂载点接入状态（写路径 10/11 已接入主路径）**：on_access（sm9_auth_middleware 5处）/ before_gate·before_gate_many·after_gate（remote_backend 闸门短路——单条走 `leader_dml` 入口 `run_before_gate`，批量走 `native_impl` 入口 `run_before_gate_many`，Authz/Rls/OwnershipGate 三适配器双实现）+ 单/多节点后置 / before_wal·after_wal（shared_wal WAL 写前后；remote_backend 单节点路径仅接 after_wal）/ before_batch·after_batch（shared_wal 攒批前后）/ before_node·after_node（state_machine apply 前后）。**唯一例外 `on_batch`（Raft flow）仍走 `WalReplicationHook::on_batch_flushed`**——这是有意的：Raft 复制是关键路径，不冒风险接管，`RaftFlowHook` 适配器预留给后续全量迁移。

**热区注册提到 WAL 同级（性能关键，已落地）**：热区注册做成 `after_wal` 钩子，和 WAL/攒批钩子在同一层（④~⑤），**写入瞬间就注册进热区**。读路径直接命中热区内存，不用往下穿透到 PaxBackend 引擎层。~~当前实现里热区注册在 PaxBackend 深处，读要穿透好几层~~（**该上提已完成**：`HotRegionHook`（after_wal）在单节点与分布式路径统一注册——`remote_backend/routing/leader.rs` 单节点 after_wal 注释明言"以前埋在 PaxBackend 深处、漏单节点路径"；引擎内部 `hot_region.register` 调用**保留为幂等双保险**（`backend_impl/write.rs` 4 处 + `backend_impl/read.rs` 2 处 + `backend_impl/admin.rs` 1 处读取提热，共 7 处，2026-10-22 复核；注意 admin 那处属读路径提热而非写）。这也统一了热区和 WAL 的生命周期：WAL 落盘的瞬间热区就生效，两者不再错位。

**热区↔冷区双向（升迁 + 降级）**：热区不是只进不出的单向漏斗，它和冷区是一对对称的缓存层级——
- **降级（HOT → COLD）**：TTL 到 + 无访问 → 淘汰到冷区。写得多、不再读的数据下沉。
- **升迁（COLD → HOT）**：冷区被**读一次**就产生引用（ref）→ 立即搬进热区内存。因为已经有引用、不搬白不搬，下次读直接命中热区不必再穿透到冷区。读路径填缓存，和写路径注册热区（`after_wal`）共同维持热区的"常驻可用"。

这一升一降是标准缓存的 promotion/demotion。没有升迁，冷区数据读完就丢、下次还得穿透；有了升迁，热区自我维持热度，读路径越走越快。

**审计日志：同步取值（after_wal 钩子）+ 异步落盘（冷区层）**：审计要记 Old/New Value，但"读旧值"必须在数据被覆盖**之前**完成——这是同步的，否则旧值没了。所以审计拆成两步，都用钩子实现：
- **同步取值（`after_wal` 钩子）**：WAL 刚写完、数据**还没被 apply 覆盖**的瞬间，钩子读 Old Value（现成的 `get` 机制）+ 组装 New Value → 成审计记录。这个时机天然正确（旧值一定在原位），解决了"begin_ts 时刻旧值 ≠ 实际被覆盖值"的并发难题。
- **异步落盘（冷区层 WORM）**：组装好的记录扔进异步队列，冷区层 WORM 落盘 + SM3 哈希链。主路径不等，不影响写性能。

**审计取值 → 审计落盘的数据传递**：`after_wal` 钩子同步组装出的审计记录包含 `(Old Value, New Value, affected_rows, actual_condition, operator, prev_hash)`，作为二进制审计条目写入异步队列。冷区层 WORM 只负责持久化这条二进制记录，不再回读主数据。这保证了审计数据的**不可抵赖性**：主路径覆盖后，审计记录已独立存在。

关键：**坑都被钩子挂载点化解了**——insert 无旧值记 NULL；时机问题 = after_wal 的位置（WAL 已记、数据未覆盖）；加密明文/密文 = 钩子内部决策（不污染主路径）。这正是"抽成 trait、用钩子实现"的价值：关注点局部化，主路径只管触发钩子。

### 三条日志线（必须分清）

| 线 | 是什么 | 记什么 | 边界 | 失败请求记吗 | 当前代码状态 | 用途 |
|:---|:---|:---|:---|:---|:---|:---|
| **访问记录** | 已实现（`record_access()`，commit bae51f79 P0-1） | 谁/何时/调了什么/耗时/成功否 | ②（凡到即记，认证之前） | **应记**（含认证失败/权限拒绝），API Key 路径✓；SM9 路径成功分支记，认证失败/限流分支补记 | **已实现**。`record_access()` 在 `sm9_auth_middleware.rs` + `http.rs` 调用 | 运维排查 + 合规追溯 |
| **WAL（写日志）** | 入口 GroupCommitWal（分布式）/ 单节点 bitcask region（append-before-index） | 原子化的写动作 | ④（认证后、分流前；写被接受才进） | **不记**（没进 = 没被授权） | 已实现 | 崩溃恢复 redo，原子性承诺 |
| **审计日志** | `AuditLogManager::audit` + 钩子 | Old/New Value + 影响行 + 操作人 | ④b（数据实际变更） | 只记真正改了值的 | **已实现**：双线互补——① `dispatch_post/side_effects.rs:78` 请求层全操作审计（含 Backup/Restore/Saga 等非存储操作，principal 取意图闸门当前主体）；② `AuditValueHook`(after_wal) 数据变更层审计（Follower 重放必备，principal=实际操作人）。两线均走 `AuditLogManager` 同一 sink，SM3 哈希链 | 等保/合规，WORM，SM3 链 |

**当前三条日志线的真实状态**：

| 线 | 触发时机 | 实现状态 | 说明 |
|:---|:---|:---|:---|
| **访问记录（②）** | 认证之前 | **已实现（钩子化）**。SM9 路径经 `run_on_access`（`sm9_auth_middleware.rs`，5 阶段 attempt→auth_failed/rate_limited/success）；API Key 路径 `record_access_log`（`http/router.rs`） | 合规审计"谁尝试访问什么"可追溯 |
| **WAL（④）** | 认证后、攒批分流前 | **已实现** | bitcask append-before-index（单节点）/ GroupCommitWal（分布式） |
| **审计日志（④b）** | 数据实际变更时 | **已实现（双线互补）** | ① `dispatch_post/side_effects.rs:78` 请求层全操作审计（含 Backup/Restore/Saga 等非存储操作，principal 取意图闸门当前主体）；② `AuditValueHook`(after_wal) 数据变更层审计（Follower 重放必备，principal=实际操作人）。两线均走 `AuditLogManager` 同一 sink，`flush_batch` 链式 SM3 哈希链 + `verify_audit_chain` |

**关键区分（每条都踩过坑）**：

1. **访问记录 ≠ WAL**：访问记录（②）挂在认证**之前**——凡到达的请求都记，包括认证失败、权限被拒的；WAL（④）紧挂在认证（③）**之后**、攒批分流**之前**——只记被系统接受的写。访问记录已实现（`on_access` 钩子 + `AccessLogHook`，SM9 路径经 `run_on_access` 5 阶段全覆盖、API Key 路径直接调 `record_access`）。

2. **WAL ≠ 审计日志**：WAL 记的是"写动作"（redo 用，崩溃重放），**不含 Old Value**（WAL 写之前旧值还在原位，不需要记）。审计日志记的是"值变更"（Old→New），是合规证据。两者挂在同一层（④）但是**两个模块**（WAL ④ / 审计 ④b），不能合并。

3. **WAL 是"权限的写记录"，且在攒批分流之前**：进入 WAL = 这个写被系统接受并承诺持久化。被拒绝的请求（权限不过、新鲜度过期）根本到不了 WAL——它们只在访问记录里留一条"被拒"。**攒批（1ms 默认窗口，可配 max_batch_wait）和阈值分流（列写/行写）发生在 WAL 之后**，是落冷区的性能优化，不影响原子性（已经进了 WAL，崩溃不丢）；不要把攒批塞到 WAL 前，那会让多个并发写在落盘前无保护地等窗口。

4. **单节点 = 分布式特例**：单节点也走 WAL 路径（bitcask data file 即 WAL，log-structured，`regions.append` 写数据文件先于 `index.replace` 更新内存），只是不做 Raft 复制。原子性保证来自 append-before-index，不依赖多节点。

### 审计日志的合规红线

审计日志（信创/等保要求）与访问记录/WAL 完全不同，必须满足：

- **WORM（Write Once Read Many）**：只写不删，运行时无 DELETE/TRUNCATE 命令（连 super_admin 都不能删）
- **防篡改**：SM3 哈希链（每条含前一条 hash），断裂即告警
- **记值变更**：Old Value + New Value + 影响行数 + 实际条件 + 操作人
- **生命周期**：`pks.toml` 配置 `audit.retention_days>0` 启动后台 GC 线程（超期记录先归档到 WORM 文件保留完整 SM3 链，再 FIFO 驱逐）；`AuditConfig.retention_days` 字段存在（默认 0 禁用）；`start_retention_gc`（`audit_log/manager_gc.rs`）实现完整

> 这是 Plan 23 S23.5 的范围（数据审计层），与当前 SM9 认证接线是独立的规划项。

## 分布式并发架构

> PKS-DB 分布式能力基于 Multi-Raft 构建，每个 Shard 是一个独立的 Raft 组。
> 单节点模式（嵌入式 / 传统数据库）跳过 Raft 复制，走同一套骨架；
> 分布式数据库模式启用 Multi-Raft；原生 AI 数据库模式可单节点可分布式。

### 五种形态与路径选择

| 部署形态 | 节点模型 | Raft | 入口协议 | 典型场景 |
|:---|:---|:---|:---|:---|
| **嵌入式数据库** | 单节点（进程内） | 跳过 | MCP stdio / DSQP | 宿主应用直接链接，零部署 |
| **传统数据库（C/S）** | 单节点（客户端/服务器） | 跳过 | HTTP DSQP / SQL | 网络访问，兼容 SQL 入口 |
| **分布式数据库** | 多节点 Multi-Raft | 启用 | HTTP DSQP / SQL | 水平扩展，RPC 节点间复制 |
| **原生 AI 数据库** | 单节点或分布式 | 可选 | MCP stdio / DSQP | AI Agent 原生，混合检索 |
| **云原生数据库** | 存算分离 + 无状态计算节点 | 启用（存储节点侧） | HTTP DSQP / SQL | 对象存储冷层 + K8s 弹性伸缩 |

> **形态递进关系**：嵌入式 → 传统 C/S → 分布式 → AI 原生 / 云原生。前四种共享同一存储节点（状态本地），
> 云原生形态把存储层下沉到对象存储（S3/OSS），计算节点无状态可秒级扩缩容。五种形态不是互斥的——
> AI 原生可叠加在分布式之上，云原生可叠加在分布式之上。

### 核心模块（`crates/pks-distributed`）

| 模块 | 文件 | 职责 | 代码锚点 |
|:---|:---|:---|:---|
| `ShardRouter` | `shard_router.rs` | 按 table+key 路由到目标 Shard Leader | `ShardRouter::route()`（`shard_router/router.rs:96`） |
| `ReplicationCoordinator` | `replication/replicate/`（`batch.rs` / `peers.rs`） | Raft 复制协调（日志分配 / AppendEntries / commitIndex 推进） | `replicate_batch()` |
| `SharedWal` trait | `shared_wal/` | WAL 接口抽象（Phase 1/2 Local / Phase 3 Palf 共享日志） | `SharedWal` trait L33 |
| `RaftLogStore` | `raft_log/` | Raft 日志持久化（`raft_log.dat` + `raft_state.dat` + 后台 fsync 线程） | `RaftLogStore` L1+ |
| `RaftStateMachine` | `state_machine/` | Apply 已提交日志到状态机（`apply` / `create_snapshot` / `restore_snapshot`） | `RaftStateMachine` trait L27 |
| `ParallelApplier` | `state_machine/parallel_applier.rs` | 乱序 Apply 缓冲 + drain，保证按 index 顺序提交 | `ParallelApplier` L1+ |
| `TwoPhaseCoordinator` | `two_phase/coordinator/` | 跨分片两阶段提交（Prepare / Commit / Abort + always-abort 恢复策略） | `TwoPhaseCoordinator` |
| `FollowerReadDecider` | `leader_lease.rs` | Follower 读决策（Lease Read / Read Index / RedirectToLeader） | `ReadMode` enum L31 |
| `RemoteShardBackend` | `remote_backend/mod.rs` | 分布式透明化 StorageBackend（DML 按 shard 路由 / DDL 走 Raft 日志） | `RemoteShardBackend` |
| `DistributedCdcManager` | `cdc.rs` | 变更数据捕获（ObserverSystem → CdcChangeSet → 跨节点事件流） | `CdcChangeSet` L1+ |
| `ShardManager` | `shard_split/manager.rs` | 分片分裂 / 合并 / 再平衡（先快照后迁移） | `ShardManager::plan_split` |

### 单节点 vs 分布式路径

```
单节点 (skip Raft):
  REQ → WAL → apply 本地状态机 → commit → RSP

分布式 (Multi-Raft):
  REQ → Leader WAL → persist_entries(fsync ∥ replicate) → majority ACK →
  apply 本地状态机 → commitIndex 推进 → Followers 异步 apply → RSP
```

**关键并发点**（对应代码）：
- `replicate_batch()`（`replication/replicate/batch.rs`）：ParallelRaft Phase 2，本地 fsync 与网络复制并行执行，总延迟 = `max(T_fsync, T_rtt)`
- `replicate_to_followers()`（`replication/replicate/peers.rs`）：每个 Follower 一个线程并发发送 AppendEntries
- `RaftReplicationHook::on_batch_flushed`（`wal_hook.rs`）：Multi-Raft 按 shard 分组，不同 shard 走不同 Raft 日志，完全独立并发
- `GroupCommitWal`（`group_commit.rs`）：多个客户端并发写入，在同一个 1ms（默认，可配 max_batch_wait；预设 high_throughput=2ms / embedded_emmc=100ms）窗口内被合并为一次 fsync

### 2PC 跨分片事务

跨分片写（涉及 N 个 Shard）走 Two-Phase Commit：
- **Prepare**：Coordinator 向所有 Participant Shard 发 Prepare，每个 Shard 写本地 WAL + lock
- **Commit**：all_ack → Commit（写 CommitLog + fsync）；any_nack/timeout → Abort
- **恢复**：Coordinator 重启后扫描 CommitLog，**always-abort**（MVP 安全默认）

当前状态：2PC 骨架已实现，`CommitLog` 的 flush 路径在 3 处调用 `writer.get_ref().sync_all()`（`two_phase/types.rs`，断电场景下 CommitLog 持久性承诺已兑现）。注意：`CommitLog` 无独立 `sync_all()` 方法，同步发生在写入辅助函数内。

### RemoteShardBackend 透明路由

`RemoteShardBackend` 是 `StorageBackend` trait 的分布式实现，上层 `DsqpExecutor`、`PksSqlRouter`、`PksTableProvider` 均持有 `Arc<dyn StorageBackend>`，无需感知后端是本地还是远程。

| 路由维度 | 策略 | 代码锚点 |
|:---|:---|:---|
| **DML**（get/insert/scan/delete/update） | 按 shard_key 路由到目标分片 Leader | `ShardRouter::route()`（`shard_router/router.rs:96`） |
| **DDL**（create_table/drop_table/rename/add column 等） | 走 Raft 日志（特殊 WalEntry 复制到所有节点） | `RemoteShardBackend::leader_dml` |
| **注入**（inject_entity_graph） | 走 Raft 日志（Schema 全局元数据） | 同 DDL |
| **配置**（set_region_size/set_gc_threshold） | 走 Raft 日志 | 同 DDL |

> **DDL 范围说明**：内核 DDL 已覆盖 create/drop/rename table、add/rename/drop column、`ALTER COLUMN SET/DROP NOT NULL|DEFAULT`、MODIFY/CHANGE（元数据级）、ADD/DROP CONSTRAINT（详见 `roadmap.md §不纳入核心的功能及理由`）。**列类型物理重编码不实现**——PAX 列存列在 block 内紧凑排列，需重写全部 block（Plan53）；需要强一致时走"建新表→导入→删旧表"（`swap_to_local`）。DSQP 为一等公民，SQL 经 router（DSQP + DataFusion 双路径）与 pgwire 兼容层接入；外部 DB **binlog CDC 不实现**——PKS-DB 定位主存储，外部数据走导入/本地化路径。

**关键组件**：

| 字段 | 类型 | 职责 |
|:---|:---|:---|
| `local` | `Arc<dyn StorageBackend>` | 本节点后端（单节点直接透传，零开销） |
| `config` | `ClusterConfig` | 集群配置 |
| `hook` | `Arc<dyn WalReplicationHook>` | Raft 复制 hook（`RaftReplicationHook`） |
| `rpc` | `Arc<dyn NodeRpcClient>` | 跨节点 RPC（转发 DML 到目标节点） |
| `leader_id` | `RwLock<Option<NodeId>>` | 已知 Leader ID（缓存） |
| `known_leader_term` | `RwLock<u64>` | 已知 Leader 的 term（防 stale leader 读） |
| `read_decider` | `Option<Arc<FollowerReadDecider>>` | Follower 读决策（Lease/ReadIndex/Redirect） |
| `shard_router` | `Option<Arc<ShardRouter>>` | Phase 2 分片路由器（None = Phase 1 单分片） |
| `two_phase` | `Option<Arc<TwoPhaseCoordinator>>` | 跨分片 2PC 协调器（None = 未启用 2PC） |
| `hook_registry` | `Option<Arc<HookRegistry>>` | 统一钩子注册中心（PksHook）。None = 未启用（leader_dml 跳过闸门，零开销）；注入后③闸门(before_gate/after_gate)、单节点 after_wal、节点前/后(before_node/after_node)都经此 registry 触发（取代已删的 `HookManager`） |
| `stateless_mode` | `bool` | Phase 3 存算分离：计算节点无本地状态，强制远程路由 |

**单节点透明性**：嵌入式 / 传统 C/S 单节点模式 `shard_router=None`，DML 直接透传到 `local` backend，零 RPC 开销——这就是"单节点 = 分布式特例"的存储层体现。

### Follower 读租约

`FollowerReadDecider` 根据 Lease 状态决定 Follower 读请求的路径：

| 读模式 | 条件 | 行为 | 延迟 |
|:---|:---|:---|:---|
| **Lease Read** | Lease 有效期内（前 80%） | Follower 本地读，零 RTT | 最低 |
| **Read Index** | Lease 边界（后 20%）或 Lease 过期 | 向 Leader 确认最新 commit_index | +1 RTT |
| **RedirectToLeader** | 无法确认 Lease 有效性 | 请求重定向到 Leader | +2 RTT |

**Lease 有效期**：
- Leader 在任期内以 heartbeat 形式向 Follower 续约 Lease
- 一旦 Leader 收到多数派心跳 ACK，Lease 即视为有效
- Lease 有效期 ≥ 网络最大延迟 + 时钟漂移余量（建议 2× 配置值）
- Follower 在 Lease 有效期最后 20% 时间内自动降级为 Read Index 模式

**安全边界**：Lease 的前提是 Leader 仍是合法 Leader（多数派认可）。Follower 读在 Lease 有效期内等价于 Read-after-write。

### 云原生形态（存算分离）

> 第五种部署形态。前四种形态的**真相均在本地**（WAL 本地 fsync + 本地存储），
> 云原生形态把**冷层下沉到对象存储**（S3/OSS），计算节点无状态可秒级扩缩容。
> 这是 PKS-DB 从"有分布式能力的单机数据库"向"云原生数据库"演进的关键一步。

#### 架构分层

```
┌──────────────────────────────────────────────────────────┐
│                   K8s Operator / Helm                     │
│  (CRD: PKSCluster → 自动编排存储/计算节点 + HPA 弹性伸缩)  │
├──────────────┬───────────────────────────────────────────┤
│  计算节点层   │  无状态 (StatelessComputeNode)              │
│ (可秒级扩缩) │  · 缓存热区在内存（命中=零网络）            │
│              │  · miss → RPC 拉取冷块 / 对象存储直读       │
│              │  · WAL 在入口层（攒批后转发存储节点）        │
├──────────────┼───────────────────────────────────────────┤
│  存储节点层   │  有状态 (Multi-Raft Group)                  │
│ (水平扩展)   │  · WAL + Raft 日志持久化（本地磁盘）         │
│              │  · 热区 bitcask 行缓冲                      │
│              │  · 冷区→对象存储（BlockPersistence S3 后端） │
├──────────────┴───────────────────────────────────────────┤
│              共享存储层 (Shared Storage)                    │
│  S3 / OSS / MinIO — 冷层 PaxBlock 列块（不可变对象）       │
│  · 计算节点和存储节点共享读权限                             │
│  · 对象不可变 = 天然 crash-safe                            │
└──────────────────────────────────────────────────────────┘
```

#### 已有基础（不是从零开始）

| 能力 | 当前状态 | 代码锚点 |
|:---|:---|:---|
| **冷层后端可插拔** | ✅ 已实现。`BlockPersistence` trait 四后端：`LocalFile`（默认）/ `ObjectStore`（feature `object-store`）/ `Remote`（RPC 存算分离）/ `SharedWal`（Phase3 全局 LSN） | `crates/pks-storage/src/tiered_store/backends/` + `crates/pks-distributed/src/block_persistence.rs` |
| **无状态计算节点** | ✅ 已接线。`StatelessComputeNode` 接入 PksDb + 增量重放 + `--compute-node` 入口 | `crates/pks-distributed/src/stateless_compute/` |
| **存算分离模式切换** | ✅ 已实现。`[cluster].mode = Coupled \| Disaggregated` + `with_shared_wal` 语义拆分 | `crates/pks-engine/src/builder/` |
| **PAX 冷层零拷贝** | ✅ 已实现。PaxBlock 内存布局=磁盘布局=传输布局，对象存储读出的字节可直接使用 | `crates/pks-storage/src/pax_backend/pax_blocks/` |

#### 云原生缺口（三阶段路线图）

**Phase 1 — 对象存储冷层接通 + 存算分离深化**（存储层独立性）

| 能力 | 说明 | 状态 |
|:---|:---|:---|
| S3/OSS 后端实战验证 | `ObjectStoreBackend` 已实现；MinIO CI 作业加入 `ci.yml`，`cold_tier_minio_test.rs` 端到端测试 | 🟢 已落地 |
| 冷块生命周期管理 | `TieredStore` 跟踪 cold block last_access_secs；`start_cold_gc` 后台线程按 `cold_retention_days` 自动过期清理 | 🟢 已落地 |
| 多级缓存 | 计算节点本地 SSD 缓存层（miss S3 后缓存到本地 NVMe） | 🟡 待做 |
| 计算节点热行缓存 | `ComputeNodeCache`（moka，TinyLFU）+ `RemoteShardBackend` 读穿透 + 写失效 | ✅ 已完成 |
| 计算节点本地缓存 | `PaxBackend::new()`（纯内存实例）作本地缓存，增量重放预热（**无 `PaxBackend::memory()` 方法**，2026-10-22 复核 `src/main.rs` 实际调用） | ✅ 已完成 |
| CXL 内存池标注 | 骨架代码标注 `experimental-cxl` feature，需硬件驱动 | ⚪ 低优先 |

**Phase 2 — 服务发现 + 弹性计算**（运维层）

| 缺口 | 说明 | 优先级 |
|:---|:---|:---|
| 服务发现 + 自动加入集群 | ✅ 已实现。`ClusterScaler` 自动注册 + 10s 心跳 + `serving_nodes()` 30s 存活过滤 + HTTP Admin API (`/api/cluster/*`) + 拓扑动态感知（`force_rebalance` + `mark_serving` 即时触发 rebalance + `target_count` 自动吸收新节点） | 🟢 |
| 计算节点 HPA 自动伸缩 | 按 QPS / CPU 自动扩缩计算节点（K8s HPA + 自定义 metrics + ServiceMonitor + Grafana Dashboard） | 🟢 已落地 |
| 连接池 + 请求路由 | 计算节点间负载均衡（客户端→任意计算节点→自动路由） | 🟠 |

**Phase 3 — K8s Operator 编排**（部署层）

| 缺口 | 说明 | 优先级 |
|:---|:---|:---|
| K8s Operator (CRD) | `PksDbCluster` CRD spec + `ReconcilePlan`（纯 Rust 无 kube 依赖，4 测试绿）；controller-runtime 未接 | 🟠 部分落地 |
| Helm Chart | ✅ 已实现。`deploy/chart/`（Chart.yaml + values.yaml + 12 templates：Service/Deployment/HPA/ServiceMonitor/GrafanaDashboard/CRD 等） | 🟢 |
| 备份恢复到对象存储 | 冷层块备份/恢复 → S3/MinIO/本地（target URI 解析）；集群级快照备份仍限本地 Leader 视图 | 🟢 冷层块已落地 / 🟡 集群级快照仍本地 |
| 监控集成 | Prometheus ServiceMonitor + Grafana Dashboard 模板 + `/metrics` 端点 | 🟢 已落地 |

#### K8s 部署就绪

**K8s 探针**（无 auth，K8s 原生健康检查）：

| 端点 | 用途 | 实现 |
|:---|:---|:---|
| `GET /healthz` | Liveness probe（进程存活） | `k8s_healthz_response()` 固定返回 `{"status":"ok"}` |
| `GET /readyz` | Readiness probe（服务就绪） | `k8s_readyz_response()` 检查 `PksDb::is_distributed()` + `distributed().is_some()` |

- 代码：`crates/pks-mcp/src/http/`（路由）+ `crates/pks-mcp/src/http_helpers.rs`（响应构造）
- 无 auth，K8s kubelet 可直接调用（无需 API Key）

**优雅关闭**：

- SIGTERM（K8s 默认）+ SIGINT（Ctrl+C）双信号监听
- Unix：`tokio::signal::unix::signal(SignalKind::terminate())` + `ctrl_c()`
- 非 Unix：回退到仅 Ctrl+C
- 代码：`crates/pks-mcp/src/http/`

**Dockerfile**：

- 多阶段构建：`rust:1.80-slim` 构建 → `debian:bookworm-slim` 运行时
- `HEALTHCHECK --interval=30s CMD curl -f http://localhost:3000/healthz`
- 非 root `pks` 用户 + `PKS_DATA_DIR=/data`
- 文件：`Dockerfile`

**K8s Manifests**（`deploy/k8s/`）：

| 文件 | 用途 |
|:---|:---|
| `configmap.yaml` | 集群拓扑配置（mode/replicas/factor/shard_count） |
| `secret.yaml` | API Key + SM9 主公钥（生产环境建议 sealed-secrets/sops） |
| `storage-headless.yaml` | Headless Service（Raft 组成员发现） |
| `storage-statefulset.yaml` | 有状态存储节点（PVC + 反亲和 + 探针，默认值与 Helm values 一致） |
| `compute-deployment.yaml` | 无状态计算节点（Deployment + 探针） |
| `service.yaml` | ClusterIP Service（暴露 HTTP 3000 + gRPC 50051） |
| `rbac.yaml` | ServiceAccount + Role + RoleBinding（最小权限） |

> 注：`deploy/k8s/` 为上述 **7 个文件**，与 Helm Chart 的默认部署拓扑一致；参数化（副本数/PVC 大小/镜像 tag/存储类）请用 Helm。

**Helm Chart**（`deploy/chart/`）：

- `Chart.yaml` + `values.yaml` + 12 个模板（configmap/secret/storage-headless/storage-statefulset/compute-deployment/service/rbac/hpa/servicemonitor/grafana-dashboard/cluster-crd/NOTES.txt）
- `values.yaml` 暴露：`image.tag` / `cluster.storageReplicas` / `cluster.computeReplicas` / `storage.size` / `resources` / `autoscaling`

#### 与分布式形态的关系

云原生**不是替代**分布式，而是在分布式基础上叠加存算分离：

| 维度 | 分布式形态 | 云原生形态 |
|:---|:---|:---|
| 冷层位置 | 本地磁盘 | 对象存储（S3/OSS） |
| 计算节点状态 | 有状态（持有 Raft Group） | 无状态（可秒级扩缩） |
| 扩缩容速度 | 分钟级（需迁移 Raft Group） | 秒级（计算节点无状态） |
| 存储成本 | 本地 SSD | 对象存储（10× 便宜） |
| 适用场景 | 低延迟、数据密集 | 弹性、大规模冷数据 |

**演进路径**：分布式 → 云原生是一个连续光谱，不是非此即彼。混合形态（部分 shard 本地、部分 shard 存算分离）也是合法配置。

## 权限与认证（SM2/SM9）

> PKS-DB 权限系统设计覆盖五种部署形态（嵌入式 / 传统 C/S / 分布式 / AI 原生 / 云原生），
> 一套内核、五种配置。详见 docs/archive/session/权限系统设计.md（归档时点记录）。

### 密码学分工

| 算法 | 用途 | 代码位置 |
|:---|:---|:---|
| **SM9（IBC）** | 身份认证（分布式 / AI / 多租户首选） | `crates/pks-crypto/src/crypto/sm9/` |
| **SM2** | 独立密钥对签名（超管 bootstrap / 外部 IdP 桥 / HSM） | `crates/pks-crypto/src/crypto/sm2/` |
| **SM3** | 凭证哈希 + 请求规范化 + 审计哈希链 | `crates/pks-crypto/src/crypto/sm3/` |
| **SM4-GCM** | 凭证落盘加密 + 会话令牌加密 | `crates/pks-bitcask/src/secure_record/`（codec.rs / gmcrypto_provider.rs / internal_provider.rs） |

> **`crypto-gm` Feature 门控**：上表全部国密算法（SM2/SM3/SM4/SM9 + big_int/field/ec 等基础设施）受 `crypto-gm` feature 门控（`Cargo.toml`，默认启用）。关闭后降级：SM9 认证→API Key、SM3 哈希链→SHA-256、SM4 加密→PassthroughEncryptor 明文、crypto_guard→跳过。`rng`（通用 CSPRNG）始终常驻。

### 分层权限模型

```
L3  SecurityPolicyPlugin（ABAC / ReBAC / JIT / Macaroon）← 插件
L2  RLS 行过滤 + 列权限 + 作用域（tenant/qps）
L1  RBAC 主干（角色×{操作,对象} 矩阵 + 层次 + GRANT OPTION）
L0  Principal + SM9/SM2/API-Key/密码（已验证，绑入 via）
```

### 列级权限：成本收益与务实路径

列级权限控制的是“能看到哪些列”，与行级权限（RLS，控制“能看到哪些行”）互补。

**是否需要列级权限，分场景看**：

| 场景 | 是否需要 | 说明 |
|:---|:---|:---|
| 普通业务系统（CRM / ERP） | ⚠️ 一般不需要 | 表设计时把敏感字段拆分到不同表，用视图（View）隔离，比列级权限更简单 |
| 信创 / 政务 / 金融系统 | ✅ **需要** | 等保 2.0 有明确要求：“对不同敏感级别的字段进行访问控制” |
| AI Agent 多租户系统 | ⚠️ 看情况 | Agent 上下文包含敏感字段时，列级权限是直接的解决方案 |
| 法律法规合规（GDPR / 个人信息保护法） | ✅ **需要** | 数据最小化原则，查询返回非必要敏感列可能构成违规 |

**列级权限的成本**：

| 成本类型 | 说明 |
|:---|:---|
| 查询计划复杂度 | 列裁剪必须结合权限表，动态决定“哪些列可读” |
| 索引选择问题 | 屏蔽列后查询可能被迫回表，影响性能 |
| 存储引擎改动 | 列存（PAX）天然支持按列读；行存（Bitcask）需读整行后再裁剪，浪费 IO |
| 维护成本 | 配置“用户/角色 → 列”映射，比表级权限复杂一个量级 |

**三条实现路径（按成本递增）**：

| 优先级 | 方案 | 实现位置 | 成本 | 安全强度 |
|:---|:---|:---|:---|:---|
| **P0** | 行级权限（RLS） | 执行器 `WHERE` 注入 | 低 | 多租户隔离底线 |
| **P1** | DSQP 层列投影裁剪 + 授权 | `DsqpExecutor::execute` 检查 projection 列权限 | 中 | 等保/GDPR 达标 |
| **P2** | 输出脱敏（非真正列级权限） | 响应序列化层对敏感列掩码（如 `****`） | 最低 | 防意外不防恶意 |

**当前代码状态**：

| 组件 | 状态 | 代码锚点 |
|:---|:---|:---|
| RBAC 主干（角色×操作矩阵） | **部分实现（fail-closed）**。`dispatch_guard::authorize` 默认 DML 拒绝（仅只读 Select/Aggregate/VectorSearch/TextSearch/HybridSearch 放行），需注入 `RbacAuthorizer` 才放行 DML（🔴-18.99 修复）；SQL DCL（GRANT/REVOKE）已直连 `RoleRegistry`（`apply_sql_grant`/`apply_sql_revoke`，未覆盖动作/作用域诚实拒绝） | `crates/pks-executor/src/dispatch_guard.rs`（authorize doc）/ `crates/pks-datafusion/src/router/route.rs` |
| RLS 行过滤 | **两层已实现**。① 租户过滤（`auth/rls.rs`，按 tenant_id 注入 WHERE）；② **归属章默认行级安全**（`auth/owner_stamp.rs`，`_pks_owner` 系统列 + strip-then-inject + OwnershipGateHook WAL 前闸门，C/S·分布式·云默认 owner 档——每用户默认只见自己的行，零策略配置）。注意：`sensitive/hidden` 字段是**列脱敏**（FieldSecurity），非 RLS 行过滤——两者互补 | `crates/pks-auth/src/rls.rs` / `crates/pks-auth/src/owner_stamp/` / [`docs/features/ownership-rls.md`](features/ownership-rls.md) |
| 列级权限（等保/GDPR 场景） | **已实现**（`auth/column_security.rs`，`ColumnSecurityPolicy` 注册 `(table,column)→allowed_roles`，SELECT 响应构建自动移除不可见列；`DsqpExecutor::with_column_security` 注入） | `crates/pks-auth/src/column_security.rs` / `crates/pks-executor/src/select/` |
| 输出脱敏（最低成本方案） | **部分实现**。`sensitive` 字段展示层 mask，非访问控制 | `crates/pks-executor/src/field_security.rs` |

### 当前代码状态

| 组件 | 状态 | 代码锚点 |
|:---|:---|:---|
| SM9 密钥生成 + 签名 + 验签 | **已实现** | `crates/pks-crypto/src/crypto/sm9/key.rs` / `sign.rs` |
| SM2 密钥对 + 签名 + 验签 | **已实现** | `crates/pks-crypto/src/crypto/sm2/` |
| SM3 摘要 | **已实现** | `crates/pks-crypto/src/crypto/sm3/` |
| SM4-GCM 行级加密（SecureRecord） | **已实现** | `crates/pks-bitcask/src/secure_record/` |
| 全局 API Key（check_auth） | **已实现** | `crates/pks-mcp/src/http_security.rs` |
| 沙箱模式（操作白名单 + 表级权限 + QPS） | **已实现，默认关闭** | `crates/pks-storage/src/sandbox.rs` |
| SM9 客户端认证（HTTP 中间件） | **已接线**。`Sm9Authenticator::verify_request` 在 `sm9_auth_middleware.rs` 验证客户端签名 + `SessionStore` 会话管理 | `crates/pks-mcp/src/sm9_auth_middleware.rs` / `crates/pks-auth/src/sm9_auth/` |
| SM9 节点间认证（Raft 通信） | **已接线（opt-in，默认关）**。`NodeAuthenticator` 在 `distributed/node_auth.rs` 对 RPC 消息签名/验签；`node_auth_config` 默认 `None`，需 `.with_node_auth()` 显式启用 | `crates/pks-distributed/src/node_auth.rs` |
| 权限前置钩子（AuthzHook） | **已实现（PksHook 插件）** | `crates/pks-engine/src/hooks/adapters/authz.rs`（`AuthzHook`，`before_gate` 可短路；挂载点接入 remote_backend/storage_impl.rs `run_before_gate`） |
| 归属章闸门（OwnershipGateHook） | **已实现（PksHook 插件，默认启用）**。WAL 前按行 owner 强制：Insert 盖章值+key 碰撞校验 / Update·Delete 现有行匹配；批量整批判；孤儿行仅超管 | `crates/pks-engine/src/hooks/adapters/rls/`（`OwnershipGateHook`）/ [`docs/features/ownership-rls.md`](features/ownership-rls.md) |
| RBAC + RLS + 列级权限 | **已实现**。RBAC fail-closed 默认（无 Authorizer 时 DML 拒绝）+ `RbacAuthorizer` 可注入 + 租户过滤 + 归属章行级安全 + 列级权限（ColumnSecurity）均接线 | `crates/pks-executor/src/dispatch_guard.rs` / `crates/pks-auth/src/rls.rs` / `crates/pks-auth/src/owner_stamp/` / `crates/pks-auth/src/column_security.rs` |
| dispatch_guard 内 SM9 用法 | **已修复**（S23.0）。原自签自验已移除；模块头注释（`:5`）+ `authorize` doc（`:69`）说明 fail-closed 策略。正确客户端认证在 `sm9_auth_middleware.rs` | `crates/pks-executor/src/dispatch_guard.rs`（模块头）/ `:69`（authorize doc） |
| Cedar/Zanzibar/JIT/Macaroon 插件 | **未实现**。`SecurityPolicyPlugin` trait 占位 | `crates/pks-plugin-core/src/security.rs`（trait 定义；`src/auth` 仅层级图注释提及） |

### 执行点

权限闸门最终位置 = `RemoteShardBackend::leader_dml` 开头（WAL/Raft 之前，DSQP+SQL 汇合点，单节点=分布式特例同样覆盖）。详见 Plan 23 S23.0bis。

## 日志体系（内置 + 插件）

> PKS-DB 日志分为三层：访问记录（②） / WAL（④） / 审计日志（④b）。
> 写操作日志（WriteLogger）支持插件化扩展，内置 `AuditLogManagerLogger` 默认注册。

### 三层日志总览

| 层 | 模块 | 触发时机 | 内容 | 持久化 | 代码锚点 |
|:---|:---|:---|:---|:---|:---|
| **访问记录** | `AuditLogManager::record_access` / `on_access` 钩子 | ②（认证之前，凡到即记） | 谁/何时/调了什么/耗时/成功否 | 异步 append-only 表 `__audit_log` | `crates/pks-executor/src/audit/audit_log/` |
| **WAL** | `GroupCommitWal` / `RaftLogStore` | ④（认证后、攒批分流前） | 原子化写动作（redo） | 本地 WAL 文件 + Raft 日志 | `crates/pks-storage/src/wal/` / `crates/pks-distributed/src/raft_log/` |
| **审计日志** | `AuditLogManager::audit` + 钩子 | ④b（数据实际变更时） | Old/New Value + 影响行 + 操作人 | 异步 append-only 表 `__audit_log`（WORM + SM3 链） | `crates/pks-executor/src/audit/audit_log/` |

### WriteLogger 插件体系

```rust
/// 写操作日志插件 trait（审计/合规/CDC/第三方日志）。
pub trait WriteLogger: Send + Sync {
    fn log_write(&self, ctx: &LogContext);
}
```

**内置实现**：
- `AuditLogManagerLogger`：把 `LogContext` 转成 `AuditLogManager::audit()` 调用，默认注册
- `NoopWriteLogger`：空操作，测试/降级用

**插件扩展点**：
- `WriteLogger` 由两个 `PksHook` 适配器各自持有：`AuditLeaderHook`（挂 `after_gate`）和 `AuditNodeHook`（挂 `after_node`），各持一个 `Vec<Arc<dyn WriteLogger>>`。`engine/builder.rs` 构造适配器时注入 logger 列表。
- `LogContext` 包含 `agent_id / operation / table / filters / result / rows_affected / trace_id / ip / extend`

**当前代码状态**：
- 插件 trait 已定义（`crates/pks-engine/src/hooks/write_logger.rs（WriteLogger trait 所在）`），`WriteLogger` 由 `AuditLeaderHook`/`AuditNodeHook` 两个 PksHook 适配器持有（`crates/pks-engine/src/hooks/adapters/audit.rs`）
- 当前生产路径只注册 `AuditLogManagerLogger`（内置，builder 构造时注入两个适配器）
- 无外部日志 sink 的现成实现（Kafka/Elasticsearch/Syslog 需扩展 builder 注入或为 HookRegistry 增加便捷方法）

## 系统表清单

> PKS-DB 内部元数据全部以内置系统表（双下划线前缀）形式存储在 PaxBackend 中，
> 不走独立文件或外部数据库。系统表遵循与用户表完全一致的存储路径
>（WAL → bitcask → PaxBlock），只是写入路径只开放给内部模块。

| 系统表 | 用途 | 主键 / Key 策略 | 读路径 | 不可变 | Key 迁移历史 | 定义位置 |
|:---|:---|:---|:---|:---|:---|:---|
| `__audit_log` | 审计日志（Old/New Value + 操作人 + 影响行 + `prev_hash`(SM3链) + `record_type`(access/audit)） | I64 自增主键（与存储 key 同值） | scan（倒序取最新） | **是**（`IMMUTABLE_TABLES` 保护） | 无 | `crates/pks-executor/src/audit/audit_table.rs` |
| `__foreign_tables` | 外部表本地化元数据（source_id → pks_table 映射） | `stable_str_key(source_id)`（SipHash） | scan + 按 source_id 过滤 | 否 | 字节求和 → SipHash（`migrate_foreign_table_keys`） | `crates/pks-datafusion/src/copy_engine/foreign_meta.rs`（`migrate_foreign_table_keys`） |
| `__migration_tasks` | 迁移任务状态（rows_processed / last_offset / status） | `stable_str_key(task_id)`（SipHash） | scan + 按 task_id 过滤 | 否 | 字节求和 → SipHash（tasks 的迁移内联在 `ensure_migration_tasks_table`，**不由** `migrate_version_keys` 处理） | `crates/pks-datafusion/src/migration_tasks/:34` |
| `__migration_versions` | 迁移版本记录（版本 ID / 回滚脚本 / 行数） | `stable_str_key(version_id)`（SipHash） | scan + 按 version_id 过滤 | 否 | `wrapping_add` → SipHash（`migrate_version_keys`） | `crates/pks-datafusion/src/migration_tasks/:124` |
| `__mapping_templates` | 映射模板（name → mapping 配置） | `stable_str_key(name)`（SipHash） | scan + 按 name 过滤 | 否 | 字节求和 → SipHash（`migrate_template_keys`） | `crates/pks-datafusion/src/mapping_engine/template.rs:99`（`stable_str_key`） |

**Key 策略说明**：
- `stable_str_key`：SipHash（`DefaultHasher` 固定种子），碰撞概率 ~2^-64，工程上可忽略。
- `__audit_log` 用 I64 自增而非哈希：审计记录是时序 append-only，自增 key 天然有序，倒序 scan 就是最新记录。
- 除 `__audit_log` 外，其余系统表读路径均为 `scan` + Rust 端按主键字段过滤。原因：bitcask 的 `get()` 对刚创建的 namespace 有兼容性问题（返回 `namespace not found`），且系统表行数少（几十到几百行量级），scan 开销可忽略。

**不可变保护**：
- 运行时只有 `__audit_log` 被标记为不可变（`crates/pks-protocol/src/system_tables.rs`），禁止 DELETE/TRUNCATE。
- 其他系统表可正常 DML（迁移任务会暂停/恢复/重试，必须可写）。

## 已建未接线模块（built-but-not-wired）

> 按 AUDIT-SOP §3 类别 1 判定：组件有完整实现 + 单测 + 文档，但生产请求路径不调用它。
> 这类模块最危险——单测全绿给人“有这能力”的假象，实际是死代码/未接线。

| 模块 | 当前状态 | 接线方向 | 判定依据 |
|:---|:---|:---|:---|
| `filter_optimizer/` | **已接线**。四级瀑布框架已接入读路径，`scan_filtered_optimized`（`select/select_resp.rs:87`，调用点 `select_core.rs:325`）在非 fast_path 且有过滤条件时自动触发裁剪 | 优化覆盖：当前仅在 `plan.fast_path == false` 且有 filters 时触发；projection pushdown / GSI hit / 空过滤时 bypass | `select/select_resp.rs:115`（FilterOptimizer::new 实例化），含完整单测 |
| `pipeline_core/` | **仅保留加密/压缩原语**。装饰器栈（`DynPipeline`/`WalLayer`）不再接入生产路径——`BitcaskBackend.pipeline` 字段（恒 `None`）、`init_pipeline`、`validate_pipeline_components` 启动探针、`BitcaskEngineCore`、`SecureRecordEncryptor` 适配器已删除。生产加密/压缩/WAL 由 `seal_value_bytes`（compress+seal_record）+ 入口 `GroupCommitWal` 担纲，pipeline_core 装饰器栈与此重叠且 WAL 在错误层级 | 无接线计划（架构已标准化为"单 WAL 在分布式入口"） | `pipeline_core/{crypto,compress,wal}.rs` 保留为独立原语库供加密单测使用 |
| `region/` | **已接线（类型兼容）**。`From<bitcask::RegionMeta>` 桥梁已建，`planner_core::plan()` 已接入真实 RegionManager 视图 | 进一步：`filter_optimizer` 直接消费 `region::RegionMeta` 替代 `SealedRegionMeta`；GC 策略接入 `region/` 的 ZoneMap 统计 | `region/types.rs`（From 实现）/ `bitcask/region/manager/ops.rs:123`（region_metas）/ `executor/select.rs:107`（传入 region_mgr）/ `pks_backend/mod.rs`（SealedRegionMeta From） |
| `monitoring/` | **已接线**。5 子模块接入 executor 状态 + admin API；核心查询路径记录性能指标 + trace_id 传播 + 慢查询检测（`record_query_detailed` 带 trace_id/table，超 `slow_query_threshold_ms` 阈值 WARN）；BATCH-109 起 DataFusion 路由面（JOIN/子查询/聚合等复杂读）同样入账（`PksSqlRouter::route` 计时 wrapper，按 `RouteResult` 变体过滤避免与 DSQP 面双计）| 资源水位告警 | `executor/state/mod.rs:174` 持有 `metrics: MonitoringSystem`；`dispatch/dispatch_entry.rs:328` 调用 `record_query_detailed`；`router/route.rs` route wrapper（BATCH-109）；`mcp/admin/system.rs:43` 使用 `health_status()` |
| `embedding_impl/*`（6 插件） | 6 个 provider-specific parser 完整（OpenAI / HuggingFace / Local 等） | 设计意图两套并存：用户可选插件自动向量化或自己向量化 | `plan23-embedding-plugin.md` 明确”用户可以选择使用插件自动向量化或自己向量化”；插件化是产品设计，不是死代码 |

**判定原则**（详见 [AUDIT-SOP](AUDIT-SOP.md) 孤儿/死代码判定补充框架）：
- “有价值未接入”的典型信号：有完整实现 + 有单测 + 模块内部自洽 + 有文档说明设计意图。
- “planned usage 明确”的信号：其他模块的注释/docstring 明确说“复用 X::Y 模式”或“为 Dashboard 提供...”——即使尚未接线，也属于未完成功能而非死代码。
- “已被替代的残留”的典型信号：stub 实现 / 硬编码返回 / 类型与现有接口不兼容 / `pub use` 后零引用。

## 代码缺口与落地状态

> 以下按 AUDIT-SOP §2「地图阶段」方法整理，标注架构设计中**已落地**、**部分落地**、**未实现**的组件。
> 每条带 `file:line` 锚点，便于审核时独立复核（AUDIT-SOP 铁律 1）。

| 组件 / 能力 | 架构目标 | 当前代码状态 | 代码锚点 | 缺口类型 |
|:---|:---|:---|:---|:---|
| **访问记录（②）** | 认证之前记录所有到达请求（含认证失败/权限拒绝），凡到即记 | **已实现（钩子化）**。`on_access` 挂载点（PksHook，认证之前触发）+ `AccessLogHook`（钩子实现，调 `record_access`）。SM9 路径 `dispatch_sm9` 在各阶段经 `hook_registry.run_on_access` 触发（attempt→auth_failed/rate_limited/success）；API Key 路径直接调（行为等价） | `crates/pks-hooks/src/lib.rs`（on_access）/ `crates/pks-engine/src/hooks/adapters/access_log.rs`（AccessLogHook）/ `crates/pks-mcp/src/sm9_auth_middleware.rs` | 已落地 |
| **投机列拼装** | 并发写入路径旁路异步拼列，rotate 时命中即跳过 V2/V3 解码+rebuild | **已实现（存储层旁路形态）**。`SpeculativeColumns`（喂-拼-取-弃）：insert/replace 写入时喂入 staging，攒满 256 行 rayon 异步预拼 PaxBlock（复用 build_block_generic）；rotate_hot_to_cold 时满足两条判据才消费——key 集合与热区一致、且默认排序开时投机块+staging 全局严格升序（避免打乱 sorted run 布局）；命中跳过解码 rebuild，不满足/DDL 漂移/update/delete 失效则丢弃回退原路径。**2026-10-22 修复**：此前默认 `sort_cold_flush_by_pk=true` 下投机产物 `take` 后直接丢弃（默认配置永不命中）；现改为最小键攒批 + build 前排序 + 收割排序 + rotate 全局升序校验，升序写入默认命中（单测：1000 行升序 → 4 块 256 布局），随机到达序回退主路径（4096 行 → 4 块 1024 布局）。正确性零依赖（集合校验 + 顺序校验兜底）。注：实现形态与最初专利构想（WAL 窗口内拼列）不同——侦察发现 after_wal 钩子仅 1/3 路径有行数据（from_entry values=None），故落位存储层写入入口（全形态覆盖）+ rotate 消费点 | `crates/pks-storage/src/pax_backend/speculative_columns.rs`（核心）/ `backend_impl/`（喂入+失效）/ `backend_helpers/rotate.rs`（rotate 消费） | 已落地（默认排序开时按全局升序判据消费） |
| **批量快路径** | 批量（数量已知）直接组装写，不经攒批窗口 | **已实现**。当前批量直接走组装写路径 | `crates/pks-storage/src/wal/group_commit_batch.rs` | — |
| **审计 Old/New Value 同步取值** | `after_wal` 钩子同步读旧值 + 组装新值，时机正确（数据未覆盖） | **已实现**。`AuditEntry` 有 `old_value`/`new_value` 字段（`audit/audit_log/mod.rs:87/90`），executor 捕获；`AuditValueHook`（PksHook）在 `after_wal` 叠加触发 | `crates/pks-executor/src/audit/audit_log/` / `crates/pks-engine/src/hooks/adapters/audit.rs`（AuditValueHook） | 已落地 |
| **审计 SM3 哈希链** | 每条审计记录含前一条 hash，断裂告警，WORM | **已实现**。`AuditEntry.prev_hash` + `flush_batch` 链式 SM3 + `attach_storage` 恢复 last_hash 续链 + `verify_audit_chain()` 校验 | `crates/pks-executor/src/audit/audit_log/` / `crates/pks-crypto/src/crypto/sm3` | 已落地 |
| **RLS 行过滤** | 按 principal.tenant_id 注入 WHERE 条件，限制用户只能读写本租户的行 | **已实现**。`auth/rls.rs`（`RlsConfig` + `apply_rls_filters`）在 executor `extract_table_filters` 自动注入；select/update/delete 三路覆盖；越权（传别人 tenant_id）拒绝。注意：`FieldSecurity`（`pks-executor/src/field_security.rs`）是**列脱敏**非行过滤，两者互补 | `crates/pks-auth/src/rls.rs` / `crates/pks-executor/src/utils.rs` | 已落地 |
| **列级权限** | 等保/GDPR 场景下控制用户可见列 | **已实现**。`ColumnSecurityPolicy` 注册 `(table,column)→allowed_roles`；`ColumnSecurity::filter_response` 在 SELECT 响应构建时按当前 Principal 角色移除不可见列；`DsqpExecutor::with_column_security` 注入；super_admin 始终可见 | `crates/pks-auth/src/column_security.rs` / `crates/pks-executor/src/select/` / `crates/pks-executor/src/state/:218` | 已落地 |
| **统一 Hook trait** | 全链路 `before_x`/`after_x` 钩子，默认 noop，横切面插入 | **已落地（旧 trait 已全删，统一为 PksHook）**。`crates/pks-hooks/src/lib.rs` 定义 `PksHook` trait（**14 挂载点**（写 11+读 3）默认全 noop：`on_access`+`before_gate/before_gate_many/after_gate/before_wal/after_wal/before_batch/on_batch/after_batch/before_node/after_node + on_query/before_scan/on_result`）+ `HookCtx`/`AccessCtx` + `HookRegistry`；`crates/pks-engine/src/hooks/adapters/`（按插件分文件）有 **16 个适配器**，加上 engine 外 2 个（`pks-executor` ColumnSecurityHook、`pks-distributed` ReconciliationHook），**全仓 18 个**（全量清册 `grep -rn "impl PksHook for" crates/ --include="*.rs" | grep -v test`）。挂载点接入：写路径 `on_batch` 有意走旧 Raft flow；读路径 3/3 全接（select.rs run_on_query/run_before_scan/run_on_result）；`builder.enable_unified_hooks()` 注入。旧 4 trait（`LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/`ApplyBeforeHook`/`ApplyAfterHook` + `HookManager`）已删，逻辑内联进适配器；仅留 `WriteLogger`（审计 logger trait，被审计适配器持有）+ `WalReplicationHook`（Raft 复制核心，被 `RaftFlowHook` 包装） | `crates/pks-hooks/src/lib.rs` / `crates/pks-engine/src/hooks/adapters/` | 已落地 |
| **热区注册位置** | `after_wal` 钩子（和 WAL 同级），写入瞬间注册，读路径直接命中 | **已提至 after_wal**。`HotRegionHook`（PksHook）在 `after_wal` 叠加触发注册；PaxBackend 深处的 `register` 调用保留（幂等）。`hot_region` 字段改为 `Arc<HotRegionManager>` 供钩子共享 | `crates/pks-engine/src/hooks/adapters/hot_region.rs`（HotRegionHook）/ `crates/pks-storage/src/pax_backend/mod.rs`（Arc<HotRegionManager> 字段） | 已落地 |
| **filter_optimizer/** | 四级瀑布框架，决定扫哪些 Block，减少 IO | **已接线**。`scan_filtered_optimized`（定义 `select/select_resp.rs:87`，唯一生产调用 `select_core.rs:334`）在非 fast_path 且有 filters 时自动触发裁剪 | `crates/pks-executor/src/select/`（FilterOptimizer::new 实例化）/ `crates/pks-executor/src/select/`（测试端到端裁剪），含完整单测 | 已落地 |
| **pipeline_core/** | 装饰器栈统一管理 IO 加密 + 异步批处理 | **不接线（降级为原语库）**。`BitcaskBackend.pipeline` 字段（恒 None）+ `init_pipeline` + 启动探针 + `BitcaskEngineCore` + `SecureRecordEncryptor` 适配器已删除；生产加密/压缩/WAL 由 `seal_value_bytes` + 入口 `GroupCommitWal` 担纲。注意：`builder.rs`（`DynPipeline`/`PipelineBuilder`）与 `mod.rs`（`PipeStage`）骨架仍在，但**零生产引用**（2026-10-22 复核） | `pipeline_core/{crypto,compress,wal}.rs` 为独立原语；`builder.rs`/`mod.rs` 为未消费骨架 | 不接线（架构已标准化为单 WAL 入口） |
| **region/** | ZoneMap/Bloom/GC 为 filter_optimizer 提供裁剪数据 | **类型桥梁已建（Breaking Change 入口）**。`region::RegionMeta` 加 `From<bitcask::RegionMeta>`；`bitcask::region::manager::ops.rs` 加 `region_metas()` 返回后端无关快照；`pks_backend::SealedRegionMeta` 加 `From<region::RegionMeta>` 打通 filter_optimizer 链路；`planner_core::plan()` 已传入真实视图 | `crates/pks-bitcask/src/region/types.rs`（From 实现）/ `crates/pks-bitcask/src/bitcask/region/manager/ops.rs`（region_metas）/ `crates/pks-executor/src/select/`（传入 region_mgr） | 已落地（类型兼容） |
| **monitoring/** | 5 子模块完整，Dashboard 可观测性 | **已接线**。`MonitoringSystem` 接入 executor 状态 + admin API；查询路径记录性能指标 + trace_id 传播 + 慢查询检测（`record_query_detailed` 超 `slow_query_threshold_ms` 阈值 WARN）；BATCH-109 补齐 DataFusion 路由面（复杂读同样入账，按 `RouteResult` 变体防双计） | `crates/pks-executor/src/state/:145`（`metrics` 字段）/ `crates/pks-executor/src/dispatch/`（`record_query_detailed`）/ `crates/pks-datafusion/src/router/route.rs`（BATCH-109 wrapper）/ `crates/pks-mcp/src/admin/system.rs`（`health_status` + `cache_advice`） | 已落地 |
| **冷层对象存储后端** | S3/OSS 冷层，存算分离基础 | **已实现（待实战验证）**。`BlockPersistence` trait **四后端**（`LocalFile` 默认 / `ObjectStore` feature object-store / `Remote` RPC 存算分离 / `SharedWal` Phase3 全局 LSN）+ `[storage]` 配置驱动；LocalFile 消除 None 死路径 | `crates/pks-storage/src/tiered_store/backends/`（LocalFile/ObjectStore）+ `crates/pks-distributed/src/tiered_rpc.rs`（Remote）+ `crates/pks-distributed/src/block_persistence.rs`（SharedWal） | 已落地 |
| **无状态计算节点** | 存算分离计算节点，秒级扩缩容 | **已接线**。`StatelessComputeNode` 接入 PksDb + 增量重放 + `--compute-node` 入口；`[cluster].mode=Coupled\|Disaggregated` + `with_shared_wal` 语义拆分 | `crates/pks-distributed/src/stateless_compute/` / `crates/pks-engine/src/builder/` | 已落地 |
| **服务发现 + 自动加入集群** | 节点启动自动注册、感知拓扑 | **已实现**。`ClusterScaler` 自动注册 + 10s 心跳 + `serving_nodes()` 30s 存活过滤 + HTTP Admin API；拓扑动态感知（新节点加入/离开自动更新 shard map）**已实现**（`force_rebalance` 标志 + `mark_serving` 即时触发 rebalance + `target_count` 自动吸收新节点） | `crates/pks-distributed/src/scaler.rs` / `crates/pks-distributed/src/stateless_compute/` | 已落地 |
| **K8s Operator (CRD)** | 声明式管理集群生命周期 | **Helm Chart 已实现**（`deploy/chart/`）；CRD + controller **未实现** | `deploy/chart/` | 部分落地 |
| **D6 自动负载均衡 ScaleIn** | ClusterScaler 回调 ScaleOut/ScaleIn → rebalance_shards 行迁移 | **已接线**。回调签名 `Fn(i32)`（正数 ScaleOut / 负数 ScaleIn）；scaler→runtime→rebalance 全链路通；默认关需 `[cluster].auto_scale=true` | `crates/pks-distributed/src/scaler.rs` / `crates/pks-distributed/src/runtime/`（callback + run_migration） | 已落地 |
| **D8 集群备份恢复 HTTP** | 集群级快照备份/恢复（各 shard snapshot → 目录 + manifest）+ 冷层块备份/恢复到对象存储 | **已接线**。集群级：`cluster_backup`/`cluster_restore` 库级 API + `POST /api/cluster/backup` + `/restore`（仍限本地 Leader 视图）。冷层块级：`BackupManager.backup_table`/`restore_table` + target URI 解析（memory/local/s3）+ `POST /api/backup/table` + `/api/backup/all` + `/api/restore/table` | `crates/pks-distributed/src/runtime/` / `crates/pks-mcp/src/admin/cluster.rs` / `crates/pks-storage/src/pax_backend/backup.rs`（BackupManager）/ `crates/pks-mcp/src/admin/backup.rs`（HTTP + target URI 解析）/ `crates/pks-mcp/src/http/` | 已落地 |
| **D9 CDC 跨节点事件流** | 数据变更实时推送到其他节点（CDC 订阅消费） | **已接线（钩子统一）**。`CdcHook`(PksHook after_wal) 复用 `capture_old_new` 投递真实 after 载荷到 `DistributedCdcManager.dispatch_local`；`wire_cdc_peer_observers` builder 自动接线；`source_node`/`leader_id` 用实际节点 ID | `crates/pks-engine/src/hooks/adapters/cdc.rs`（CdcHook）/ `crates/pks-distributed/src/cdc/`（dispatch_local + set_local_observer）/ `crates/pks-engine/src/builder/` | 已落地 |
| **MVCC 读路径** | 表级 2PL 升级为 MVCC + 行级锁，高并发 OLTP | **不适用（已有等价覆盖 + 优势格正解已立项）**。OCC 写延迟 + 工作区（`executor/write_buffer.rs`）+ Repeatable-Read 快照（首次读冻结）+ 写写 2PL（`executor/table_lock.rs`）已完整覆盖；`hot_region/mod.rs:5` 明确"替代 MVCC 版本链，用更简单的 ref+TTL"——架构有意拒绝版本链。MVCC 三优势格（快照成本/写写粒度/时间旅行）的正解已立项 [plan53](plans/plan53-super-mvcc-txn-roadmap.md)（乐观验证快照 / key 级 OCC 验证 / v5 seq 文件快照），拼装后功能超越 MVCC，仍不走版本链 | `executor/write_buffer.rs` / `executor/table_lock.rs` / `crates/pks-storage/src/pax_backend/hot_region/mod.rs` | 不适用 |
| **更新写放大（cell 级 delta）** | 单行/局部更新不整块重写，只传变更 cell | **已实现（零格式破坏）**。`.pax_delta` 载荷从整块 v5 帧换 `CellPatchSet`（kind=0 删除标记/1 值覆盖，30B 头）；稀疏更新省 IO 57.6–99.9%，-25% 密度为交叉点，20% 密度守卫 + 精确比价防负收益。见 [design/cell-delta-design-20261007.md](design/cell-delta-design-20261007.md) + [cell-delta-benchmark](design/cell-delta-benchmark-20261007.md) | `crates/pks-storage/src/pax_incremental/delta.rs`（CellChange/CellPatchSet/encode_cell_patch_set）/ `pax_backend/backend_delta.rs`（write_delta + 密度守卫）/ `backend_tiered.rs`（write_delta 落盘） | 已落地 |
| **冷区下刷主键排序（sorted run）** | 旋转/压实按主键升序，使 zone map 剪枝与块内二分可用 | **已实现（默认 ON）**。`sort_cold_flush_by_pk` 开关三路径（rotate 整批排序 / bulk 排序 / 单行走廊降级 bitcask+rotate），默认关→默认开；`recluster_table_by_pk` 跨批次全局有序压实。读侧量化（[design/sorted-run-validation-20261007.md](design/sorted-run-validation-20261007.md)）：zone_map 剪枝 0→46.7%、扫描行 -87.5%、耗时 17.7x；诚实边界"默认开≠全局有序"（随机到达序剪枝归零，见 [orderliness-audit](design/orderliness-audit-20261007.md)） | `crates/pks-storage/src/pax_backend/mod.rs`（cold_flush_pk_sort_default）/ `backend_helpers/{rotate,recluster}.rs` / `pax_table_write/write_buffer.rs`（recluster_sorted_by_pk）/ `zone_map_pruning_tests.rs:104+`（sorted run 量化） | 已落地 |
| **$vector 随行耐久** | 向量值随行持久化 + 崩溃一致回读 | **已实现（系统列通道）**。`Row.system_values` 系统列走 bitcask envelope + PAX `.pax.sys` 旁车；`with_vector` 精确回读；恢复期 `rebuild_vector_indexes_on_recover` 重建索引。见 [design/vector-durability.md](design/vector-durability.md) | `crates/pks-common/src/value.rs`（system_values 字段，注释直引设计文档）/ `pks-executor/src/select/select_pk.rs`（回读）/ `pks-bitcask/src/bitcask_backend/utils.rs`（merge_system_columns）/ `pax_backend/utils/pax_io/sys_sidecar.rs`（旁车）/ `vector_ops/search_ops.rs` | 已落地 |
| **PG OLAP 兼容矩阵** | 对拍 PG 的 OLAP 语义面，缺口逐项收编 | **已实现（32 项受理矩阵全绿）**。修大写 FROM 双列 GROUP BY bug；补 `percentile_disc`/`mode` 有序集 UDAF（MODE WITHIN GROUP 改写链）。见 [design/olap-pg-parity-20261003.md](design/olap-pg-parity-20261003.md) | `tests/olap_pg_matrix.rs` / `tests/olap_pg_values.rs` / `crates/pks-datafusion/src/mysql_type_bridge/ordered_set_udaf.rs` / `parser/rewrite_mode_within_group.rs` | 已落地 |

**按 AUDIT-SOP 定级**：
- ✅ **合规红线（已全部闭合）**：访问记录（已实现 `record_access`）、审计 Old/New Value（已实现 `AuditValueHook` + dispatch_post 双线互补）、审计 SM3 链（已实现 `prev_hash` + `flush_batch` 链式 + `verify_audit_chain`）
- ✅ **投机列拼装已落地（2026-09-19，存储层旁路形态）**：`SpeculativeColumns` 喂-拼-取-弃；2026-10-22 起默认排序开时也参与消费（最小键攒批 + 排序 + rotate 全局升序校验，命中跳过 rebuild；不满足判据回退排序主路径，见上表）
- ✅ **过滤+投影组合扫描已落地**：`scan_filtered_projected` 将投影下推到过滤路径，WHERE 过滤命中的行只组装投影列（`pax_scan_filter.rs` ProjectionSpec）
- ✅ **列级权限已落地**：`ColumnSecurity` 独立策略注册表，SELECT 响应经 `ColumnSecurityHook`（on_result）按角色移除不可见列（`auth/column_security.rs` + `executor/column_security_hook.rs`；配置非空策略时 executor 自注册）
- ✅ **监控可观测性增强**：trace_id 传播 + 慢查询检测（`monitoring/metrics.rs` record_query_detailed + `logger.rs` log_query_with_trace）
- ✅ **自适应缓存接活**：`QueryTracker` 从死代码接活——dispatch 双向埋点（缓存命中 track(hit=true) / 未命中 track(hit=false)），`GET /api/cache/advice` 暴露只读策略推荐；修复进程全局计数器（移入实例字段 S-3 隔离）+ eviction NaN 防护（`adaptive_cache.rs`）
- ✅ **冷层块备份/恢复到对象存储**：backup target URI 解析（`memory` / `local:/path` / `s3://bucket/prefix?...`）+ `restore_table`（backup→primary 反向恢复）+ `POST /api/restore/table` 端点（`mcp/admin/backup.rs`）
- ✅ **统一 Hook trait（已落地）**：`src/hooks/` PksHook trait + Registry + **全仓 18 个生产插件实现**（engine 16 + executor ColumnSecurityHook + distributed ReconciliationHook），旧 trait 已全删（详见上表"统一 Hook trait"行）
- ✅ **pipeline_core 死代码清理（已落地）**：`BitcaskBackend.pipeline`（恒 None）+ `init_pipeline` + 启动探针 + `BitcaskEngineCore` + `SecureRecordEncryptor` 适配器已删除；加密/压缩/WAL 由 `seal_value_bytes` + `GroupCommitWal` 担纲；模块降级为原语库（`builder.rs`/`mod.rs` 骨架仍存但零生产引用）
- ⚪ **已完成**：region/ 类型兼容（下一代架构 Breaking Change 入口已建：`From<bitcask::RegionMeta>` + `region_metas()` + `SealedRegionMeta` 打通；`planner_core::plan()` 已传入真实视图）
- ☁️ **云原生演进（三阶段，详见上文"云原生形态"小节）**：Phase 1 对象存储实战验证 ✅ / 冷块生命周期 GC ✅ / 监控端点 ✅ → Phase 2 服务发现+弹性计算（自动注册/心跳/存活过滤 ✅，拓扑动态感知 ✅，HPA ✅） → Phase 3 K8s Operator 编排（Helm Chart ✅，CRD 🟠，备份恢复 HTTP ✅，ServiceMonitor/Grafana ✅）

### L2 — Index Layer（索引层）

**组件**：
- **Bloom Filter**：快速判断 key 是否不存在（假阳性 <3%）
- **Zone Map**：列级 min/max 统计，快速跳过不相关数据
- **B-Tree Secondary Index**：字段级精确索引

**为什么三层索引**：不同查询模式需要不同索引策略。AI Agent 查询不可预测，多层索引保证覆盖。

### L3 — Search Engine（检索引擎）

**组件**：
- **BM25**：全文检索（支持中文分词）
- **HNSW**：向量相似度检索（Hierarchical Navigable Small World）
- **RRF**：混合融合（Reciprocal Rank Fusion）

**论文支撑**：
- HNSW (Malkov & Yashunin, 2016)
- BM25L (Lv & Zhai, 2011)
- RRF (Cormack et al., SIGIR'09)

### L4 — Features（高级功能）

| 功能 | 论文/来源 | 用途 |
|:---|:---|:---|
| Agent Memory | MemGPT (ICLR'24) | AI Agent 短期/长期记忆 |
| CRDT | ICLP'26 | 多副本无冲突合并（⚠️ 类型在但未接 Raft apply；仅 GCounter 用于 GC 计数，多副本合并未接线） |
| Saga | Garcia-Molina (1987) | 跨表事务编排 |
| Pipeline | — | 多步骤工作流 |
| Sandbox | — | 操作白名单 + 表级权限 |
| TTL | — | 数据自动过期 |
| Adaptive Cache | LITune (SIGMOD'25) | 查询模式追踪 + 缓存策略推荐（✅ 已接活：`QueryTracker` 在 dispatch 双向埋点，`GET /api/cache/advice` 暴露只读咨询；⚠️ 推荐结果尚未反馈到 moka 运行时淘汰策略——moka 无运行时切换接口，当前为只读观测）|
| Learned Index | LAI (SIGMOD'25) | 自适应索引推荐 |

### L5 — DSQP Protocol（查询协议）

**三条入口统一抽象为 `DsqpRequest`，一条出口统一为 `DsqpResponse`。**

入口层（`crates/pks-mcp/src/http/`）暴露三个 HTTP/MCP 端点：
- `/mcp`：MCP stdio 协议（AI Agent 原生）
- `/dsqp`：HTTP JSON-RPC（DSQP 原生）
- `/sql`：HTTP（SQL 兼容入口）

三条入口在 `DsqpRequest` / `DsqpOperation` 处归一（`crates/pks-protocol 转发 pks_common::protocol_types（root src/protocol/request.rs 为 shim）`），后续路径完全一致。
这是**唯一**的序列化入口（JSON ⇄ 二进制内部表示）。

**SQL → DSQP 翻译**：`/sql` 入口经 `PksSqlRouter` 双路由——**简单语句/ DML** 的 SQL 文本经 `translate_statement_to_dsqp_with_schema`（`crates/pks-sql-compat/src/translator/`）翻译为 `DsqpOperation`，再套上 `DsqpRequest`；**复杂 SELECT**（`is_complex_statement` 判定，如多表 JOIN/聚合）直接走 DataFusion 计划执行，不进入 translator（`crates/pks-datafusion/src/router/route.rs:3880` 分支）。翻译层只做语法转换，不改变执行语义——SELECT/INSERT/UPDATE/DELETE 对应 DSQP 的 query/insert/update/delete。

**RESP 入口（第四协议面，plan43/47/56）**：除 MCP/DSQP/SQL 外，`crates/pks-resp` 提供 Redis 线协议（RESP2 + **RESP3**，BATCH-107：HELLO 3 协商切专属帧型，RESP2 官方降级）入口——独立二进制 `pks-resp-server`（默认 127.0.0.1:7639，ephemeral 模式 µs 级启动、关闭即丢；`PKS_RESP_EPHEMERAL=0` + `PKS_DATA_DIR` **同时设置**才走 bitcask 持久化，重启恢复数据 + TTL 索引重建，大 ZSet 走 PAX 快照三重校验）。命令面 126 个（string/hash/list/set/zset/TTL/server 六族，plan43 P2/P3），redis-cli/py-redis/Jedis 可直连。**maxmemory + 八种淘汰策略**（BATCH-108：`CONFIG SET maxmemory/maxmemory-policy` 真实生效，超限按策略整 key 淘汰，noeviction 回 OOM；`PKS_RESP_MAXMEMORY[_POLICY]` 启动配置；LRU/LFU 为真实 per-key 访问统计，BATCH-126）。**redis-rs 真实驱动验证通过**（BATCH-111：RESP3 协商/字符串/Hash/CONFIG/INFO）。结构层与 DSQP/SQL 同底（bitcask region 引擎），大结构有自己的加速层：

- **大 ZSet 三层**（plan56，2026-09-22 全落地）：member key O(1) 点写（plan47 W3）→ **分块有序表树缓存**（热路径，512/块块间严格有序，写侧位移单块化）→ **pax v5 物化表**（冷路径 zone map 剪枝，`PKS_RESP_PAX_DIR` 落盘 + 重启免建树，版本键+三重校验防陈旧快照）。对拍（@10万成员）：ZRANGEBYSCORE 29µs vs Redis 135µs（4.6x）、ZADD 29µs vs 115µs（4x）、pipe16 3.1µs vs 9.9µs——读写双轴反超。详见 [`plans/plan56-resp-big-zset-pax.md`](plans/plan56-resp-big-zset-pax.md)。
- **MGET 批量合并读**：offsets 按 region 分组单锁（ephemeral 下 N 次 writer 锁 → 每 region 1 次）+ TTL 惰性检查补齐。

**pgwire 入口（PostgreSQL 线协议面，plan43/47）**：`crates/pks-pgwire` 提供 PG 线协议服务器（独立二进制，默认端口另配）——`crates/pks-engine/src/builder/` 接线；SELECT 双路快路径（点查 fast_path vs 通用路径）+ Bind 参数化结构化下推（extended protocol 的 Bind 参数回填 AST）。对拍（pgbench，benches/reports/wire_compare_20261007.md v3/v7 轮）：**958.6 vs 930.2 TPS 反超 PG 原生**；extended 490→897 TPS（+83%）。**认证与加密**（BATCH-107）：cleartext 或 SCRAM-SHA-256（`--scram`）+ TLS（`tls` feature，SSLRequest 升级）。**二进制结果格式**（BATCH-111）：扩展协议 Bind 请求 binary 时按类型化二进制编码 DataRow（int/float/date/time/timestamp/numeric），RowDescription format 位与字节一致。**参数类型真推断**（BATCH-113）：`$N` 按比较语境查实体列类型申报 OID。**tokio-postgres 真实驱动验证通过**（BATCH-111/113）。

**mywire 入口（MySQL 线协议面，2026-10-06 立 crate）**：`crates/pks-mywire` 提供 MySQL 文本协议 + `mysql_native_password`/`caching_sha2` fast 认证 + SELECT 双路快路径，点查 ~13ms→2.9ms。**真 prepared**（BATCH-107：`?` AST 层类型化参数替换；BATCH-111：EXECUTE 结果按二进制行协议）。**TLS**（BATCH-107/111：`tls` feature，按配置宣告 CLIENT_SSL，SSLRequest 无应答字节直接握手；`PKS_MYWIRE_TLS_CERT/KEY`）。对拍：MySQL 线 3.2x/5.5x（durable/组提交口径，终账 v3）；Redis 线 0.31~0.40x 差距如实挂账（协议面持续优化中）。**mysql_async 真实驱动验证通过**（BATCH-111：prepared/TLS）。详见 roadmap v5.16 行。

**执行器分发**：`DsqpExecutor::execute`（`crates/pks-executor/src/dispatch/`）根据 `DsqpOperation` 的 `op` 字段智能路由到 65+ 内部实现。MCP 暴露 9 个高层操作，内部路由到最优实现：

| 分类 | MCP 操作 | 内部路由目标（示例） |
|:---|:---|---|
| 核心 | query, insert, update, delete | Select / Insert / Update / Delete / DropTable |
| 事务 | transact | Saga / Pipeline / Begin / Commit / Rollback |
| AI 记忆 | memory | Remember / Recall / Forget |
| 实时 | watch | Observe / Subscribe |
| 知识图谱 | graph | KgAddTriple / KgQuery / GraphAddEdge / GraphRAG* |
| 受控 | actuate | Actuate |

出口层：所有路径最终汇聚为 `DsqpResponse`，经入口层序列化返回客户端。这是**唯一**的序列化出口（二进制 ⇄ JSON/DSQP）。

**设计原则**：
- JSON 格式，AI Agent 可直接构造
- MCP 暴露 9 个高层操作，内部智能路由到最优实现
- 协议层验证 + 沙箱防护，防止注入攻击
- 入口/出口是唯二序列化边界，中间全链路二进制（详见 §3.1 二进制边界原则）

## 存储格式

存储分两层格式：**L0 热区用 bitcask 行记录**（写快、追加），**冷区用 PaxBlock 列块**（读快、零拷贝）。

```
L0 热区 — bitcask 行记录（帧布局：magic + payload + crc32 尾部校验）：
┌────────┬────────────┬─────────────────────────────────┬───────┐
│ magic  │ payload_len│ payload                         │ crc32 │
│ 4 bytes│ 4 bytes    │ N bytes                         │ 4 B   │
└────────┴────────────┴─────────────────────────────────┴───────┘
                                         ↑ 校验和在尾部（非首部）

payload 内部格式（Insert 记录）：
┌─────┬───────┬────────┬────────┬───────┬────────────┐
│ tag │ ns_id │ key_len│  key   │value_len│ value + expires_at │
│ 1B  │ 2B    │ 2B(u16)│ N bytes│ 4B   │ N bytes + 8B      │
└─────┴───────┴────────┴────────┴───────┴────────────────────┘
tag bit 7 (0x80) = 已加密
（TTL 不用 tag 位，用独立的 expires_at:8 字段）
value 是 CompactValue 自描述二进制（非 JSON）

冷区 — PaxBlock 列块（每块 1024 行（另有 adaptive_block_size 自适应），写时行旋转生成，源码 pax_blocks/block.rs）：
┌─────────────┬──────────────────────┬───────────────┬──────────────┐
│ keys[i64]×N │ columns[列0..列M]    │ deleted[N]    │ bloom(可选)  │
│ 主键数组     │ 每列一个 ColumnBlock  │ 删除标记位图  │ 块级布隆过滤 │
└─────────────┴──────────────────────┴───────────────┴──────────────┘

**盘上格式 = PAX v5（plan46 冻结，batch-1 落地）**。与内存 PaxBlock 的对应：

```
.pax 文件（v5）：
[头 40B：magic+version=5+num_blocks+num_columns+block_rows+block_bytes
 +reserved+seq u64（写代际，与 idx 配对）+flags]
[字段名表：[len u32][utf8] × num_columns]
[块帧 × num_blocks]：
  [crc32][block_len（自描述跳块）][row_count][keys i64×N]
  [deleted 位图 ⌈N/8⌉（删除信息唯一源）]
  [列帧 × num_columns]：
    [公共头 11B：enc_tag u8 + data_count + frame_len + phys + flags]
    [enc 特有字段][validity?（裸位图）][数据（裸）][zone_map 41B]
```

- 车道（enc_tag）：6 fixed / 7 var / 8 forbp / 9 dict / 10 FLOAT_XOR / 11 FSST / 12 VECTOR / 13 LIST / 14 STRUCT（batch-2/3/4 逐批落地）
- 旁车 `.pax.idx` v3：头 28B（seq/num_blocks/header_crc32）→ bloom 参数 → 基表（offset/block_len/key_min/key_max，bit31=overlaps）→ bloom 条目 → 列统计节（每列每块 null/distinct，LazyPaxSource 免解压聚合）
- 兼容：读侧支持 v4（32B 头）过渡至全量迁移完成，v<4 响亮报错走迁移工具；写入恒 v5
- 完整字节规格 = `docs/plans/plan46-pax-final-format.md`（**v1.12 冻结**；规格文档现行 v1.14——v1.13/v1.14 为封卷后勘误与消歧，不构成格式演进）；参考读侧 = `crates/pks-format`（零依赖，跨实现对拍锚）
★ 零拷贝：内存布局 = 磁盘布局 = 传输布局（无 Serialize），只在请求边界序列化
★ 列裁剪：读时只取目标列 + zone_map 跳过不匹配块，延迟物化。过滤+投影组合扫描（`scan_filtered_projected`）将投影下推到过滤路径——WHERE 过滤后命中的行只组装投影列，不读无关列（`pax_scan_filter.rs` ProjectionSpec + `select.rs` fetch_rows 调度）
★ 块级范围剪枝（plan30）：列直出路径 `scan_columns_pruned` 接收 DataFusion 下推的 RangeHint（provider 从 WHERE 谓词提取，范围算子声明 Inexact——谓词进 scan 但 FilterExec 保留过滤兜底），块 zone map 与区间交空则整块跳过不 gather。剪枝是提示不是承诺：多扫不算错，漏扫才是错。I64/F64 数值比、Decimal128 跨 scale rescale i128 精确比、Str 字典序（`YYYY-MM-DD` 定长日期字典序=时间序）、跨族保守放行（`utils/zone_map.rs`）。热区 buffer 尾块无 zone map 恒全量
```

### 二进制编解码边界

> **核心原则（§3.1 二进制边界原则的延伸）**：管道内部的数据表示转换是**二进制域内的格式变换**，
> 不是序列化边界。序列化边界只有入口（REQ）和出口（RSP）两处。

PKS-DB 在二进制管道内部使用 `CompactValue` 作为统一内部表示，避免反复 JSON 序列化/反序列化：

| 编解码点 | 位置 | 作用 | 是否序列化边界 |
|:---|:---|:---|:---|
| `encode_value_to_bytes` | `crates/pks-common/src/binary_codec/encoding.rs` | `CompactValue` → 字节数组（写入 bitcask / PaxBlock 前） | **否**（二进制域内） |
| `decode_value_from_bytes` | `crates/pks-common/src/binary_codec/decoding.rs` | 字节数组 → `CompactValue`（从 bitcask / PaxBlock 读出后） | **否**（二进制域内） |
| `encode_rows_binary` | `crates/pks-approx/src/approx_query_cache/cache.rs` | `[CompactValue]` → 紧凑字节（查询缓存序列化） | **否**（缓存内部格式） |
| `decode_rows_binary` | `crates/pks-approx/src/approx_query_cache/cache.rs` | 紧凑字节 → `[CompactValue]`（查询缓存反序列化） | **否**（缓存内部格式） |

**为什么需要 CompactValue**：
- JSON 是文本格式，解析慢、内存占用大、字段类型丢失
- `CompactValue` 是枚举（Null/Bool/I64/F64/String/SmallStr/...），固定内存布局，零拷贝转换
- 从入口 JSON 解析为 `DsqpRequest` 后，所有内部操作（executor → dispatch → storage）都用 `CompactValue`
- 只在出口 `DsqpResponse` 序列化时再转回 JSON

**编解码调用点示例（热区）**：
```
写入：用户 JSON → DsqpRequest → CompactValue → encode_value_to_bytes → bitcask region append
读取：bitcask region read → decode_value_from_bytes → CompactValue → DsqpResponse → 用户 JSON
```

**编解码调用点示例（冷区）**：
```
写入：CompactValue → encode_value_to_bytes → PaxBlock ColumnBlock（每列连续存储）
读取：PaxBlock ColumnBlock → decode_value_from_bytes → CompactValue → DsqpResponse → 用户 JSON
```

**与存储格式的关系**：
- bitcask 行记录（L0）的 `value` 字段就是 `encode_value_to_bytes` 的输出
- PaxBlock 列块（L1）的 `columns[列i]` 就是该列所有 `encode_value_to_bytes` 输出的连续排列
- 两者共用同一套 `CompactValue` 编解码，保证热区↔冷区旋转时无需转码
