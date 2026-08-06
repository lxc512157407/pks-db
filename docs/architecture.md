# 架构设计

## 核心问题

PKS-DB 是一个 **AI 原生嵌入式数据库**，需要同时满足：

1. **零部署**：嵌入式，不需要独立进程
2. **AI Agent 友好**：JSON 协议（DSQP），不用拼 SQL
3. **混合检索**：文本 + 向量 + 结构化，一个查询全覆盖
4. **信创合规**：SM4-GCM 国密加密

面对这些问题，我们选择**五层存储架构**。

## 五层架构

```
┌─────────────────────────────────────────────────┐
│  L5  DSQP Protocol  — 9 个 MCP 暴露操作，智能路由到 65+ 内部实现  │
├─────────────────────────────────────────────────┤
│  L4  Features       — Agent Memory / CRDT / Saga │
├─────────────────────────────────────────────────┤
│  L3  Search Engine  — BM25 + HNSW + RRF 混合     │
├─────────────────────────────────────────────────┤
│  L2  Index Layer    — Bloom / Zone Map / B-Tree   │
├─────────────────────────────────────────────────┤
│  L1  Storage Engine — PaxBackend (PAX 列存)        │
│       └ L0 热区: bitcask 行缓冲 (写快, 旋成列)     │
└─────────────────────────────────────────────────┘
```

### L1 — Storage Engine（存储引擎）

**真正的引擎是 PaxBackend（PAX 列存）**，不是 Bitcask。Bitcask 只是 PaxBackend 的 **L0 热区行缓冲**——一个常被误读为"独立 KV 引擎"的组件，实际是引擎内部的写入入口。

**两层分工**（源码 [`pax_backend/mod.rs:168`](../src/storage/pax_backend/mod.rs)）：
- **L0 热区 = Bitcask**：写入先落 bitcask region，**追加写快、立即可读**（durability + 热区可见同时达成）。`BitcaskBackend` 自身 `Sync`，直接持有不加外层 Mutex（否则会序列化所有写、摧毁多核扩展性）。
- **冷区 = PAX 列存**：后台观察 sealed region 热度，**冷区异步旋转成 PaxBlock**（`rotate_hot_to_cold`：行缓冲 → 一次性转置成列块 × N，~20µs，然后丢弃原行）。读时优先查 bitcask，miss 再走 pax 列存、只读目标列 + zone_map 跳过不匹配块（延迟物化）。
- **热区 ↔ 冷区双向**：写满/不再读 → 降级冷区；被读一次产生引用 → 升迁回热区（详见数据流图「热区↔冷区双向」）。

**WAL 在分布式入口，引擎层没有 WAL**。引擎层曾有过 `pax_wal` 模块，已删除（重复——入口 `GroupCommitWal` 已攒批，引擎层 WAL 是冗余）。现在 WAL 唯一在入口：分布式入口 `GroupCommitWal`（50ms 攒批窗口）；单节点入口的 bitcask region **本身就是 WAL**（log-structured，`regions.append` 写数据文件先于 `index.replace` 更新内存，append-before-index 即原子性）。这就是"单节点 = 分布式特例"：同一套骨架，单节点只是不做 Raft 复制。

**自研改进**：
- **真正的 Group Commit**：入口 `GroupCommitWal` 攒批（区别于 emdb 的 Group 退化为 OnEachFlush）
- **Region-ready 分区架构**：bitcask region 分片，支持水平扩展
- **ArcSwap 无锁 mmap 读取**：bitcask 热区读不阻塞写
- **PaxBlock 零拷贝**：冷区列块内存布局 = 磁盘布局 = 传输布局（无 Serialize，只在请求边界序列化）

**模块结构**：
- PaxBackend 引擎：[`pax_backend/`](../src/storage/pax_backend/) — `mod.rs`（引擎主体）/ `backend_impl.rs`（insert/update/delete）/ `pax_blocks.rs`（列块，旋转生成）/ `hot_region.rs`（热区 ref+TTL+EWMA）/ `wal_codec.rs`（WAL entry 编解码，替代已删 pax_wal）
- L0 热区缓冲：[`bitcask/engine/`](../src/storage/bitcask/engine/) — `mod.rs` / `insert.rs` / `get.rs` / `scan.rs` / `direct_scan.rs` / `namespace_mgmt.rs`
- 冷区后端可插拔：[`pax_backend/`](../src/storage/pax_backend/) 的 `BlockPersistence`（LocalFile 默认 / object-store / RPC 存算分离）

