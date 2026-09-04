# 专利技术交底书：一种数据库内核的 L0 钩子置于存储引擎之下的分层架构及唯二序列化边界方法

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种数据库内核的 L0 钩子置于存储引擎之下的分层架构及唯二序列化边界方法**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

传统数据库分层架构（如 ANSI/SPARC 三级模式结构、操作系统分层模型）通常将横切关注点（审计、加密、监控）放在**层之间**或**应用层**：

- **层间 AOP**：在数据层之上、应用层之下插入切面（如 Spring AOP 在 Service 层切 JDBC）。缺点是无法触达存储引擎内部的 WAL、bitcask、PaxBlock 等非 SQL 路径。
- **OS 级探针**：Linux `kprobes` / `tracepoints` 在系统调用层插桩。缺点是粒度太粗，不感知表名、key、操作类型。
- **数据库触发器**：SQL `BEFORE/AFTER` 仅在 SQL 解析层生效，无法覆盖 WAL replay、Raft apply、bitcask 行缓冲等内部路径。

此外，传统分层架构在**每层之间**都存在序列化/反序列化开销（SQL 文本 → 内部元组 → 页格式 → 磁盘格式），导致：
- 处理函数插入到任意位置时，必须关心序列化边界。
- 横切逻辑（审计、加密）需要在不同层分别处理不同格式，代码重复。

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| ANSI/SPARC 三级模式 | 1975 | 外模式/概念模式/内模式分层 | 无 L0 钩子层，无二进制边界原则 |
| Linux kernel 分层 | 1990s+ | 系统调用/内核/硬件分层 | OS 级，不感知数据库内部语义 |
| Spring AOP / AspectJ | Kiczales et al., 1997 | 应用层切面，before/after/around | 不触达存储引擎内部二进制管道 |
| PostgreSQL executor hooks | PostgreSQL, 2000s | C 函数指针插件 | 散落式 API，无统一 trait，仅在 SQL 执行器层 |
| SQL Server ESE | Microsoft, 2000s | 可扩展存储引擎 | 仅存储层插件，无全链路钩子 |

**本发明关键差异**：
1. **L0 Hook System 在存储引擎之下**：钩子层位于存储引擎（PaxBackend）之下，作为管道的"地基"而非"上层建筑"。所有写入路径（单节点/分布式、行写/列写）必须先经过钩子层才能到达存储层。
2. **唯二序列化边界**：入口（`DsqpRequest` JSON → 二进制）和出口（二进制 → `DsqpResponse` JSON）是仅有的两次序列化。中间 WAL、bitcask、PaxBlock、磁盘写入全部是二进制流。
3. **存储层作为抽象终点**：所有写入路径最终汇聚到 `PaxBackend`，通过可插拔后端（本地盘/对象存储/RPC）落地。存储层之上不感知持久化细节。

---

## 项目实施过程

### 3.1 技术方案总览

本发明提供一种**六层内核架构**，其特征在于：

- **L5 协议抽象层**：`/mcp`（MCP stdio）、`/dsqp`（HTTP JSON-RPC）、`/sql`（HTTP SQL）三条入口统一抽象为 `DsqpRequest` / `DsqpOperation`。
- **L4 特性层**：Agent Memory、CRDT、Saga、Pipeline 等高级功能。
- **L3 检索引擎层**：BM25 + HNSW + RRF 混合检索。
- **L2 索引层**：Bloom Filter、Zone Map、B-Tree Secondary Index。
- **L1 存储引擎层**：`PaxBackend`（PAX 列存 + Bitcask 行缓冲），是**唯一持久化层**。
- **L0 钩子系统层**：`PksHook` trait（10 挂载点）+ `HookRegistry`，位于存储引擎之下。

### 3.2 L0 Hook System 在存储引擎之下的反常规设计

传统设计将横切面放在层与层之间（如 AOP 在 Service 层切 DAO）。本发明将钩子系统放在**存储引擎之下**，原因：

