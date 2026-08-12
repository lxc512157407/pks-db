# 专利技术交底书：一种统一 MCP/JSON-RPC/SQL 三层入口的数据库查询协议及抽象方法

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种统一 MCP 传输层、JSON-RPC 消息层与 SQL 语义层的数据库查询协议及抽象方法**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

AI Agent 与数据库交互面临**三层割裂**问题：

1. **传输层**：MCP（Model Context Protocol，Anthropic 2024）定义了 AI 如何连接到外部工具，但只解决"怎么连"，不解决"连上后做什么"。
2. **消息层**：JSON-RPC 定义了请求/响应格式，但它是通用 RPC 框架，不感知数据库操作语义。
3. **语义层**：SQL 是传统数据库查询语言，但 AI 生成 SQL 存在注入风险、语法学习成本高（100+ 关键字）、不同数据库语法差异大。

当前 AI 数据库访问的常见做法是：
- 让 AI 生成 SQL 文本 → 数据库解析执行（注入风险高、AI 正确率低）。
- 或者为 AI 单独封装一组 REST API（每个接口单独开发、维护成本高、无法覆盖复杂操作）。

**没有一种协议能在同一抽象层解决"AI 如何安全、低学习成本地描述对数据库的操作意图"。**

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| MCP | Anthropic, 2024 | AI 连接外部工具的传输协议（JSON-RPC over stdio/HTTP） | 仅传输层，不定义操作语义；数据库能力需各自实现 MCP Server |
| JSON-RPC | 2000s 标准 | 通用 RPC 框架，request/response/notification | 无领域语义，不感知数据库操作 |
| SQL | Codd, 1970 | 数据库查询语言 | 文本语法、注入风险、AI 学习成本高 |
| GraphQL | Facebook, 2015 | 强类型查询语言，需定义 Schema + Resolver | 需提前定义 Schema，不支持向量/图/实时订阅 |
| gRPC | Google, 2015 | 高性能 RPC，需 .proto 定义 | 强类型但静态，不支持 AI 动态发现 |
| Function Calling | OpenAI, 2023 | AI 描述函数调用的格式规范 | 仅调用规范，无数据库操作语义 |
| A2A | Google, 2025 | Agent 间协作协议 | Agent 通信层，不涉及数据库操作 |

**本发明关键差异**：在 MCP 传输层之上、数据库执行层之下，定义**独立的操作描述层 DSQP**。AI 发送统一的 `DsqpRequest`（包含 `operation` + `table` + 操作参数），数据库内部智能路由到最优执行路径。**入口/出口是唯二序列化边界**，中间全链路二进制，不经过反复 JSON 序列化。

---

## 项目实施过程

### 3.1 技术方案总览

本发明提供**三种入口、统一抽象、一条出口**的协议架构：

- **入口 1：`/mcp`** — MCP stdio 协议（AI Agent 原生，Claude/GPT 直接连接）。
- **入口 2：`/dsqp`** — HTTP JSON-RPC（DSQP 原生，通用 AI 应用调用）。
- **入口 3：`/sql`** — HTTP SQL 兼容入口（传统 DBA/BI 工具兼容）。

三条入口在 `DsqpRequest / DsqpOperation` 处归一，后续路径完全一致。这是**唯一的序列化入口**（JSON ⇄ 二进制内部表示）。

### 3.2 协议抽象层

#### 3.2.1 DsqpRequest — 统一请求结构

```rust
pub struct DsqpRequest {
    pub operation: DsqpOperation,  // query / insert / update / delete / transact / memory / watch / graph / actuate
    pub table: String,
    pub data: Option<JsonValue>,
    pub filters: Option<HashMap<String, FilterValue>>,
    pub select: Option<Vec<String>>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
    pub aggregate: Option<AggregateSpec>,
    pub vector: Option<Vec<f32>>,
    pub query_text: Option<String>,
    pub top_k: Option<usize>,
    pub ttl: Option<u64>,
    pub mode: Option<String>,  // e.g. "upsert"
    // ... 其他操作参数
}
```