**不选什么**：B-Tree 原地更新（写放大严重）、LSM-Tree（compaction 开销大）、独立 KV 引擎当存储层（bitcask 做行写入口够用，但查询要列存——故 PAX）。

## 请求数据流与三日志体系

> **这条线必须先理顺**——历史上绝大多数"数据安全/崩溃丢数据"的审核反复绕回的根因，
> 都是把三条**完全不同**的日志线搅在一起讨论。审核任何数据安全问题时，**第一步必须先
> 分清讨论的是访问记录、WAL、还是审计日志**（详见 [AUDIT-SOP](AUDIT-SOP.md)「三日志铁律」）。

### 完整数据流

一个写请求从客户端到落盘，经过 ①~⑤。**关键：WAL 在 ④ 就分流——批量 vs 并发**。批量（数量已知，一次 N 行）**根本不进攒批窗口**：直接组装、组装好就写（本就齐了，等窗口纯属拖时间）。并发（N 个单写撞进 30~50ms group commit 窗口）才进 ⑤ 攒批，并在**窗口等待的空闲里异步提前拼列**（提前组装）。窗口关闭（`on_batch`）时手里已有两份：行数组 + 投机拼好的列；达到列写阈值就直接用这列（命中，白捡），未达阈值就用行写同时丢掉投机列（未中，但那是死时间里做的，不亏）。钩子的输出 = 节点边界：节点接到的**永远是批量**（数量多少而已），节点内不再攒、不再等窗口，直接判断行写还是列写。全链路有插桩钩子（虚框），用于调试和性能排查：

```mermaid
flowchart TD
    REQ["① 客户端请求<br/>并发(一个个来 N 次) / 批量(一次 N 行)"]
    ACCESS["② 访问记录 AuditLogManager<br/>★凡到即记(含认证失败/权限拒绝)"]
    GATE{"③ SM9 认证 + 权限闸门<br/>没过直接拒<br/>钩子: before_gate(可短路)"}
    WAL["④ WAL 写日志 — 原子落盘(崩溃不丢)<br/>= 权限的写记录<br/>★此处分流: 批量 or 并发<br/>钩子: after_wal"]
    DECB{"批量?<br/>(数量已知)"}
    FAST["批量快路径<br/>直接组装, 组装好就写<br/>★不经攒批窗口(本就齐了, 等什么)"]
    WIN["⑤ 并发攒批窗口 30~50ms<br/>逐条来 → 行数组<br/>同时 异步投机拼列(提前组装)<br/>钩子: before_batch / on_batch / after_batch<br/>多节点 on_batch 发 Raft flow, 单节点跳过"]
    HOT["热区注册 — after_wal 钩子(和WAL同级)<br/>★写入瞬间注册, 读路径直接命中不穿透<br/>淘汰: TTL + 引用计数 (EWMA 热度预测)"]
    ACAP["审计取值 — after_wal 钩子(同步)<br/>★此刻数据未覆盖, 读Old+组New<br/>组装好的记录扔异步队列"]

    subgraph NODE["节点内 (接到的永远是批量,直接处理无需等待)"]
        direction TB
        BNODE["── before_node ──<br/>Leader+Follower都触发(观测/计时起点)"]
        DEC{"这批达到列写阈值?"}
        COL["达到 → 列写 PAX<br/>(批量=直接组装 / 并发=投机拼的列, 命中白捡)"]
        ROW["未达 → 行写旋转<br/>并发还要丢掉投机列(未中, 死时间里白做不亏)<br/>(行缓冲→转置成列)"]
        COLD["冷区 — 可插拔, 异步写<br/>本地盘 / 远程机器 / 对象存储"]
        AUDIT["审计落盘 — 冷区层异步(WORM)<br/>★不阻塞主路径 + SM3 哈希链防篡改<br/>只写不删, retention_days 归档"]
        ANODE["── after_node ──<br/>Leader+Follower都触发(观测/计时终点)"]
    end

    REQ --> ACCESS --> GATE
    GATE -- "权限通过" --> WAL
    WAL --> DECB
    WAL -->|"after_wal"| HOT
    WAL -->|"after_wal"| ACAP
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
    COLD --> ANODE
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
    class REQ reqNode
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
    class COLD coldNode
```