1. **覆盖所有写入路径**：单节点（bitcask region append）、分布式（GroupCommitWal + Raft apply）、WAL replay（崩溃恢复）、Raft log apply（Follower）——所有这些路径都经过钩子层，不依赖上层是否 SQL。
2. **不感知序列化**：钩子层操作的是二进制 `WalEntry` / `CompactValue`，不关心入口是 MCP、JSON-RPC 还是 SQL。
3. **更早的短路能力**：`before_gate` 钩子在权限闸门处即可拒绝请求，连 WAL 都不进。这在传统层间 AOP 中不可能（AOP 在 DAO 层，权限已在 Controller 层处理完）。

### 3.3 唯二序列化边界原则

```
┌─────────────────────────────────────────────────────────────┐
│  L5  Protocol Abstraction — ★ 序列化边界：JSON ⇄ 二进制      │
├─────────────────────────────────────────────────────────────┤
│  L4  Features                                               │
├─────────────────────────────────────────────────────────────┤
│  L3  Search Engine                                          │
├─────────────────────────────────────────────────────────────┤
│  L2  Index Layer                                            │
├─────────────────────────────────────────────────────────────┤
│  L1  Storage Engine — PaxBackend                            │
│       └ L0 热区: bitcask 行缓冲                              │
├─────────────────────────────────────────────────────────────┤
│  L0  Hook System — ★ 序列化边界：二进制 ⇄ JSON               │
└─────────────────────────────────────────────────────────────┘
```

**入口边界**（`DsqpRequest`）：
- MCP stdio：JSON-RPC 2.0 消息 → `serde_json::from_str` → `DsqpRequest`。
- HTTP JSON-RPC：HTTP body → `serde_json::from_str` → `DsqpRequest`。
- HTTP SQL：SQL 文本 → `translate_statement_to_dsqp` → `DsqpOperation` → `DsqpRequest`。

**出口边界**（`DsqpResponse`）：
- `DsqpResponse` → `serde_json::to_string` → HTTP response / MCP notification。

**中间全链路**：
- WAL entry（binary）、bitcask frame（binary）、PaxBlock ColumnBlock（binary）、磁盘字节（binary）。
- 不经过任何 `serde_json` / `bincode` / `protobuf` 序列化。

**意义**：处理函数（审计、加密、监控）可以插入到管道的**任意位置**，不需要关心序列化边界。例如 `AuditValueHook::after_wal` 直接读取二进制 `CompactValue`，无需 JSON 解析。

### 3.4 存储层作为抽象终点

传统分层架构中，存储层只是"最底层"，上面还有缓存层、事务层、复制层。本发明将存储层定义为**抽象终点**：

- **所有写入路径汇聚**：单节点 bitcask append、分布式 GroupCommitWal + Raft apply、WAL replay、批量导入 `insert_many_typed`，最终都调用 `PaxBackend::insert_row` / `update_row` / `delete_row`。
- **可插拔后端**：`BlockPersistence` trait 四后端（`LocalFile` / `ObjectStore` / `Remote` / `SharedWal`），冷层持久化不绑定具体存储介质。
- **上层不感知持久化**：`DsqpExecutor`、`PksSqlRouter` 只持有 `Arc<dyn StorageBackend>`，不关心数据是落在本地 SSD 还是 S3。

### 3.5 L0~L5 六层与数据流的对应关系

```
REQ（JSON）
  │  ← 唯二序列化边界 #1：JSON → 二进制
  ▼
L5 DsqpRequest / DsqpOperation
  │
L4 Features（Agent Memory / Saga / CRDT）
  │
L3 Search Engine（BM25 / HNSW / RRF）
  │
L2 Index（Bloom / ZoneMap / B-Tree）
  │
L1 Storage Engine（PaxBackend + bitcask L0）
  │   ← 存储层：抽象终点，唯一持久化层
  ▼
L0 Hook System（PksHook 10 挂载点）
  │   ← 横切面：审计/加密/监控/热区/CDC 挂在管道上
  ▼
WAL / bitcask region / PaxBlock（binary）
  │
  ▼
RSP（JSON）
  │  ← 唯二序列化边界 #2：二进制 → JSON
  ▼
```

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| 六层架构定义 | `docs/architecture.md` | 107-129 | ✅ 已设计 |
| 二进制边界原则 | `docs/architecture.md` | 23-33 | ✅ 已设计 |
| L0 Hook System 位置 | `docs/architecture.md` | 125-128 | ✅ 已设计 |
| L1 Storage Engine 唯一持久化 | `docs/architecture.md` | 56-57 | ✅ 已设计 |
| PksHook trait + 10 挂载点 | `src/hooks/mod.rs` | 192-251 | ✅ 已落地 |
| HookRegistry 执行器 | `src/hooks/mod.rs` | 259-395 | ✅ 已落地 |
| 9 个插件实现（首批，现 17 个） | `src/hooks/adapters/`（按插件分文件） | — | ✅ 已落地 |
| DsqpRequest / DsqpResponse | `src/protocol/request.rs` | — | ✅ 已落地 |
| PaxBackend 双层存储 | `src/storage/pax_backend/mod.rs` | 170-176 | ✅ 已落地 |
| CompactValue 二进制编解码 | `src/storage/binary_codec/` | — | ✅ 已落地 |
| BlockPersistence 可插拔后端 | `src/storage/tiered_store/backends/` | — | ✅ 已落地 |