#### 3.2.2 DsqpOperation — 9 个操作枚举

只定义 9 个操作，AI 零学习成本：

| 操作 | 一句话描述 | 对应 SQL |
|------|-----------|---------|
| `insert` | 往表里添加数据（含 upsert） | INSERT |
| `query` | 从表里取数据（统一入口，自动路由） | SELECT + 搜索 + 聚合 |
| `update` | 修改已有数据 | UPDATE |
| `delete` | 删除数据 | DELETE |
| `transact` | 批量操作，Saga/Pipeline 编排 | BEGIN/COMMIT |
| `memory` | AI 记住或回忆信息 | （AI Agent 专属） |
| `watch` | 监听数据变化，增量推送 | （实时数据流） |
| `graph` | 处理实体间关系 | 图查询 / 知识图谱 |
| `actuate` | 控制设备/触发动作 | （AI Agent 与系统交互） |

### 3.3 SQL 翻译层

`/sql` 入口的 SQL 文本经 `translate_statement_to_dsqp`（`src/sql_compat/translator.rs`）翻译为 `DsqpOperation`，再套上 `DsqpRequest`。

翻译层只做语法转换，不改变执行语义：
- `SELECT * FROM users WHERE age > 20` → `DsqpOperation::Query { table: "users", filters: {"age": {">": 20}} }`
- `INSERT INTO users ...` → `DsqpOperation::Insert { table: "users", data: {...} }`

### 3.4 执行器智能路由

`DsqpExecutor::execute`（`src/executor/dispatch.rs`）根据 `operation` 字段智能路由到 65+ 内部实现。`query` 操作内部再根据参数自动选择最优路径：

```
query 请求到达
  │
  ├── 有 query_text + 向量字段？ → 混合搜索（BM25 + HNSW + RRF）
  ├── 有 query_text？            → 全文搜索（BM25 + 中文分词）
  ├── 有 vector？               → 向量搜索（HNSW，O(logN)）
  ├── 有 aggregate？            → 聚合统计引擎
  ├── 数据量 > 100万行？        → PAX 列存扫描
  ├── 有主键精确匹配？          → Bitcask 点查（<5µs）
  └── 默认                      → Bitcask 全表扫描
```

### 3.5 二进制边界原则

本发明严格遵循**唯二序列化边界**原则：

- **入口**：`DsqpRequest` 从 JSON 解析为二进制内部表示（`CompactValue` 枚举）。
- **出口**：`DsqpResponse` 从二进制内部表示序列化回 JSON。
- **中间全链路**：WAL、bitcask、PaxBlock、列写、行写、磁盘写入，**全部是二进制数据**。不经过任何序列化/反序列化。

意义：处理函数可以插入到管道的**任意位置**，不需要关心序列化边界。审计、加密、监控等横切能力只需在二进制域内读取/修改数据，无需关心入口协议是 MCP、JSON-RPC 还是 SQL。

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `DsqpRequest` / `DsqpOperation` 定义 | `src/protocol/request.rs` | — | ✅ 已落地 |
| `/mcp` MCP stdio 入口 | `src/mcp/http.rs` | — | ✅ 已落地 |
| `/dsqp` HTTP JSON-RPC 入口 | `src/mcp/http.rs` | — | ✅ 已落地 |
| `/sql` HTTP SQL 入口 | `src/mcp/http.rs` | — | ✅ 已落地 |
| SQL → DSQP 翻译器 | `src/sql_compat/translator.rs` | — | ✅ 已落地 |
| `DsqpExecutor::execute` 智能路由 | `src/executor/dispatch.rs` | — | ✅ 已落地 |
| `query` 操作 6 路径自动路由 | `docs/dsqp.md §2.2` | 454-469 | ✅ 已设计 |
| 9 个操作完整文档 | `docs/dsqp.md` | 283-339 | ✅ 已落地 |
| 协议定位与对比 | `docs/dsqp.md` | 103-278 | ✅ 已设计 |
| 二进制编解码边界 | `docs/architecture.md` | 908-943 | ✅ 已落地 |