**为什么攒批是钩子、且在节点外**：WAL 的 after 钩子（现源码名 `on_batch_flushed`，[`wal_hook.rs:37`](../src/distributed/wal_hook.rs)；统一钩子 trait 后叫 `on_batch`）在 WAL flush 后触发，接收的是已攒成批的 `&[WalEntry]`，做的就是"攒批 + Raft flow 复制"。把攒批抽象成这个钩子，意味着**节点接到的永远是批量**——节点设计因此简化：只管处理批量（判行写/列写），不再自己收集、不再等窗口。**批量根本不触发这个钩子**（数量已知，直接组装写，不经窗口）；只有并发走 ⑤。多节点的 Raft flow 也是钩子的一部分（攒成批后一次性复制，比逐条复制高效）；单节点这个 flow 被跳过，只攒批——这就是"单节点=分布式特例"：同一套骨架，单节点只是少了 flow 复制。

**批量直接写、并发提前组装（投机列拼装）**：WAL 在 ④ 就知道这批是**批量**还是**并发**——这是后续路径的分水岭，画成和"判列写阈值"一样的判断框（`批量?`）。

- **批量（数量已知，一次 N 行）→ 快路径，根本不进攒批窗口**。数量一开始就知道，没有窗口要等、没有要攒的——经窗口纯属拖时间。闸门一过，直接判阈值、组装、写。
- **并发（N 个单写撞进 30~50ms 窗口）→ 进窗口，且在等待的空闲里异步提前拼列（提前组装 / speculative column build）**。每来一条同时做两件事：累进行数组 + 异步拼进列格式。窗口关闭（`on_batch`）时手里已有**两份**：行数组（确定的）+ 投机拼好的列（可能有用可能没用）。然后判阈值——
  - **达到列写阈值** → 投机命中，列直接用，拼装成本白捡。
  - **未达阈值** → 投机未中，用行写旋转，同时丢掉投机列。

为什么这是净赚：拼列的活塞进**本来就在死等的 group commit 窗口**里，不是额外开销。命中=白赚一段拼装时间；未中=窗口本就是死的，丢掉的是死时间里的产物，不拖慢主路径。经典的 speculative execution。**批量不投机**——数量一开始就知道，拼完窗口多半还没关，投机的期望收益低。

**全链路插桩钩子（用于调试和性能排查）**：每个环节都 `before_x`/`after_x` 成对，默认全 noop，可随时加探针——

- ③ 闸门：`before_gate`（可短路，拒绝就不进 WAL）/ `after_gate`
- ④ WAL：`before_wal` / `after_wal`（热区注册、审计取值挂这）
- ⑤ 攒批：`before_batch` / `on_batch`（攒批执行，多节点发 Raft flow，可失败返回 `Result`，**不是观测点故不成对**）/ `after_batch`
- 节点：`before_node` / `after_node`，**Leader 和每个 Follower 都触发**（所以"好多节点"都有观测点），打点计时、记录每批耗时

图中虚框 `before_node` / `after_node` 是节点前/后的观测点。要测"闸门到节点总延迟"就 `before_gate` + `after_node`，不用改 trait。命名一律 `before_x`/`after_x`（动词在前），禁 `x_before`/`x_after`——IDE 里输入 `before_`/`after_` 即列出全部前后置钩子。详见下节「钩子体系」。

**热区注册提到 WAL 同级（性能关键）**：热区注册做成 `after_wal` 钩子，和 WAL/攒批钩子在同一层（④~⑤），**写入瞬间就注册进热区**。读路径直接命中热区内存，不用往下穿透到 PaxBackend 引擎层。当前实现里热区注册在 PaxBackend 深处（[`pax_backend/backend_impl.rs:180`](../src/storage/pax_backend/backend_impl.rs) 等每个 insert/update/delete 内部），读要穿透好几层——提上来后路径变浅、更快。这也统一了热区和 WAL 的生命周期：WAL 落盘的瞬间热区就生效，两者不再错位。