### 4.2 架构图

```
┌─────────────────────────────────────────────────────────────┐
│  L5  Protocol — /mcp / /dsqp / /sql                          │
│       ★ 序列化边界：JSON ⇄ 二进制                              │
├─────────────────────────────────────────────────────────────┤
│  L4  Features — Agent Memory / CRDT / Saga / Pipeline       │
├─────────────────────────────────────────────────────────────┤
│  L3  Search — BM25 + HNSW + RRF 混合检索                     │
├─────────────────────────────────────────────────────────────┤
│  L2  Index — Bloom / ZoneMap / B-Tree                        │
├─────────────────────────────────────────────────────────────┤
│  L1  Storage — PaxBackend (PAX 列存)                         │
│       └ L0 热区: bitcask 行缓冲                               │
├─────────────────────────────────────────────────────────────┤
│  L0  Hook System — PksHook 10 挂载点                          │
│       — 审计/热区/加密/监控 均横向插入                        │
└─────────────────────────────────────────────────────────────┘

关键：L0 Hook System 在 L1 Storage Engine 之下（而非之上），
所有写入路径必须先经过钩子层才能到达存储层。
唯二序列化边界在 L5 入口和出口，中间全链路二进制。
```

**图 1**：L0~L5 六层架构及 Hook System 位置图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种数据库内核分层架构，其特征在于，包括：

- **协议抽象层**：将多种外部入口协议统一抽象为内部请求结构，所述多种外部入口协议包括 MCP stdio、HTTP JSON-RPC 和 HTTP SQL；
- **特性层**：提供 Agent Memory、CRDT、Saga 和 Pipeline 高级功能；
- **检索引擎层**：提供 BM25 全文检索、HNSW 向量检索和 RRF 混合融合；
- **索引层**：提供 Bloom Filter、Zone Map 和 B-Tree 二级索引；
- **存储引擎层**：采用 PAX 列存格式作为唯一持久化层，内部包含 Bitcask 行缓冲区作为热区；
- **钩子系统层**：位于存储引擎层之下，定义至少 7 个挂载点的统一 Hook trait，所述挂载点对应二进制处理管道的 WAL 前后、闸门前后、攒批前后和节点 apply 前后；
- **唯二序列化边界**：仅在协议抽象层的入口处将外部格式转换为二进制内部表示，在出口处将二进制内部表示转换回外部格式，中间各层之间无序列化操作。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述钩子系统层的挂载点在认证之前触发访问记录，在权限闸门前触发短路拒绝，在 WAL 持久化后、状态机 apply 前触发热区注册和审计取值。
3. 根据权利要求 1，其特征在于，所述存储引擎层作为抽象终点，所有写入路径无论单节点或分布式、行写或列写，最终汇聚到同一组 `insert_row` / `update_row` / `delete_row` 方法。
4. 根据权利要求 1，其特征在于，所述唯二序列化边界使得横切逻辑在二进制域内操作 `CompactValue` 枚举，无需关心入口协议是 MCP、JSON-RPC 还是 SQL。
5. 根据权利要求 1，其特征在于，所述钩子系统层的节点前后挂载点在 Leader 和 Follower 均触发，用于观测和一致性维护。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