### 4.2 可运行演示

```sh
# DSQP 协议演示
cargo run --bin demo_dsqp --features "distributed,crypto-gm"
```

AI Agent 通过 MCP stdio 发送 `DsqpRequest`：
```json
{"operation":"query","table":"users","filters":{"age":{">":20}}}
```

数据库返回统一 `DsqpResponse`：
```json
{"status":"success","data":[{"name":"张三","age":25},...],"total":156}
```

### 4.3 协议栈图

```
┌─────────────────────────────────────────────────────────────┐
│                     AI Agent / 客户端                         │
└──────────────────────┬──────────────────────────────────────┘
                       │
         ┌─────────────┼─────────────┐
         │             │             │
         ▼             ▼             ▼
┌─────────────┐ ┌─────────────┐ ┌─────────────┐
│   /mcp       │ │   /dsqp      │ │   /sql       │
│  MCP stdio   │ │ HTTP JSON-  │ │  HTTP SQL   │
│  (AI 原生)   │ │   RPC       │ │  (兼容入口)  │
└──────┬──────┘ └──────┬──────┘ └──────┬──────┘
       │               │               │
       └───────────────┼───────────────┘
                       ▼
           ┌─────────────────────┐
           │  DsqpRequest        │
           │  (唯一序列化入口)    │
           └─────────┬───────────┘
                     │
                     ▼
           ┌─────────────────────┐
           │  DsqpExecutor       │
           │  (智能路由 65+ 实现) │
           └─────────┬───────────┘
                     │
           ┌─────────┴─────────┐
           │ 二进制管道         │
           │ (WAL/bitcask/Pax  │
           │  Block，无序列化)  │
           └─────────┬─────────┘
                     │
                     ▼
           ┌─────────────────────┐
           │  DsqpResponse       │
           │  (唯一序列化出口)    │
           └─────────────────────┘
```

**图 1**：DSQP 统一查询协议三层入口归一架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种统一多入口数据库查询协议方法，其特征在于，包括：

- **第一入口**：通过 Model Context Protocol（MCP）stdin/stdout 接收 AI Agent 发送的第一查询请求；
- **第二入口**：通过 HTTP JSON-RPC 接收第二查询请求；
- **第三入口**：通过 HTTP 接口接收 SQL 文本形式的第三查询请求；
- **统一抽象层**：将上述三种入口的请求统一抽象为包含操作类型、目标表及操作参数的内部请求结构；
- **智能路由层**：根据内部请求结构的操作类型和参数，自动选择最优执行路径，所述执行路径包括 Bitcask 点查、全文搜索、向量搜索、PAX 列存扫描或聚合统计中的一种；
- **唯二序列化边界**：仅在入口处将外部格式转换为二进制内部表示，在出口处将二进制内部表示转换回外部格式，中间数据处理链路全程无序列化操作。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述 SQL 文本通过翻译层转换为内部请求结构，翻译层仅做语法转换，不改变执行语义。
3. 根据权利要求 1，其特征在于，所述内部请求结构包含 9 种预定义操作类型，覆盖查询、写入、更新、删除、事务、AI 记忆、实时订阅、图操作和设备控制。
4. 根据权利要求 1，其特征在于，所述智能路由层对同一查询操作根据是否存在过滤条件、投影列、向量字段或聚合函数，自动在 Bitcask 行存热区和 PAX 列存冷区之间选择扫描路径。
5. 根据权利要求 1，其特征在于，所述二进制内部表示采用自描述枚举值，避免反复 JSON 序列化/反序列化，实现零拷贝转换。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