**热区↔冷区双向（升迁 + 降级）**：热区不是只进不出的单向漏斗，它和冷区是一对对称的缓存层级——
- **降级（HOT → COLD）**：TTL 到 + 无访问 → 淘汰到冷区。写得多、不再读的数据下沉。
- **升迁（COLD → HOT）**：冷区被**读一次**就产生引用（ref）→ 立即搬进热区内存。因为已经有引用、不搬白不搬，下次读直接命中热区不必再穿透到冷区。读路径填缓存，和写路径注册热区（`after_wal`）共同维持热区的"常驻可用"。

这一升一降是标准缓存的 promotion/demotion。没有升迁，冷区数据读完就丢、下次还得穿透；有了升迁，热区自我维持热度，读路径越走越快。

**审计日志：同步取值（after_wal 钩子）+ 异步落盘（冷区层）**：审计要记 Old/New Value，但"读旧值"必须在数据被覆盖**之前**完成——这是同步的，否则旧值没了。所以审计拆成两步，都用钩子实现：
- **同步取值（`after_wal` 钩子）**：WAL 刚写完、数据**还没被 apply 覆盖**的瞬间，钩子读 Old Value（现成的 `get` 机制）+ 组装 New Value → 成审计记录。这个时机天然正确（旧值一定在原位），解决了"begin_ts 时刻旧值 ≠ 实际被覆盖值"的并发难题。
- **异步落盘（冷区层 WORM）**：组装好的记录扔进异步队列，冷区层 WORM 落盘 + SM3 哈希链。主路径不等，不影响写性能。

关键：**坑都被钩子挂载点化解了**——insert 无旧值记 NULL；时机问题 = after_wal 的位置（WAL 已记、数据未覆盖）；加密明文/密文 = 钩子内部决策（不污染主路径）。这正是"抽成 trait、用钩子实现"的价值：关注点局部化，主路径只管触发钩子。

### 三条日志线（必须分清）

| 线 | 是什么 | 记什么 | 边界 | 失败请求记吗 | 用途 |
|:---|:---|:---|:---|:---|:---|
| **访问记录** | `AuditLogManager` / `record_query` | 谁/何时/调了什么/耗时/成功否 | ②（凡到即记，认证之前） | **记**（含认证失败/权限拒绝） | 运维排查 + 合规追溯 |
| **WAL（写日志）** | 入口 GroupCommitWal（分布式）/ 单节点 bitcask region（append-before-index） | 原子化的写动作 | ④（认证后、分流前；写被接受才进） | **不记**（没进 = 没被授权） | 崩溃恢复 redo，原子性承诺 |
| **审计日志** | 独立模块（信创合规） | Old/New Value + 影响行 + 操作人 | ④b（数据实际变更） | 只记真正改了值的 | 等保/合规，WORM，SM3 链 |

**核心区分（每条都踩过坑）**：

1. **访问记录 ≠ WAL**：访问记录（②）挂在认证**之前**——凡到达的请求都记，包括认证失败、权限被拒的；WAL（④）紧挂在认证（③）**之后**、攒批分流**之前**——只记被系统接受的写。把访问记录放在认证后就毁了这条边界（会退化成"只记通过的"，和 WAL 没区别）。访问记录无原子性保证，崩溃可能丢；WAL 进入即承诺落盘。

2. **WAL ≠ 审计日志**：WAL 记的是"写动作"（redo 用，崩溃重放），**不含 Old Value**（WAL 写之前旧值还在原位，不需要记）。审计日志记的是"值变更"（Old→New），是合规证据。两者挂在同一层（④）但是**两个模块**（WAL ④ / 审计 ④b），不能合并。

3. **WAL 是"权限的写记录"，且在攒批分流之前**：进入 WAL = 这个写被系统接受并承诺持久化。被拒绝的请求（权限不过、新鲜度过期）根本到不了 WAL——它们只在访问记录里留一条"被拒"。**攒批（30ms 窗口）和阈值分流（列写/行写）发生在 WAL 之后**，是落冷区的性能优化，不影响原子性（已经进了 WAL，崩溃不丢）；不要把攒批塞到 WAL 前，那会让多个并发写在落盘前无保护地等窗口。

4. **单节点 = 分布式特例**：单节点也走 WAL 路径（bitcask data file 即 WAL，log-structured，`regions.append` 写数据文件先于 `index.replace` 更新内存），只是不做 Raft 复制。原子性保证来自 append-before-index，不依赖多节点。

### 审计日志的合规红线

审计日志（信创/等保要求）与访问记录/WAL 完全不同，必须满足：

- **WORM（Write Once Read Many）**：只写不删，运行时无 DELETE/TRUNCATE 命令（连 super_admin 都不能删）
- **防篡改**：SM3 哈希链（每条含前一条 hash），断裂即告警
- **记值变更**：Old Value + New Value + 影响行数 + 实际条件 + 操作人
- **生命周期**：不靠运行时 DELETE，靠 `pks.toml` 配置 `audit.retention_days`（如 180 天）+ 后台归档/轮转

> 这是 Plan 23 S23.5 的范围（数据审计层），与当前 SM9 认证接线是独立的规划项。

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
| CRDT | ICLP'26 | 多副本无冲突合并 |
| Saga | Garcia-Molina (1987) | 跨表事务编排 |
| Pipeline | — | 多步骤工作流 |
| Sandbox | — | 操作白名单 + 表级权限 |
| TTL | — | 数据自动过期 |
| Adaptive Cache | LITune (SIGMOD'25) | 智能缓存淘汰 |
| Learned Index | LAI (SIGMOD'25) | 自适应索引推荐 |

### L5 — DSQP Protocol（查询协议）

**9 个 MCP 暴露的操作**，智能路由到 65+ 内部实现：

| 分类 | MCP 操作 | 内部路由目标（示例） |
|:---|:---|---|
| 核心 | query, insert, update, delete | Select / Insert / Update / Delete / DropTable |
| 事务 | transact | Saga / Pipeline / Begin / Commit / Rollback |
| AI 记忆 | memory | Remember / Recall / Forget |
| 实时 | watch | Observe / Subscribe |
| 知识图谱 | graph | KgAddTriple / KgQuery / GraphAddEdge / GraphRAG* |
| 受控 | actuate | Actuate |

**设计原则**：
- JSON 格式，AI Agent 可直接构造
- MCP 暴露 9 个高层操作，内部智能路由到最优实现
- 协议层验证 + 沙箱防护，防止注入攻击

## 存储格式

存储分两层格式：**L0 热区用 bitcask 行记录**（写快、追加），**冷区用 PaxBlock 列块**（读快、零拷贝）。

```
L0 热区 — bitcask 行记录：
┌──────────┬────────┬──────────┬─────────┬────────┐
│ checksum │ key_len│ value_len│  key    │ value  │
│  4 bytes │ 4 bytes│  4 bytes │ N bytes │ N bytes│
└──────────┴────────┴──────────┴─────────┴────────┘

Value 内部格式（带 tag 字节）：
┌─────┬──────────────────────────────┐
│ tag │        JSON payload          │
│ 1B  │         N bytes              │
└─────┴──────────────────────────────┘
tag bit 7 (0x80) = 已加密
tag bit 6 (0x40) = 有 TTL

冷区 — PaxBlock 列块（每块 1024 行，写时行旋转生成，源码 pax_blocks.rs:148）：
┌─────────────┬──────────────────────┬───────────────┬──────────────┐
│ keys[i64]×N │ columns[列0..列M]    │ deleted[N]    │ bloom(可选)  │
│ 主键数组     │ 每列一个 ColumnBlock  │ 删除标记位图  │ 块级布隆过滤 │
└─────────────┴──────────────────────┴───────────────┴──────────────┘
★ 零拷贝：内存布局 = 磁盘布局 = 传输布局（无 Serialize），只在请求边界序列化
★ 列裁剪：读时只取目标列 + zone_map 跳过不匹配块，延迟物化
```
