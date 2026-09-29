# DSQP 协议规范

**DSQP**（Declarative System Query Protocol，声明式系统查询协议）— AI Agent 与系统交互的结构化协议

> 版本：v1.6  
> 状态：草案（Draft）  
> 日期：2026-08-25

---

## 快速开始（3 分钟理解 DSQP）

**完整对话流程**：从用户自然语言到 DSQP 请求再到响应。

```
用户："帮我查北京的活跃用户，只要名字和年龄，前10条"

    ↓ AI 理解用户意图

AI 通过 MCP 调用 PKS-DB：
  1. resources/read "pks://schema" → 看到 users 表有 name/age/city/status 字段
  2. 构造 DSQP 请求：
     {
       "operation": "query",
       "table": "users",
       "select": ["name", "age"],
       "filters": {"city": "北京", "status": "active"},
       "page": 1,
       "page_size": 10
     }

    ↓ 数据库执行

响应：
  {
    "status": "success",
    "data": [
      {"name": "张三", "age": 25},
      {"name": "李四", "age": 30},
      ...
    ],
    "total": 156,
    "page": 1,
    "page_size": 10,
    "has_more": true  ← 是否还有更多数据，翻页时 page+1 即可
  }

    ↓ AI 看到结果，回复用户

AI："北京共有 156 位活跃用户，前 10 位如下：张三（25岁）、李四（30岁）...
    需要查看更多吗？"
```

**AI 做了什么？** 选了 9 个数据操作中的 `query`，用了点号格式的 select/filters，指定了 page_size。
**AI 没有做什么？** 没有写 SQL、没有选引擎、没有写 JOIN、没有担心注入。
**结果**：一次交互，零错误，完整数据。

> 这就是 DSQP 的全部思想：**AI 只描述意图，系统负责执行。**

---

## 一、DSQP 是什么？

### 1.1 一句话解释

DSQP 是一种用 **JSON 结构**描述操作意图的标准协议，让 AI Agent（如 Claude、GPT）和应用程序能够安全、简单地**与数据系统交互**——包括查询、写入、实时订阅、控制设备、触发服务，**用一套 JSON 替代 SQL + REST API + MQTT**。

### 1.2 为什么需要 DSQP？

**传统方式**（AI 生成 SQL）：

```
用户："帮我查年龄大于20的用户"

AI 生成：SELECT * FROM users WHERE age > 20

问题：
  ⚠️ AI 可能生成危险 SQL（如 DROP TABLE）
  ⚠️ SQL 注入风险（字符串拼接）
  ⚠️ 不同数据库语法不同（MySQL/PostgreSQL/达梦）
  ⚠️ AI 需要学习 SQL 语法
  ⚠️ 无法在协议层验证操作合法性
```

**DSQP 方式**（AI 生成结构化 JSON）：

```
用户："帮我查年龄大于20的用户"

AI 生成：
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {">": 20}}
}

优势：
  ✅ AI 只需掌握 9 个数据操作（vs SQL 上百个关键字）
  ✅ JSON 结构无法注入（没有字符串拼接）
  ✅ 数学运算符（>/≥/</≤），全球通用，AI 零学习成本
  ✅ 协议层可验证操作合法性
  ✅ 数据库无关（同一套 JSON 适配所有数据库）
  ✅ AI 首次正确率 ~99.5%，修正后 ~99.9%
```

### 1.3 DSQP 与 MCP 的关系

```
┌──────────────────────────────────────────────────┐
│                    AI Agent                       │
│         （Claude / GPT / Gemini 等）               │
└──────────────────────┬───────────────────────────┘
                       │
                       │ MCP 协议（连接层）
                       │ "怎么连到数据库"
                       ▼
┌──────────────────────────────────────────────────┐
│              MCP Server（DSQP 入口）               │
│                                                   │
│  AI 通过 MCP 的 tools/call 发送 DSQP JSON         │
│                                                   │
│  MCP 是传输协议（类似 USB-C），负责连接             │
│  DSQP 是查询协议（类似 SQL），负责描述操作          │
└──────────────────────┬───────────────────────────┘
                       │
                       │ DSQP JSON
                       ▼
┌──────────────────────────────────────────────────┐
│              数据库引擎（智能路由）                  │
│  自动选择最优执行路径，AI 不需要知道底层细节         │
└──────────────────────────────────────────────────┘
```

**简单说**：MCP 管"怎么连"，DSQP 管"怎么查"。两者互补，不冲突。

### 1.4 DSQP 不是什么——与现有方案的对比

DSQP 不是又一种 SQL，不是重复造轮子。以下是和现有主流协议的对比：

#### 功能对比

| 能力 | SQL | GraphQL | MongoDB Query | REST API | MQTT | **DSQP** | AI 学习成本 |
|------|-----|---------|---------------|----------|------|----------|-----------|
| 数据查询 | ✅ | ✅ | ✅ | ✅ | ❌ | ✅ | SQL:高 GraphQL:高 **DSQP:极低** |
| 数据写入 | ✅ | ✅（mutation） | ✅ | ✅ | ❌ | ✅ | 同上 |
| 全文搜索 | ✅（扩展） | ❌ | ✅ | ❌ | ❌ | ✅（内置） | |
| 向量搜索 | ❌ | ❌ | ❌ | ❌ | ❌ | ✅（内置） | |
| 图/知识图谱 | ❌ | ✅（图遍历） | ❌ | ❌ | ❌ | ✅（内置） | |
| 实时订阅 | ❌ | ✅（Subscription） | ✅（Change Stream） | ❌（需 WebSocket） | ✅ | ✅（watch） | |
| 控制设备 | ❌ | ❌ | ❌ | ✅ | ✅ | ✅（actuate） | |
| 调用外部服务 | ❌ | ❌ | ❌ | ✅ | ❌ | ✅（actuate） | |
| 事务编排（Saga） | ❌ | ❌ | ❌ | ❌ | ❌ | ✅（transact） | |
| AI Agent 原生 | ❌ | ❌ | ❌ | ❌ | ❌ | ✅（9 个数据操作） | |
| 无注入风险 | ❌ | ✅ | ✅ | ✅ | ✅ | ✅ | |
| 数据库无关 | ❌ | ✅ | ✅ | ✅ | ✅ | ✅ | |
| 协议层验证 | ❌ | ✅（schema） | ❌ | ✅（OpenAPI） | ❌ | ✅ | |
| **AI 掌握所需关键字/操作数** | **100+** | **30+** | **20+** | **每个API不同** | **10+** | **9** | **DSQP最低** |

#### 核心差异

**DSQP vs SQL**：
```
SQL：   "SELECT * FROM users WHERE age > 20"         → 只能查数据库，AI 生成有注入风险
DSQP：  {"operation":"query","table":"users","filters":{"age":{">":20}}}
        → JSON 结构无注入，且不局限于数据库
```

**DSQP vs GraphQL**：
```
GraphQL：需要定义 Schema、Resolver、Mutation、Subscription，学习成本高
         AI 需要学习 GraphQL 类型系统和查询语法
DSQP：   9 个数据操作 + JSON 参数，AI 零学习成本
         内置智能路由，不需要手动选择查询策略
```

**DSQP vs REST API**：
```
REST：  GET /users?age_gt=20     → 每个 API 都需要单独开发
        POST /orders             → 不同接口有不同参数格式
        GET /users/1/orders      → 路由规则不统一
DSQP：  统一的 JSON 格式描述所有操作
        不需要开发接口，直接通过表名 + 操作类型描述意图
        一套格式覆盖增删改查 + 订阅 + 控制设备
```

**DSQP vs MongoDB Query**：
```
MongoDB：{"age": {"$gt": 20}}     → 只能操作 MongoDB
DSQP：   {"operation":"query","table":"users","filters":{"age":{">":20}}}
         → 数据库无关（PKS-DB/PostgreSQL/达梦/人大金仓）
         → 且支持向量搜索、图操作、设备控制（MongoDB 不支持）
```

#### 一句话总结

| 协议 | 一句话定位 |
|------|-----------|
| SQL | 数据库查询语言（只管数据库） |
| GraphQL | API 查询语言（需要开发 Resolver） |
| REST API | HTTP 接口规范（每个接口单独开发） |
| MQTT | 物联网消息协议（只管消息推送） |
| MongoDB Query | MongoDB 专属查询语言（绑定数据库） |
| **DSQP** | **AI Agent 与系统交互的统一协议（一套 JSON 搞定数据+设备+服务）** |

**DSQP 不是要取代 SQL，而是 SQL + REST API + MQTT 的统一声明层。** SQL 管数据库，REST API 管服务调用，MQTT 管设备通信——DSQP 用一套 JSON 格式统一了这三者，让 AI Agent 不需要学习三种不同的协议。

#### 与 AI 领域协议的对比

有人会问："我们已经有 MCP 了，已经有 A2A 了，已经有 Function Calling 了，DSQP 有什么用？"

**它们和 DSQP 完全不在同一个层面**：

```
┌─────────────────────────────────────────────────────────────┐
│                    AI Agent                                  │
│                                                              │
│  "帮我查北京的活跃用户，然后给他们发邮件通知"                    │
│                                                              │
│  ┌──────────────┐                                           │
│  │ Function      │ ← AI 调用工具的接口规范                    │
│  │ Calling       │   （OpenAI 定义：name + parameters）       │
│  └──────┬───────┘   只定义了"怎么描述一个函数调用"              │
│         │                                                   │
│  ┌──────▼───────┐                                           │
│  │ MCP           │ ← AI 连接工具的传输协议                    │
│  │               │   （Anthropic 定义：JSON-RPC 传输）        │
│  └──────┬───────┘   只定义了"AI 怎么连到外部工具"              │
│         │                                                   │
│  ┌──────▼───────┐                                           │
│  │ A2A           │ ← Agent 之间协作的协议                     │
│  │               │   （Google 定义：Agent 互相发现和通信）     │
│  └──────┬───────┘   只定义了"Agent 之间怎么对话"              │
│         │                                                   │
│  ┌──────▼──────────────────────────────────────────────┐    │
│  │ DSQP                                                  │    │
│  │ ← AI 描述操作意图的查询协议                             │    │
│  │   （本协议定义：9 个数据操作 + JSON 格式）                  │    │
│  │   定义了"AI 到底想对外部系统做什么"                     │    │
│  └──────────────────────────────────────────────────────┘    │
└─────────────────────────────────────────────────────────────┘
```

| 协议 | 定义者 | 解决什么问题 | 层级 | 和 DSQP 的关系 |
|------|--------|-------------|------|---------------|
| **Function Calling** | OpenAI | AI 怎么描述"我想调用一个函数" | 调用规范 | DSQP 是 Function Calling 的**内容层**——Function Calling 是壳，DSQP 是壳里的具体操作描述 |
| **MCP** | Anthropic → Linux Foundation | AI 怎么连接到外部工具 | 传输层 | MCP 管"怎么连"，DSQP 管"连上了做什么"。互补关系，DSQP 通过 MCP 传输 |
| **A2A** | Google | 多个 AI Agent 之间怎么协作 | Agent 协作层 | A2A 管 Agent 之间对话，DSQP 管 Agent 对系统操作。不同层面 |
| **DSQP** | 本协议 | AI 怎么描述对系统的操作意图 | 操作描述层 | 独立层面，可以配合 Function Calling / MCP / A2A 使用 |

**类比**：
```
Function Calling = 电话键盘（定义了按键格式）
MCP              = 电话网络（定义了通话连接）
A2A              = 电话会议（定义了多人通话）
DSQP             = 通话内容（定义了你说什么话）
```

**没有 DSQP 时**：AI 通过 MCP 连接到数据库，但仍然需要用 SQL 描述查询意图——这就回到了 SQL 注入和 AI 学习成本的老问题。

**有了 DSQP**：AI 通过 MCP 连接后，用 DSQP JSON 描述操作意图，数据库自动理解和执行——这才是完整的解决方案。

#### 定位图

```
                    ┌──────────────────────────────────────┐
                    │           应用层                      │
                    │   A2A（Agent 间协作）                  │
                    ├──────────────────────────────────────┤
                    │           工具层                      │
                    │   MCP（AI 连接外部工具）               │
                    ├──────────────────────────────────────┤
                    │           描述层 ← DSQP 在这里        │
                    │   DSQP（AI 描述操作意图）              │
                    ├──────────────────────────────────────┤
                    │           执行层                      │
                    │   数据库 / 设备 / 服务                 │
                    └──────────────────────────────────────┘

  MCP 是传输协议（连接层）——"怎么连"
  DSQP 是查询协议（描述层）——"做什么"
  两者互补，不竞争
```

---

## 二、9 个数据操作 + 1 个管理通道（面向 AI 和开发者的全部接口）

DSQP 只定义 **9 个数据操作 + 1 个管理通道（admin，默认禁用）**，覆盖所有数据库和数据交互场景。

### 2.0 操作速查表

| 操作 | 作用 | 一句话描述 | 对应 SQL 概念 |
|------|------|-----------|--------------|
| `insert` | 写入 | "往表里添加数据（含 upsert）" | INSERT / UPSERT |
| `query` | 查询 | "从表里取数据" | SELECT / 全文搜索 / 向量搜索 / 聚合 |
| `update` | 更新 | "修改已有数据" | UPDATE |
| `delete` | 删除 | "删除数据" | DELETE |
| `transact` | 事务 | "批量操作，要么全成功要么全失败" | BEGIN/COMMIT/Saga |
| `memory` | AI 记忆 | "AI 记住或回忆信息" | （AI Agent 专属） |
| `watch` | 实时订阅 | "监听数据变化，获取增量推送" | （实时数据流） |
| `graph` | 图操作 | "处理实体间的关系" | 图数据库 / 知识图谱 |
| `actuate` | 执行动作 | "控制设备/触发动作/调用外部服务" | （AI Agent 与系统交互） |
| `admin` | 管理通道 | "建表/备份恢复/意图策略（默认禁用，非数据操作）" | DDL / 运维 |

### 2.1 insert — 写入数据

**什么时候用**：添加新数据（一条或多条）。

```json
// 单条插入
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "age": 25, "city": "北京"}
}

// 批量插入
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "张三", "age": 25},
    {"name": "李四", "age": 30}
  ]
}

// 带过期时间（TTL，秒）
{
  "operation": "insert",
  "table": "sessions",
  "data": {"user": "agent-1", "token": "abc123"},
  "ttl": 1800
}

// upsert（存在则更新，不存在则插入）
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "age": 26},
  "mode": "upsert"
}
```

**`mode` 参数**：
- 不指定 `mode`（默认）：普通插入，如果主键已存在则报错
- `"mode": "upsert"`：存在则更新，不存在则插入

**数据库内部行为**：
- 如果表配置了自动向量化（AutoEmbed），插入时自动生成向量
- 如果表配置了 GraphRAG，插入时自动构建知识图谱
- 如果表是列存引擎（PAX），自动写入列存格式
- 否则写入 Bitcask 行存引擎（默认）

### 2.2 query — 查询数据（统一入口）

**什么时候用**：所有"从表中取数据"的场景——无论是简单查询、搜索、聚合还是统计。

这是 DSQP 最核心的操作。**AI 只需要用一个 `query`，数据库内部自动选择最优执行路径。**

#### 基本查询

```json
// 查询所有用户
{
  "operation": "query",
  "table": "users"
}

// 带过滤条件（数学运算符：> >= < <= = !=）
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {">": 20}, "city": "北京"}
}

// 指定返回字段（select：只返回需要的列，减少数据传输）
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"status": "active"}
}

// 排序 + 页码分页（page/page_size 是唯一分页接口；游标是服务端内部实现优化，不对调用方暴露）
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">": 20}},
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 2,
  "page_size": 20
}
```

#### 标签/类型查询（用 distinct 去重）

传统开发中，每个下拉框都要写一个后端接口。DSQP 用一个 `query` + `distinct` 搞定：

```json
// 获取所有不同的状态值（做下拉框选项）
{
  "operation": "query",
  "table": "orders",
  "select": ["status"],
  "distinct": true
}
// 返回：[{"status": "pending"}, {"status": "shipped"}, {"status": "delivered"}]

// 获取商品分类列表（做分类选择器）
{
  "operation": "query",
  "table": "products",
  "select": ["category_name", "category_id"],
  "distinct": true
}
// 返回：[{"category_name": "电子", "category_id": 1}, {"category_name": "服装", "category_id": 2}]
```

#### 聚合统计

```json
// 统计用户总数
{
  "operation": "query",
  "table": "users",
  "aggregate": {"function": "count"}
}

// 按城市分组统计平均年龄
{
  "operation": "query",
  "table": "users",
  "aggregate": {"function": "avg", "field": "age", "group_by": "city"}
}
```

#### 智能搜索

```json
// 搜索与"Rust数据库"相关的文档
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust数据库",
  "top_k": 10
}

// 向量相似度搜索
{
  "operation": "query",
  "table": "docs",
  "vector": [0.1, 0.2, 0.3, ...],
  "top_k": 5
}
```

#### query 的智能路由规则

**AI 只需要发送 `query`，数据库内部自动决定用哪种方式执行**：

```
query 请求到达
  │
  ├── 有 query 文本 + 表有向量字段？  → 混合搜索（BM25全文 + HNSW向量，RRF融合）
  ├── 有 query 文本？                 → 全文搜索（BM25 + 自适应中文分词）
  ├── 有 vector 向量？                → 向量搜索（HNSW，O(logN)）
  ├── 有 aggregate 聚合？             → 聚合统计引擎
  ├── 数据量 > 100万行？              → PAX 列存扫描（OLAP）
  ├── 有主键精确匹配？                → Bitcask 点查（<5μs）
  ├── 有复杂跨表条件？                → FFX 向量化 JOIN
  └── 默认                            → Bitcask 全表扫描
```

**AI 不需要知道也不需要关心底层走了哪条路径。**

### 2.3 update — 更新数据

```json
// 条件更新
{
  "operation": "update",
  "table": "users",
  "filters": {"name": "张三"},
  "data": {"age": 26, "city": "上海"}
}

// 批量更新（所有北京用户的城市改为"北京市"）
{
  "operation": "update",
  "table": "users",
  "filters": {"city": "北京"},
  "data": {"city": "北京市"}
}
```

### 2.4 delete — 删除数据

```json
// 条件删除
{
  "operation": "delete",
  "table": "users",
  "filters": {"name": "张三"}
}

// 删除所有过期会话
{
  "operation": "delete",
  "table": "sessions",
  "filters": {"expired": true}
}
```

### 2.5 transact — 事务操作

**什么时候用**：需要"要么全成功，要么全失败"的操作。

#### Saga 事务（带补偿）

```json
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {
      "name": "扣款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": 1},
      "data": {"balance": {"$sub": 100}}
    },
    {
      "name": "下单",
      "operation": "insert",
      "table": "orders",
      "data": {"item": "书", "amount": 100}
    }
  ],
  "compensations": {
    "扣款": {
      "name": "退款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": 1},
      "data": {"balance": {"$add": 100}}
    }
  }
}
```

**说明**：如果"下单"步骤失败，数据库会自动执行"退款"补偿操作。

#### Pipeline 工作流（条件路由）

```json
{
  "operation": "transact",
  "mode": "pipeline",
  "steps": [
    {"name": "查用户", "operation": "query", "table": "users", "filters": {"id": 1}},
    {"name": "查VIP", "operation": "query", "table": "vip", "when": "${查用户.result[0].level} == premium"},
    {"name": "创建订单", "operation": "insert", "table": "orders", "data": {"item": "书"}}
  ],
  "error_policy": "fail_fast"
}
```

### 2.6 memory — AI 记忆管理

**什么时候用**：AI Agent 需要记住或回忆之前的对话内容、用户偏好等。

```json
// 存入记忆（短期，TTL 过期）
{
  "operation": "memory",
  "action": "remember",
  "data": {"content": "用户喜欢用 Python", "importance": 0.8},
  "ttl": 3600
}

// 存入记忆（长期）
{
  "operation": "memory",
  "action": "remember",
  "data": {"content": "用户是一名全栈工程师"}
}

// 回忆（搜索相关记忆）
{
  "operation": "memory",
  "action": "recall",
  "query_text": "用户喜欢什么编程语言",
  "top_k": 5
}

// 遗忘（删除某条记忆）
{
  "operation": "memory",
  "action": "forget",
  "filters": {"content": {"$contains": "临时会话"}}
}
```

> **memory 只管理 AI 自身的记忆**。如果需要监听数据变化，请使用 `watch` 操作。

### 2.7 graph — 图与知识图谱操作

**什么时候用**：处理实体间的关系（如"用户A关注了用户B"、"张三是李四的上级"）。

```json
// 添加关系边
{
  "operation": "graph",
  "action": "add_edge",
  "src": "张三",
  "dst": "李四",
  "weight": 1
}

// 查询两个人之间的关系
{
  "operation": "graph",
  "action": "query_edge",
  "src": "张三",
  "dst": "李四"
}

// 查询某个节点的所有关系
{
  "operation": "graph",
  "action": "query_degree",
  "node": "张三"
}

// 获取关系最多的 Top 节点
{
  "operation": "graph",
  "action": "top_nodes",
  "top_k": 10
}

// 添加知识图谱三元组（主语-谓词-宾语）
{
  "operation": "graph",
  "action": "kg_add",
  "subject": "Rust",
  "predicate": "是",
  "object": "编程语言"
}

// 查询知识图谱
{
  "operation": "graph",
  "action": "kg_query",
  "subject": "Rust"
}

// 路径推理（从A经过特定关系链到B）
{
  "operation": "graph",
  "action": "kg_path",
  "subject": "张三",
  "predicates": "是上级,管理"
}
```

### 2.8 watch — 实时数据订阅（新增）

**什么时候用**：需要监听表中数据的变化（新增、修改、删除），并获取实时增量推送。

```json
// 开始监听：监听 orders 表的变化
{
  "operation": "watch",
  "action": "start",
  "table": "orders"
}
// 返回：{"subscription_id": 42, "table": "orders", "status": "active"}

// 拉取增量事件：获取 subscription_id=42 自上次以来的变化
{
  "operation": "watch",
  "action": "poll",
  "subscription_id": 42,
  "since": 100
}
// 返回：
// {
//   "events": [
//     {"event_type": "insert", "table": "orders", "id": 101, "data": {...}, "timestamp": 1718300000},
//     {"event_type": "update", "table": "orders", "id": 50, "data": {...}, "timestamp": 1718300001},
//     {"event_type": "delete", "table": "orders", "id": 30, "data": {...}, "timestamp": 1718300002}
//   ],
//   "latest_id": 150
// }

// 停止监听
{
  "operation": "watch",
  "action": "stop",
  "subscription_id": 42
}
```

**参数说明**：

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `action` | string | 是 | `start`（开始监听）/ `poll`（拉取事件）/ `push`（SSE 推送模式）/ `stop`（停止监听） |
| `table` | string | start 时必填 | 要监听的表名 |
| `subscription_id` | integer | poll/push/stop 时必填 | start 返回的订阅 ID |
| `since` | integer | poll 时必填 | 从哪个事件 ID 开始拉取 |

**两种监听模式**：

| 模式 | action | 适用场景 | 说明 |
|------|--------|---------|------|
| **拉取模式** | `poll` | 定时检查、低实时性需求 | AI 主动拉取，控制节奏 |
| **推送模式** | `push` | 实时通知、聊天、告警 | 服务端通过 SSE 主动推送，无需轮询 |

推送模式示例：
```json
// 注册 SSE 推送订阅
{
  "operation": "watch",
  "action": "start",
  "table": "orders",
  "mode": "push"
}
// 返回：{"subscription_id": 42, "push_url": "/dsqp/events/42", "status": "active"}

// 客户端通过 SSE 连接接收推送：
// GET /dsqp/events/42
// Content-Type: text/event-stream
//
// data: {"event_type":"insert","table":"orders","id":101,"data":{...}}
// data: {"event_type":"update","table":"orders","id":50,"data":{...}}
```

**使用场景**：
- AI Agent 监控订单状态变化，实时通知用户
- 前端实时刷新数据列表
- 数据同步：将变更推送到外部系统
- 聊天消息实时推送（push 模式）
- 告警通知（push 模式）

### 2.9 actuate — 执行动作（新增）

**什么时候用**：AI Agent 需要控制设备、触发业务流程、调用外部服务或执行系统动作。这让 DSQP 不局限于数据库操作，而是成为 AI 与整个系统交互的统一协议。

```json
// 控制 IoT 设备
{
  "operation": "actuate",
  "target": "device",
  "action": "turn_on",
  "params": {"device_id": "light-1"}
}
// 返回：{"status": "ok", "result": {"device_id": "light-1", "state": "on"}}

// 发送通知
{
  "operation": "actuate",
  "target": "notification",
  "action": "send",
  "params": {"to": "user@example.com", "type": "email", "subject": "订单确认", "body": "您的订单已确认"}
}
// 返回：{"status": "ok", "result": {"message_id": "msg-123"}}

// 触发外部 API 调用
{
  "operation": "actuate",
  "target": "service",
  "action": "http_request",
  "params": {"url": "https://api.example.com/webhook", "method": "POST", "body": {"event": "order_created"}}
}
// 返回：{"status": "ok", "result": {"status_code": 200}}

// 调用内部子操作
{
  "operation": "actuate",
  "target": "internal",
  "action": "call",
  "params": {"operation": "query", "table": "users", "filters": {"id": 1}}
}
```

**参数说明**：

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `target` | string | 是 | 动作目标类型：`device`/`service`/`notification`/`internal`/自定义 |
| `action` | string | 是 | 要执行的动作名称 |
| `params` | object | 否 | 动作参数（不同 target+action 有不同参数） |

**设计哲学**：
- `target` 是动作的大类（设备/服务/通知/内部）
- `action` 是具体动作（开/关/发送/调用）
- `params` 是动作参数，完全由 target+action 决定

**安全机制**：
- 所有 actuate 操作必须在 MCP Server 配置的白名单中注册
- AI 不能执行未注册的动作
- 每个动作可配置权限级别（读/写/管理）

**为什么 actuate 让 DSQP 超越 SQL**：
```
SQL = 只能操作数据库
DSQP without actuate = 只能操作数据库
DSQP with actuate = AI 与整个系统交互的统一协议

AI 不仅能查数据，还能：
• 控制物联网设备
• 发送通知和邮件
• 调用外部 API
• 触发业务流程
• 执行系统命令
```

### 2.10 admin — 管理操作

**什么时候用**：创建表、查看数据库信息、备份恢复等。

```json
// 创建表
{
  "operation": "admin",
  "action": "create_table",
  "table_name": "users",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "name", "field_type": "string"},
    {"name": "age", "field_type": "i64"}
  ]
}

// 列出所有表
{
  "operation": "admin",
  "action": "list_tables"
}

// 数据库统计信息
{
  "operation": "admin",
  "action": "stats"
}

// 加列（2026-09-29 新增：schema 演进，元数据级零块重写；旧行该列读回 null）
// NOT NULL 且无 default 的列会被强制降级为 nullable（V3 短行补 null 语义，
// 响应 forced_nullable: true 并审计留痕）——物理上无法回填旧行 NOT NULL。
{
  "operation": "admin",
  "action": "alter_add_column",
  "table_name": "users",
  "field": {"name": "email", "field_type": "string"}
}

// 列改名（被 relation 声明引用的列拒绝改名——会断 JOIN 路径；
// _pks_uid/_pks_owner 系统列禁改）
{
  "operation": "admin",
  "action": "alter_rename_column",
  "table_name": "users",
  "old_name": "name",
  "new_name": "display_name"
}

// 表改名（namespace 级零数据迁移；自重命名为 no-op；不可变系统表拒绝）
{
  "operation": "admin",
  "action": "alter_rename_table",
  "table_name": "users",
  "new_name": "members"
}

// 备份
{
  "operation": "admin",
  "action": "backup",
  "path": "/data/backup/users.bak"
}

// 恢复
{
  "operation": "admin",
  "action": "restore",
  "path": "/data/backup/users.bak"
}

// 创建表时声明意图策略（v1.6 新增，可选）
{
  "operation": "admin",
  "action": "create_table",
  "table_name": "orders",
  "fields": [
    {"name": "order_id", "field_type": "i64", "primary_key": true},
    {"name": "status", "field_type": "string"}
  ],
  "security_policy": {
    "intent_labels": [
      {"label_id": "clean_expired", "description": "清理过期数据"},
      {"label_id": "bulk_migration", "description": "批量迁移", "temporary": true, "expires_at": "2026-09-01T00:00:00Z"}
    ],
    "approval_required": "verify",
    "row_threshold": 1000,
    "governance_mode": "enforce"
  }
}

// 意图策略管理（v1.6 新增，可由治理角色在建表后颁布/调整，均入审计链）
{"operation": "admin", "action": "get_intent_policy", "table_name": "orders"}
{"operation": "admin", "action": "set_intent_policy", "table_name": "orders", "security_policy": {"...": "同上结构，含临时标签转正"}}
{"operation": "admin", "action": "add_intent_label", "table_name": "orders", "label": {"label_id": "archival", "description": "归档"}}
{"operation": "admin", "action": "revoke_intent_label", "table_name": "orders", "label_id": "bulk_migration"}
```

---

## 三、请求参数详解

### 3.1 通用参数

所有操作都支持以下参数：

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | 是 | 操作类型：9 个数据操作 + 1 个管理通道（admin） |
| `table` | string | 是 | 目标表名（主表） |
| `data` | object/array | 否 | 操作数据（insert/update 时使用） |
| `filters` | object | 否 | 过滤条件（query/update/delete 时使用） |
| `select` | array/object | 否 | 返回字段投影（query 时使用，对应 SQL 的 SELECT） |
| `page` | integer | 否 | 页码（从 1 开始，与 `page_size` 组成唯一分页接口） |
| `page_size` | integer | 否 | 每页条数（默认 20；游标/偏移是服务端内部实现优化，不对调用方暴露） |
| `order_by` | array | 否 | 排序规则（默认按主键排序） |
| `distinct` | boolean | 否 | 是否去重（做标签/类型查询时使用） |
| `ttl` | integer | 否 | 数据过期时间（秒，仅 insert 有效） |
| `dry_run` | boolean | 否 | 预校验模式（只验证不执行，AI 用于检查请求格式） |
| `meta` | object | 否 | 意图元数据容器（v1.6 新增）：`why`（意图标签 ID）、`approval`（审批凭据）、`confirm_token`（二次确认令牌）、`note`（审计旁注）。毁灭性操作必填 `meta.why`，详见 10.3.16 意图闸门 |

### 3.2 `select` 参数（字段投影）

**作用**：指定返回哪些字段，未列出的字段不会返回。永远使用扁平的数组格式，通过**点号**指定关联表字段。

**为什么需要**：
1. **最小暴露原则**：不返回敏感字段（如密码、手机号）
2. **减少传输量**：只传需要的字段，节省带宽
3. **通用查询接口**：一张表 + 不同 select 组合 = N 个虚拟接口

#### 写法规则

```
select 永远是数组，只有一种格式：
  ["name", "age"]              → 主表字段（不写表名前缀）
  ["name", "orders.amount"]    → 跨表字段（点号前缀指定表名）
```

```json
// 单表查询：只返回 name 和 age
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"]
}
// 结果：[{"name": "张三", "age": 25}]
// 不会返回 phone/email/password 等字段

// 多表查询：查用户和他们的订单金额、地址
{
  "operation": "query",
  "table": "users",
  "select": ["name", "email", "orders.order_id", "orders.amount", "addresses.city"]
}

// 不指定 select → 返回所有字段（等同于 SQL 的 SELECT *）
{
  "operation": "query",
  "table": "users"
}

// 做标签查询：只要订单状态的不重复值
{
  "operation": "query",
  "table": "orders",
  "select": ["status"],
  "distinct": true
}
```

> **只有一种格式，AI 不需要做任何选择。** 不写表名前缀 = 主表字段；写表名前缀 = 关联表字段。

> **一对多关联注意**：当查询一对多关联时（如一个用户有多个订单），结果行数会膨胀（用户行重复）。建议使用 `page_size` 分页或聚合操作控制数据量：
> ```json
> // 一个用户有 5 个订单 → 返回 5 行（用户信息重复）
> {"operation": "query", "table": "users", "select": ["name", "orders.amount"], "page_size": 10}
> ```

### 3.3 `filters` 参数（过滤条件）

**作用**：筛选符合条件的数据（对应 SQL 的 WHERE）。使用扁平对象格式，通过**点号**指定关联表的字段。

#### 比较运算符（数学符号）

DSQP 使用**数学符号**作为比较运算符，AI 零学习成本：

| 运算符 | 含义 | 示例 | SQL 等价 |
|--------|------|------|---------|
| `=` | 等于 | `{"age": {"=": 25}}` | `age = 25` |
| `!=` | 不等于 | `{"age": {"!=": 25}}` | `age != 25` |
| `>` | 大于 | `{"age": {">": 20}}` | `age > 20` |
| `>=` | 大于等于 | `{"age": {">=": 20}}` | `age >= 20` |
| `<` | 小于 | `{"age": {"<": 30}}` | `age < 30` |
| `<=` | 小于等于 | `{"age": {"<=": 30}}` | `age <= 30` |

> **简写**：`{"age": 25}` 等同于 `{"age": {"=": 25}}`  
> **为什么不沿用 $gt/$gte**：数学符号全球通用，视觉区分度高（`>` vs `>=` 一目了然），AI 训练语料中频率极高，混淆概率 <0.1%

#### 集合与文本运算符

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `$in` | 在列表中 | `{"city": {"$in": ["北京", "上海"]}}` |
| `$nin` | 不在列表中 | `{"city": {"$nin": ["北京"]}}` |
| `$contains` | 包含文本 | `{"name": {"$contains": "张"}}` |
| `$regex` | 正则匹配 | `{"email": {"$regex": ".*@gmail.com$"}}` |

#### 逻辑组合运算符

```json
// AND（顶层默认就是 AND）
{
  "filters": {"age": {">": 20}, "city": "北京"}
}
// SQL: WHERE age > 20 AND city = '北京'

// OR
{
  "filters": {"$or": [{"age": {">": 30}}, {"city": "北京"}]}
}
// SQL: WHERE age > 30 OR city = '北京'

// NOT
{
  "filters": {"$not": {"city": "北京"}}
}
// SQL: WHERE NOT city = '北京'
```

#### 写法规则

```
filters 永远是扁平对象，只有一种格式：
  {"age": {">": 20}}              → 主表字段（不写表名前缀）
  {"orders.status": "completed"}  → 跨表字段（点号前缀指定表名）
```

```json
// 单表过滤
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {">": 20}, "city": "北京"}
}

// 多表联合过滤：查年龄大于20的用户，且订单已完成，且是默认地址
{
  "operation": "query",
  "table": "users",
  "filters": {
    "age": {">": 20},
    "orders.status": "completed",
    "addresses.is_default": true
  }
}
```

#### 自动推断（不写表名前缀时）

当字段名在主表中不存在，数据库自动通过 Entity Graph 推断：

```
AI 发送：{"filters": {"status": "completed"}}
  → "status" 不在 users 表
  → Entity Graph 发现 orders 表有 status 字段
  → 自动等价于 {"orders.status": "completed"}
  → 执行 JOIN 查询
```

**歧义处理**：如果多个关联表都有同名字段（如 `users.name` 和 `teachers.name`），数据库**不报错**，直接全部返回并用点号区分：

```json
// AI 发送：
{"operation": "query", "table": "users", "select": ["name"], "filters": {"name": {"$contains": "张"}}}

// 数据库发现 name 在 users 和 teachers 都有，自动返回全部：
{
  "data": [
    {"users.name": "张三", "teachers.name": "张老师"},
    {"users.name": "张四", "teachers.name": "张教授"}
  ]
}

// 如果 AI 只想看其中一个表，主动写点号即可：
{"select": ["users.name"]}
// 返回：[{"name": "张三"}, {"name": "张四"}]
```

| 场景 | 行为 |
|------|------|
| 字段名只存在于一个表 | 直接返回，不加点号 |
| 字段名存在于多个表 | 全部返回，自动加点号区分 |
| AI 主动写了点号（`users.name`） | 只返回指定表的字段 |

> **零报错策略**：宁可多返回数据让 AI 筛选，也不因歧义阻断流程。

### 3.4 搜索相关参数

| 参数 | 类型 | 说明 |
|------|------|------|
| `query_text` | string | 搜索文本（同时用于全文检索和混合搜索）。**v1.6 澄清（D1）**：本字段唯一合法名为 `query_text`（早期示例中的 `query` 为笔误，实现与 MCP inputSchema 一律按 `query_text` 收参） |
| `vector` | array | 查询向量（用于向量相似度搜索） |
| `top_k` | integer | 搜索返回数量 |
| `score_threshold` | number | 相似度阈值：`_score` 统一为**相似度**（越大越相关：向量=距离归一形态、文本=BM25 分），**`_score ≥ 阈值` 的结果保留**——阈值越高越严格，召回单调减少（v1.6 定稿 D16：度量方向与过滤方向配套定义；早期实现的 `≤` 为距离方向遗留，已收口） |

### 3.5 事务相关参数

| 参数 | 类型 | 说明 |
|------|------|------|
| `mode` | string | `saga`（补偿事务）或 `pipeline`（条件编排） |
| `steps` | array | 事务步骤列表 |
| `compensations` | object | Saga 补偿操作映射 |
| `error_policy` | string | 错误处理策略：`fail_fast`/`continue`/`retry` |

---

## 四、响应格式

所有操作返回统一的 JSON 响应：

```json
{
  "operation": "query",
  "table": "users",
  "data": [
    {"name": "张三", "age": 25},
    {"name": "李四", "age": 30}
  ],
  "total": 156,
  "page": 1,
  "page_size": 2,
  "has_more": true
}
```

> 分页响应字段：`total` 为符合条件总行数（不受 `page_size` 影响）；`has_more` 指示是否还有更多数据，AI 在下一次请求中将 `page`+1 即可翻页。`page`/`page_size` 是唯一分页接口（ADR-010）。

### 载荷格式协商（v1.6）

请求可携带 `response_format` 字段协商响应载荷格式：

| 值 | 行为 |
|:---|:---|
| 省略 / `"json"` | 默认 JSON wire（`data` 数组承载行数据，零变化） |
| `"arrow"` | 读类操作（Select/Aggregate）成功响应改由 `data_arrow` 承载 Arrow IPC stream 的 base64；此时 `data` 为空数组，`response_format` 回显 `"arrow"` |
| 其他值 | `INVALID_REQUEST` 拒绝 |

> 说明：`arrow` 为编译期可选能力（`payload_formats` feature，默认关闭）；未编译进二进制时协商 `"arrow"` 同样按非法值拒绝。空结果集不触发编码——`data_arrow` 缺省、`data` 保持空数组，与 json wire 一致。`data_arrow`/`response_format` 字段均 `skip_serializing_if`——默认 JSON wire 的响应序列化零变化。

### 请求侧 Arrow 载荷（BulkInsert 直灌，v1.6）

`bulk_insert` 请求可改用 `data_arrow` 字段承载写入载荷，与 `data` 二选一（同时携带时 `data_arrow` 优先，`data` 被忽略）：

```json
{
  "operation": "bulk_insert",
  "table": "events",
  "data_arrow": "<base64(Arrow IPC stream)>"
}
```

| 项 | 行为 |
|:---|:---|
| 编码 | Arrow IPC stream（StreamWriter 连续 RecordBatch）的 base64（STANDARD 字母表） |
| 解码点 | executor `execute_insert_locked` 入口——**在 RLS 租户过滤/归属盖章/行数上限之前**，安全机制对二进制载荷同等生效 |
| 行数上限 | 解码后统一受 10 000 行/请求门（与 JSON `data` 路径同门） |
| 字节上限 | base64 长度 ≤ 64MB×1.37 估算门（validate 层，不解码即拦）；解码后 Arrow IPC ≤ 64MB |
| 类型映射 | Int64→i64 / Float64→f64 / Utf8→string / Boolean→bool / Date32→"YYYY-MM-DD" / Time64(us)→"HH:MM:SS[.ffffff]" / Timestamp(us)→"YYYY-MM-DD HH:MM:SS[.ffffff]" / Decimal128→精度安全字符串；null 槽位 → JSON null |
| 操作限定 | 仅 `bulk_insert` 允许携带——其他操作（含单条 `insert`）出现 `data_arrow` 即 `INVALID_REQUEST`（fail-closed，防载荷混淆） |
| feature 依赖 | 同 `payload_formats`（默认关闭）；未编译进二进制时携带 `data_arrow` 直接拒绝（不静默丢载荷） |

> 动机（2026-09-15 协议二进制化）：内部 CTAS 直灌此前走"RecordBatch → NDJSON 文本 → JSON 对象树 → BulkInsert"四层往返，宽表（10 列 × 37k 行）触发 `data` 的 100k 节点门需要按列数切批。`data_arrow` 把中间层换成 Arrow IPC 二进制：JSON 树零构建、节点门天然不适用（base64 字符串 = 1 节点）、类型经 Arrow schema 直达（Time/Decimal 保真）。默认 JSON wire 零变化——不携带本字段时协议行为与 v1.5 完全一致。

### 智能错误响应

当 AI 发送的请求有误时，数据库不仅返回错误信息，还返回**修正建议**和**正确的请求格式**：

```json
// AI 发送了错误请求：
{"operation": "query", "table": "users", "select": ["name", "amount"]}

// 智能错误响应：
{
  "error": "字段 'amount' 不在表 'users' 中",
  "error_code": "FIELD_NOT_FOUND",
  "retryable": false,
  "suggestion": {
    "message": "'amount' 存在于关联表 'orders'，请使用点号指定：'orders.amount'",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "select": ["name", "orders.amount"]
    },
    "join_path": ["users.id → orders.user_id"]
  }
}
```

**AI 看到建议后可以直接使用 `corrected_query` 重新发送，无需自行猜测修正方式。**

### 预校验模式（dry_run）

AI 可以在正式执行前发送 `dry_run: true` 验证请求格式：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "amount"],
  "filters": {"age": {">": 20}},
  "dry_run": true
}

// 响应（不执行查询，只返回验证结果）：
{
  "valid": false,
  "errors": [
    {"field": "select", "message": "'amount' 不在表 'users' 中，存在于 'orders'", "suggestion": "使用点号指定：'orders.amount'"}
  ],
  "warnings": []
}
```

### 普通错误响应

```json
{
  "operation": "query",
  "table": "nonexistent_table",
  "data": [],
  "total": 0,
  "error": "表 'nonexistent_table' 不存在",
  "error_code": "TABLE_NOT_FOUND"
}
```

### 标准错误码体系

AI 需要程序化处理错误，因此所有错误响应包含标准化的 `error_code` 和 `retryable` 标志：

| 错误码 | 类别 | 说明 | retryable |
|--------|------|------|-----------|
| `TABLE_NOT_FOUND` | 4xx | 表不存在 | false |
| `FIELD_NOT_FOUND` | 4xx | 字段不存在 | false |
| `OPERATION_NOT_SUPPORTED` | 4xx | 操作不支持 | false |
| `INVALID_FILTER` | 4xx | 过滤条件格式错误 | false |
| `INVALID_TYPE` | 4xx | 类型不匹配（自动转换失败） | false |
| `MISSING_REQUIRED` | 4xx | 缺少必填参数 | false |
| `DUPLICATE_KEY` | 4xx | 主键冲突 | false |
| `NOT_FOUND` | 4xx | 目标数据不存在 | false |
| `ACTION_NOT_ALLOWED` | 4xx | actuate 操作不在白名单中 | false |
| `SSRF_BLOCKED` | 4xx | 目标地址被安全策略拦截 | false |
| `META_WHY_REQUIRED` | 4xx | 毁灭性操作缺少 `meta.why` 意图声明（v1.6） | false |
| `INTENT_MISMATCH` | 4xx | 意图标签与表策略不匹配：enforce 档拦截；observe 档放行并以 warning 回传（v1.6） | false |
| `CONFIRM_INVALID` | 4xx | `confirm_token` 无效：指纹不符 / 已过期 / 已消费（v1.6） | false |
| `APPROVAL_REQUIRED` | 4xx | 操作需要审批凭据 `meta.approval`（v1.6） | false |
| `BATCH_LIMIT_EXCEEDED` | 4xx | 超过批量操作上限 | false |
| `VECTOR_DIM_LIMIT` | 4xx | 向量维度超过上限（≤4096） | false |
| `RESULT_TRUNCATED` | 4xx | 结果超过上限被截断 | false（加 page_size 分页重试） |
| `ENGINE_ERROR` | 5xx | 存储引擎内部错误 | true |
| `TIMEOUT` | 5xx | 执行超时 | true |
| `SERVICE_UNAVAILABLE` | 5xx | 服务暂时不可用 | true |
| `CACHE_STALE` | 5xx | 缓存失效，需要重试 | true |
| `RATE_LIMITED` | 4xx | 请求频率超过限制 | true |

**错误响应格式**：
```json
{
  "error": "人类可读的错误描述",
  "error_code": "ERROR_CODE_NAME",
  "retryable": false,
  "suggestion": {
    "message": "修正建议",
    "corrected_query": {}
  }
}
```

> **`retryable: true`** 表示 AI 可以不修改请求直接重试（如超时、服务不可用）。**`retryable: false`** 表示必须修改请求后才能成功。

### 聚合操作完整语法

`query` 操作支持多聚合函数、`group_by`、`having`。唯一合法形态为**对象格式**（v1.6 统一，ADR-030）：

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {
    "aggregates": [
      {"function": "sum", "field": "amount", "alias": "total_amount"},
      {"function": "avg", "field": "amount", "alias": "avg_amount"},
      {"function": "count", "field": "*", "alias": "order_count"},
      {"function": "min", "field": "amount", "alias": "min_amount"},
      {"function": "max", "field": "amount", "alias": "max_amount"}
    ],
    "group_by": ["city", "status"],
    "having": {"total_amount": {">": 10000}}
  },
  "filters": {"status": "completed"}
}
```

支持的聚合函数（五函数封闭枚举）：

| 函数 | 说明 | 示例 |
|------|------|------|
| `count` | 计数 | `{"function":"count","field":"*"}` |
| `sum` | 求和 | `{"function":"sum","field":"amount"}` |
| `avg` | 平均值 | `{"function":"avg","field":"age"}` |
| `min` | 最小值 | `{"function":"min","field":"price"}` |
| `max` | 最大值 | `{"function":"max","field":"price"}` |

### 嵌套字段路径与关联表字段

`select` 和 `filters` 支持点号路径，但有两种不同的语义：

| 场景 | 示例 | 含义 | Schema 标注 |
|------|------|------|------------|
| **嵌套对象** | `address.city` | 同一条记录内的嵌套字段 | `"type": "object"` |
| **关联表** | `orders.amount` | 另一张表的字段，需 JOIN | `"type": "relation", "target_table": "orders"` |

```json
// 嵌套对象：users 表中 address 是 JSON 对象字段
// {"name": "张三", "address": {"city": "北京", "street": "长安街"}}
{
  "operation": "query",
  "table": "users",
  "select": ["name", "address.city"],
  "filters": {"address.city": "北京"}
}

// 关联表：orders 是独立表，通过外键关联
{
  "operation": "query",
  "table": "users",
  "select": ["name", "orders.amount"],
  "filters": {"orders.status": "completed"}
}
```

> AI 通过 Schema 中的 `type` 区分：`object` = 嵌套字段（同一条记录），`relation` = 关联表字段（需要 JOIN）。语法完全相同，数据库根据 Schema 自动判断语义。

---

## 五、DSQP 在完整业务架构中的定位

### 5.1 架构总览

DSQP 不仅仅是一个数据库查询协议，它是一个**完整的动静分离业务架构**的核心协议：

```
┌─────────────────────────────────────────────────────────────────┐
│                        客户端 / AI Agent                         │
│  ┌──────────┐  ┌──────────┐  ┌──────────┐                      │
│  │ 前端应用  │  │ AI 写代码 │  │ 传统开发者│                      │
│  │ React/Vue│  │ 通过 MCP  │  │ Python等 │                      │
│  └─────┬────┘  └─────┬────┘  └─────┬────┘                      │
│        └─────────────┼────────────┘                             │
│                      ▼                                          │
│  ┌──────────────────────────────────────────────────────┐      │
│  │          Rust 高速服务层（DSQP Server）                 │      │
│  │                                                        │      │
│  │  ┌────────────────────────────────────────────────┐   │      │
│  │  │  固定层（高速通道，每次请求必经）                  │   │      │
│  │  │  • 权限认证                                     │   │      │
│  │  │  • 请求日志                                     │   │      │
│  │  │  • 指纹生成 & 缓存命中检查                       │   │      │
│  │  │  • SQL 模板填充（参数化执行）                    │   │      │
│  │  └────────────────────────────────────────────────┘   │      │
│  │                                                        │      │
│  │  ┌──────────────┐  ┌──────────────────────────────┐   │      │
│  │  │ 嵌入式引擎    │  │ 传统数据库（SQLX 兼容国产）    │   │      │
│  │  │ PKS-DB       │  │ PostgreSQL / 达梦 / 人大金仓  │   │      │
│  │  │ （简单查询）  │  │ （复杂查询）                  │   │      │
│  │  └──────────────┘  └──────────────────────────────┘   │      │
│  │                                                        │      │
│  │  ┌────────────────────────────────────────────────┐   │      │
│  │  │  动态层（复杂业务，首次走慢路径，后续缓存加速）    │   │      │
│  │  │  • Python/Node.js/Go 业务代码（PyO3 等桥接）     │   │      │
│  │  │  • 复杂 SQL 生成                                │   │      │
│  │  │  • 返回类型推断                                 │   │      │
│  │  │  • 生成新的 指纹→SQL模板 缓存条目               │   │      │
│  │  └────────────────────────────────────────────────┘   │      │
│  └──────────────────────────────────────────────────────┘      │
└─────────────────────────────────────────────────────────────────┘
```

### 5.2 设计哲学：意图与执行分离

**核心理念**：开发者/AI 只描述"想要什么"（意图），不描述"怎么做"（执行）。

```
传统方式：
  开发者写 SQL → 指定索引 → 指定引擎 → 手动优化
  （开发者承担所有优化责任）

DSQP 方式：
  AI/开发者发送 DSQP JSON → 描述意图
  数据库自动：选择引擎 → 选择索引 → 优化执行路径
  （数据库承担优化责任）
```

### 5.3 指纹缓存机制

#### 什么是"指纹"？

指纹是根据**查询结构**（不是查询值）生成的唯一标识。

```
指纹 = hash(规范化的查询结构)

规范化规则：
  1. select 数组按字母排序后 hash（["age","name"] 和 ["name","age"] 产生相同指纹）
  2. filters 中运算符统一为标准格式
  3. 去除具体值，保留结构（{"age":{">":20}} → {"age":{">":"?"}}）
  4. order_by 的方向统一为小写（desc/asc）
```

#### 指纹示例

```
请求A: {"operation":"query","table":"users","select":["name","age"],"filters":{"age":{">":20}}}
请求B: {"operation":"query","table":"users","select":["age","name"],"filters":{"age":{">":30}}}

规范化后：
  select: ["age","name"]（排序后）
  filters: {"age":{">":"?"}}（值替换为占位符）

指纹相同：fp_a3b2c1
→ 共享 SQL 模板：SELECT age, name FROM users WHERE age > $1
```

#### 两层缓存区分

DSQP 架构中存在两层缓存，功能不同：

| 层级 | 位置 | 缓存内容 | 失效时机 |
|------|------|---------|---------|
| **模板缓存**（高速服务层） | Rust HTTP Server | 指纹 → SQL 模板 | schema 变更（DDL / admin 操作 / 文件变更） |
| **结果缓存**（数据库层） | PKS-DB 内部 | 操作指纹 → 查询结果 | 数据变更（insert/update/delete） |

```
关键区别：
  模板缓存：SQL 模板不变，只是参数值不同 → 不因数据变更失效
  结果缓存：具体查询结果 → 数据变更后失效

  例：SELECT * FROM users WHERE age > $1
  模板缓存：永远有效（直到 schema 变了）
  结果缓存：age=20 的结果 → 有人插入新用户后失效
```

#### 缓存失效策略

| 触发事件 | 模板缓存 | 结果缓存 |
|----------|---------|---------|
| `insert` / `update` / `delete` | 不失效 | 相关表的结果缓存失效 |
| `admin` DDL（create_table / drop_table） | **受影响的表失效** | 受影响的表失效 |
| 文件监视器检测到实体变化 | 受影响的表失效 | 受影响的表失效 |
| SQL 直接修改（绕过 DSQP） | 可能陈旧 | 可能陈旧 |
| Python 动态生成 SQL | 新增缓存条目 | N/A |

> admin DDL 操作成功后，Rust 高速服务层会主动通知缓存模块刷新受影响表的指纹。

> **实现注记**：当前指纹缓存实现位于 Rust executor 层（`dispatch.rs:397` `cache_manager.get_result(&fp)`），命中时跳过**整个查询执行**直接返回缓存结果，而非本节描述的"Python 模板层"生成路径。指纹计算由 `cache/fingerprint.rs` 实现。

#### 并发防护：互斥锁

同一指纹的并发请求可能同时触发 Python 生成（缓存击穿）：

```
请求A（指纹 fp_x1） → 缓存未命中 → 获取互斥锁 → 调用 Python → 生成模板 → 释放锁
请求B（指纹 fp_x1） → 缓存未命中 → 等待互斥锁 → 锁释放 → 缓存命中 → 直接使用
请求C（指纹 fp_x1） → 缓存命中 → 直接使用
```

> 同一指纹只允许一个请求触发动态语言生成，其他请求等待并共享结果。

#### 动态语言桥接错误处理

Python/Node.js 生成 SQL 时可能出错，需要标准化错误返回：

```
Python 函数签名：
  def generate_sql(dsqp_request: dict) -> dict:
      return {
          "success": True,
          "sql": "SELECT ...",
          "return_type": "User[]"
      }
      # 或
      return {
          "success": False,
          "error_type": "INVALID_QUERY",    # 标准错误类型
          "error_message": "无法推断 JOIN 路径",
          "suggestion": "请使用点号指定表名，如 'orders.status'"
      }

超时限制：
  动态语言生成超时 = 5 秒
  超时后返回 {"error": "动态语言生成超时", "error_code": "TIMEOUT", "retryable": true}
```
  ▼
缓存命中？
  │
  ├── YES（高速通道，~100μs）
  │     从缓存取出 SQL 模板 → 填充参数值 → 执行 → 返回
  │     （不走动态语言，不重新生成 SQL）
  │
  └── NO（首次请求，走完整路径）
        │
        ├── 简单操作（DSQP 能描述的）
        │     DSQP → 转为 SQL 模板 → 缓存指纹+模板 → 执行 → 返回
        │
        └── 复杂操作（需要动态语言）
              调用 Python/Go 代码 → 生成 SQL + 返回类型
              → 缓存指纹+模板 → 执行 → 返回
              → 下次相同结构走高速通道 ✅
```

#### 文件监视器

当开发者修改了实体定义（如新增了 email 字段），文件监视器检测到变化后：

1. 重新生成该表相关的所有指纹
2. 清除旧的 SQL 模板缓存
3. 下次请求 → 慢路径 → 生成新的正确 SQL

### 5.4 两层缓存的区别

| 维度 | 高速服务层缓存 | 数据库层缓存 |
|------|---------------|-------------|
| **位置** | Rust HTTP Server | PKS-DB 内部 |
| **缓存内容** | 指纹 → SQL 模板 + 返回类型 | 操作指纹 → 查询结果 |
| **命中后行为** | 填充参数，生成 SQL 发给数据库 | 直接返回数据，不执行查询 |
| **解决的问题** | 避免重复走 Python 动态语言层 | 避免重复执行相同的数据库查询 |
| **关系** | 上游：决定"走不走数据库" | 下游：决定"要不要执行查询" |

### 5.5 动静分离

```
传统方式：
  用动态语言（Python/Node.js）开发 → 哪里慢就用静态语言（Rust）补哪里

DSQP 方式：
  用静态语言（Rust）搭建高速服务 → 固定的东西（认证/日志/缓存/简单查询）走高速
  变动的东西（业务逻辑）用动态语言（Python/Node.js/Go）通过桥接层调用
  → 执行后自动缓存 → 下次走高速通道

桥接方式：
  Python → PyO3
  Node.js → NAPI
  Go → CGO
```

### 5.6 对传统业务的补充（而非替代）

| 场景 | 走什么路径 | 性能 |
|------|-----------|------|
| 简单 CRUD | DSQP → 嵌入式 PKS-DB | <5μs |
| 结构化查询（缓存命中） | 指纹 → SQL 模板 → 传统 DB | ~100μs |
| 复杂业务（首次） | DSQP 服务 → PyO3 → Python | ~10ms |
| 复杂业务（缓存命中） | 指纹 → SQL 模板 → 传统 DB | ~100μs |
| AI 生成的代码 | MCP → DSQP → PKS-DB | <5μs |
| 国产数据库 | SQLX 兼容层 → 达梦/人大金仓 | 标准 SQL |

**DSQP 是对现有业务架构的增强和加速，不是推翻重建。**

### 5.7 与传统架构的对比

| 维度 | DSQP 架构 | 传统微服务 + API 网关 | GraphQL + Federation |
|------|-----------|----------------------|----------------------|
| **声明式** | 完整（AI 只描述意图） | 需要开发者写多个端点 | 客户端可声明字段 |
| **自动 JOIN** | 基于 Entity Graph 推断 | 需要手动联表或多次调用 | 在 resolver 中手动实现 |
| **AI 错误处理** | 返回修正后的正确查询 | 只返回 400 错误 | 返回 GraphQL 错误，无修正 |
| **性能优化** | 指纹缓存 + 动静分离 | 手动加 Redis、CDN | 需手动优化 DataLoader |
| **长尾 SQL 支持** | 动态语言生成 + 缓存 | 自己写代码 | 自定义 resolver |
| **统一出口** | 单一 DSQP 端点 | 很多 REST 端点 | 单一 GraphQL 端点 |
| **开发量** | 无需写接口，直接用 | 每个 API 单独开发 | 需要写 Schema + Resolver |

**DSQP 架构本质**：面向 AI 的、可缓存的、意图驱动的 API 网关。比 REST 更声明式，比 GraphQL 更少开发量。

---

## 六、安全设计

### 6.1 无注入风险

DSQP 使用 JSON 结构描述操作，不存在 SQL 字符串拼接：

```
SQL 注入攻击：
  "SELECT * FROM users WHERE name = '" + userInput + "'"
  userInput = "'; DROP TABLE users; --"
  → 执行了 DROP TABLE ！

DSQP 无注入：
  {"operation": "query", "table": "users", "filters": {"name": "'; DROP TABLE users; --"}}
  → 数据库将此作为普通字符串查询 name 字段，不会执行任何破坏操作
```

### 6.2 操作验证

协议层在执行前验证操作合法性：

- `operation` 必须是 10 个合法值之一
- `table` 必须是已注册的表
- `filters` 中的字段必须存在于表 schema（或可通过 Entity Graph 推断到关联表）
- `data` 中的字段类型不匹配时自动转换（如 `"20"` → `20`）
- 验证失败时返回智能错误响应（含修正建议）

### 6.3 最小暴露原则

通过 `select` 参数控制返回字段，不暴露敏感数据：

```json
// 前端列表页：只返回基本信息
{"operation": "query", "table": "users", "select": ["id", "name", "age"]}

// 不会返回：password_hash, phone, salary 等敏感字段
```

---

## 七、AI 容错机制

DSQP 在设计时充分考虑了 AI Agent 可能犯的错误，并在协议层提供多层防护：

### 7.1 类型自动转换

AI 经常分不清字符串和数字，数据库自动处理：

```
AI 发送：{"age": {">": "20"}}     // 字符串 "20"
表定义：age 类型为 i64
数据库自动转换："20" → 20（字符串数字 → 整数）

支持的自动转换：
  "20"    → 20      字符串 → 数字
  "true"  → true    字符串 → 布尔
  1       → true    整数 → 布尔
  "25.5"  → 25.5    字符串 → 浮点数
```

### 7.2 智能默认值

AI 少写字段不会导致错误，数据库提供合理默认：

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `select` | 全部字段 | 等同 SQL 的 `SELECT *` |
| `page_size` | 20 | 防止意外返回百万行（页码分页，唯一分页接口） |
| `order_by` | 按主键排序 | 结果确定性，翻页结果稳定 |

### 7.3 错误率对比

| 指标 | SQL | DSQP v1.1 |
|------|-----|-----------|
| 首次正确率 | ~80% | **~99.5%** |
| 修正后正确率 | ~90% | **~99.9%** |
| 静默错误率（返回错误数据但AI以为正确） | ~40% | **~0.1%** |
| Token 消耗 | 基准 | **节省 ~43%** |

### 7.4 为什么 DSQP 的静默错误率极低

SQL 的静默错误（如 JOIN 条件写错）返回的是"看起来对但实际错"的数据，AI 无法察觉。

DSQP 的设计让几乎所有错误都变成**可检测、可修正的显式错误**：

```
SQL 静默错误示例：
  AI 生成：SELECT * FROM users JOIN orders ON users.id = orders.id
  → 应该是 ON users.id = orders.user_id
  → 返回了数据，但数据是错的
  → AI 以为正确 → 用户被误导

DSQP 对应场景：
  AI 发送：{"operation": "query", "table": "users", "select": ["name", "amount"]}
  → 数据库发现 amount 不在 users 表
  → 自动推断关联到 orders 表
  → 返回正确数据
  → 或者返回错误 + 修正建议（当有歧义时）
  → AI 一定能拿到正确结果
```

---

## 八、与 MCP 的集成

### 8.1 MCP Tool 定义

DSQP 通过 MCP 的 `dsqp_execute` 工具暴露给 AI Agent：

```json
{
  "name": "dsqp_execute",
  "description": "执行 DSQP 操作。支持 9 个数据操作：insert/query/update/delete/transact/memory/watch/graph/actuate（另含 admin 管理通道，默认禁用）",
  "inputSchema": {
    "oneOf": [
      {
        "type": "object",
        "title": "insert — 写入数据",
        "properties": {
          "operation": {"const": "insert"},
          "table": {"type": "string", "description": "目标表名"},
          "data": {"type": "object", "description": "要插入的数据"},
          "mode": {"enum": ["create", "upsert"], "description": "create=仅插入 upsert=存在则更新"}
        },
        "required": ["operation", "table", "data"]
      },
      {
        "type": "object",
        "title": "query — 查询数据",
        "properties": {
          "operation": {"const": "query"},
          "table": {"type": "string", "description": "主表名"},
          "select": {"description": "返回字段。永远为数组。主表字段直接写名，关联表字段用点号：[\"name\", \"orders.amount\"]"},
          "filters": {"type": "object", "description": "过滤条件。运算符: > >= < <= = != $in $contains $or $and $not"},
          "query_text": {"type": "string", "description": "搜索文本（全文/向量/混合搜索）"},
          "page": {"type": "integer", "description": "页码，从 1 开始（唯一分页接口）"},
          "page_size": {"type": "integer", "description": "每页条数，默认 20"},
          "distinct": {"type": "boolean", "description": "去重"},
          "dry_run": {"type": "boolean", "description": "仅验证格式不执行"},
          "explain": {"type": "boolean", "description": "返回执行计划不执行"}
        },
        "required": ["operation", "table"]
      },
      {
        "type": "object",
        "title": "update — 更新数据",
        "properties": {
          "operation": {"const": "update"},
          "table": {"type": "string"},
          "filters": {"type": "object", "description": "匹配条件"},
          "data": {"type": "object", "description": "更新内容"}
        },
        "required": ["operation", "table", "filters", "data"]
      },
      {
        "type": "object",
        "title": "delete — 删除数据",
        "properties": {
          "operation": {"const": "delete"},
          "table": {"type": "string"},
          "filters": {"type": "object", "description": "匹配条件"}
        },
        "required": ["operation", "table", "filters"]
      },
      {
        "type": "object",
        "title": "transact — 事务操作",
        "properties": {
          "operation": {"const": "transact"},
          "mode": {"enum": ["saga", "pipeline", "begin", "commit", "rollback"], "description": "事务模式"},
          "steps": {"type": "array", "description": "事务步骤列表"}
        },
        "required": ["operation", "mode"]
      },
      {
        "type": "object",
        "title": "memory — AI 记忆管理",
        "properties": {
          "operation": {"const": "memory"},
          "action": {"enum": ["remember", "recall", "forget"], "description": "记忆操作"},
          "key": {"type": "string"},
          "value": {"description": "记忆内容（remember时使用）"},
          "query": {"type": "string", "description": "搜索条件（recall时使用）"}
        },
        "required": ["operation", "action"]
      },
      {
        "type": "object",
        "title": "watch — 实时订阅",
        "properties": {
          "operation": {"const": "watch"},
          "action": {"enum": ["start", "poll", "push", "stop"]},
          "table": {"type": "string"},
          "subscription_id": {"type": "integer"},
          "since": {"type": "integer"},
          "mode": {"enum": ["poll", "push"], "description": "poll=拉取 push=SSE推送"}
        },
        "required": ["operation", "action"]
      },
      {
        "type": "object",
        "title": "graph — 图/知识图谱",
        "properties": {
          "operation": {"const": "graph"},
          "action": {"enum": ["add_edge", "query_edge", "query_degree", "top_nodes", "kg_add", "kg_query", "kg_path"]},
          "data": {"type": "object"}
        },
        "required": ["operation", "action"]
      },
      {
        "type": "object",
        "title": "actuate — 执行动作",
        "properties": {
          "operation": {"const": "actuate"},
          "target": {"enum": ["device", "service", "notification", "internal"], "description": "部署自定义目标以 x- 扩展表达，不进标准枚举"},
          "action": {"type": "string", "description": "动作名称（需在白名单中）"},
          "params": {"type": "object", "description": "动作参数"},
          "meta": {"type": "object", "description": "意图容器（v1.6）：why/approval/confirm_token/note"}
        },
        "required": ["operation", "target", "action"]
      }
    ]
  }
}
```

> **为什么用 `oneOf`（discriminated union）而不是扁平结构？**
>
> MCP 的 `inputSchema` 需要精确描述每种操作的参数。9 个数据操作的参数差异很大（insert 需要 data、watch 需要 subscription_id、actuate 需要 target）。用 `oneOf` 让 AI 清楚地看到每种操作需要什么参数，而不是面对一个包含 20+ 字段的扁平对象。这显著降低了 AI 构造错误参数的概率。

> **v1.6**：所有操作的 inputSchema 均可携带 `meta` 意图容器（`why` / `approval` / `confirm_token` / `note`），毁灭性操作必填 `meta.why`——详见 10.3.16 意图闸门。

### 8.2 AI Agent 的完整使用流程

```
1. AI 发送 initialize → 与 MCP Server 握手
2. AI 发送 tools/list → 获取 dsqp_execute 工具定义
3. AI 发送 resources/read "pks://schema" → 了解数据库有哪些表和字段
4. AI 根据用户自然语言，构造 DSQP 请求：
   用户："帮我查北京的活跃用户，只要名字和年龄"
   AI 生成：
   {
     "operation": "query",
     "table": "users",
     "select": ["name", "age"],
     "filters": {"city": "北京", "status": "active"}
   }
5. 数据库执行 → 返回结果 → AI 展示给用户
```

### 8.3 MCP Schema 增强格式

MCP 通过 `resources/read "pks://schema"` 返回完整的表元信息（字段类型、枚举值、关联关系），AI 据此构造正确的 DSQP 请求：

```json
{
  "tables": {
    "users": {
      "fields": [
        {"name": "id", "type": "i64", "primary_key": true},
        {"name": "name", "type": "string"},
        {"name": "age", "type": "i64", "examples": [25, 30, 45]},
        {"name": "status", "type": "string", "enum": ["active", "inactive", "banned"]}
      ],
      "relations": {
        "orders": {"key": "id", "target_key": "user_id", "type": "one_to_many"},
        "addresses": {"key": "id", "target_key": "user_id", "type": "one_to_many"}
      }
    },
    "orders": {
      "fields": [
        {"name": "order_id", "type": "i64", "primary_key": true},
        {"name": "user_id", "type": "i64"},
        {"name": "amount", "type": "f64"},
        {"name": "status", "type": "string", "enum": ["pending", "shipped", "delivered", "cancelled"]}
      ],
      "relations": {
        "users": {"key": "user_id", "target_key": "id", "type": "many_to_one"}
      }
    }
  }
}
```

AI 拿到 schema 后可以知道：
- 每个字段的**类型**（age 是 i64，不会写字符串）
- 字段的**枚举值**（status 只能是 active/inactive/banned）
- 字段的**示例值**（age 的合理范围）
- 表之间的**关联关系**和 JOIN 路径

---

## 九、协议版本历史

| 版本 | 日期 | 变更 |
|------|------|------|
| v0.3 | 2026-05 | 初始版本，19 种操作 |
| v0.5 | 2026-06-05 | 多表关联、跨表过滤、Entity Graph |
| v1.0 | 2026-06-13 | 精简为 8 个操作、智能路由、select 投影、完整业务架构定义 |
| v1.1 | 2026-06-13 | 数学运算符（>/≥/</≤）、1层/2层语法糖+自动推断、智能错误响应、游标分页、类型自动转换、dry_run 预校验、Schema 增强 |
| v1.2 | 2026-06-13 | 8→9 操作：增加 watch（实时订阅）、actuate（执行动作）；insert 增加 upsert 模式；DSQP 从数据库查询协议升级为 AI 与系统交互的统一协议 |
| v1.3 | 2026-06-13 | 技术评审后增强：标准错误码体系（retryable 标志）；聚合语法扩展（sum/min/max/having）；嵌套字段路径；指纹规范化规则；两层缓存区分；缓存互斥锁；动态语言桥接错误处理；actuate 三层安全防护（SSRF+RBAC+确认）；admin 默认禁用+确认；审计日志；敏感数据掩码；MCP inputSchema discriminated union；watch SSE 推送模式；cursor 语义明确化 |
| v1.4 | 2026-06-13 | select/filters 统一为点号格式（消除 1层/2层 判断）；幂等性支持（idempotency_key）；pipeline 部分失败返回格式；memory 作用域（session/agent/user）；图操作与表数据耦合（node_type/node_id）；传输层加密要求（TLS 1.2+） |
| v1.5 | 2026-06-13 | 新增"快速开始"章节；速率限制规范（6 项默认限制）；分布式追踪（trace_id/span_id） |
| v1.6 | 2026-08-25 | 意图闸门：meta 意图容器（why/approval/confirm_token/note）；毁灭性操作判定机制；三层闸门（标签匹配→影响预计算→审批）；pending_confirmation 状态 + confirm_token 挑战-响应（全值指纹含 meta.why/一次性原子消费/TTL 5 分钟）；确认链安全加固（ADR-039）：主体作用域隔离、TOCTOU 临界区、internal call 整链预检、token 生命周期审计；TOCTOU 复核容差模型；幂等×pending 三规则（作用域键 = 主体 + 键）；observe/enforce 治理档位；标签晋升防蠕变（TTL/上限/人工转正）；审批双档（record-only/verify）；审计扩展；admin 意图策略（security_policy + 4 个 policy action）；新增错误码 META_WHY_REQUIRED / INTENT_MISMATCH / CONFIRM_INVALID / APPROVAL_REQUIRED。协议硬债收口：变更响应统一 `rows_affected`（删除 deleted/inserted/updated/affected 旧写法）；聚合唯一对象格式（`aggregate.aggregates` 的 function/field/alias）；分页唯一口径 `page`/`page_size`（删除 limit/cursor/offset 对外暴露，响应含 total/has_more）；顶层 `confirm` 通道与 `CONFIRM_REQUIRED` 错误码物理删除（确认唯一通道 = pending_confirmation + meta.confirm_token）；`x-` 命名空间扩展点；actuate target 补 `notification`；`response_format` 载荷格式协商（json/arrow）；错误码统一 `OPERATION_NOT_SUPPORTED` |

---

## 十、优缺点分析与安全要求

### 10.1 优点

| # | 优点 | 说明 |
|---|------|------|
| 1 | AI 首次正确率 99.5% | SQL 约 80%，数量级差距 |
| 2 | 零注入风险 | JSON 结构化，不可能注入 |
| 3 | 9 个数据操作覆盖全部场景 | 学习成本极低 |
| 4 | 声明式 | AI 只描述意图，不描述执行方式 |
| 5 | 统一协议 | 一套 JSON 搞定数据 + 设备 + 服务 |
| 6 | 数据库无关 | 不绑定任何具体数据库 |
| 7 | 智能路由 | 自动选择最优执行引擎 |
| 8 | 自动推断多表关联 | AI 用 1 层写法，数据库自动 JOIN |
| 9 | Token 节省约 43% | 比 SQL 更紧凑 |
| 10 | 智能错误响应 | 错误时返回修正建议 |

### 10.2 已通过架构解决的缺点

**DSQP 覆盖 90% 的日常操作，剩余 10% 的复杂场景由架构层（动静分离）解决，不需要在协议层弥补。**

```
┌──────────────────────────────────────────────────────────────┐
│                     完整架构解决方案                          │
│                                                              │
│  所有请求首先经过指纹缓存层：                                  │
│                                                              │
│  指纹 = hash(表元信息 + 操作类型 + 查询结构)                  │
│                                                              │
│  ┌─────────────────────────────────────────────────┐        │
│  │           指纹缓存层（简单 + 复杂 都生效）         │        │
│  │                                                   │        │
│  │  请求到达 → 生成指纹                               │        │
│  │     │                                             │        │
│  │     ├── 缓存命中 → 直接用缓存的模板/结果执行        │        │
│  │     │   （跳过 DSQP 解析，跳过 SQL 生成）           │        │
│  │     │                                             │        │
│  │     └── 缓存未命中 → 走下方首次路径                  │        │
│  └─────────────────────────────────────────────────┘        │
│                      │ 缓存未命中                             │
│                      ▼                                       │
│  ┌─────────────────────────────────────────────────┐        │
│  │  90% 简单操作（指纹未命中时）                       │        │
│  │  ├── DSQP 解析 → PKS-DB 直接执行                   │        │
│  │  ├── 生成指纹 → 缓存（指纹 → DSQP 执行模板）        │        │
│  │  └── 下次相同结构 → 指纹命中 → 跳过解析              │        │
│  └─────────────────────────────────────────────────┘        │
│                                                              │
│  ┌─────────────────────────────────────────────────┐        │
│  │  10% 复杂操作（指纹未命中时）                       │        │
│  │  ├── DSQP 描述意图 → Rust 高速服务层               │        │
│  │  ├── PyO3 → Python 生成 SQL → SQLX 执行            │        │
│  │  ├── 生成指纹 → 缓存（指纹 → SQL 模板）             │        │
│  │  └── 下次相同结构 → 指纹命中 → 跳过 Python          │        │
│  └─────────────────────────────────────────────────┘        │
│                                                              │
│  结论：简单和复杂，首次之后都走指纹高速通道                     │
└──────────────────────────────────────────────────────────────┘
```

| 常见疑虑 | 架构层面的解决方式 |
|----------|-------------------|
| 窗口函数（ROW_NUMBER）| Python 生成含窗口函数的 SQL → SQLX 执行 → 缓存 |
| CTE 递归查询 | Python 生成 WITH RECURSIVE → SQLX 执行 → 缓存 |
| 复杂子查询嵌套 | Python 生成嵌套 SQL → SQLX 执行 → 缓存 |
| 多表复杂 JOIN 条件 | Python 生成精确 JOIN SQL → SQLX 执行 → 缓存 |
| GROUP BY HAVING | Python 生成聚合 SQL → SQLX 执行 → 缓存 |

**关键点**：这些复杂操作首次走 Python 动态语言（慢路径），但生成后会被缓存为指纹+SQL模板。后续相同结构的请求直接走 Rust 高速通道（~100μs），性能和手写 SQL 一样快。

### 10.3 仍需在协议层规范的弥补项

#### 10.3.1 执行计划预检（explain）

AI 可以在执行前预检查询计划，了解性能影响：

```json
// 请求：
{
  "operation": "query",
  "table": "users",
  "filters": {"name": {"$contains": "张"}},
  "explain": true
}

// 响应：
{
  "explain": {
    "engine": "bitcask_full_scan",
    "estimated_rows": 5000000,
    "estimated_time_ms": 2000,
    "warning": "全表扫描，建议在 name 字段添加全文索引",
    "suggestion": {"index_type": "text", "field": "name"}
  }
}
```

#### 10.3.2 actuate 安全规范

`actuate` 操作执行设备控制或服务调用，安全要求最严格。必须同时满足以下三层防护：

**第一层：白名单限制**

```json
// 服务端配置白名单：
{
  "actuate_whitelist": {
    "device": ["turn_on", "turn_off", "set_value"],
    "service": ["send_email", "send_notification", "log_event"],
    "internal": ["call"]
  }
}

// 白名单外的 action 被拒绝：
{
  "error": "action 'delete_user' 未在安全白名单中",
  "error_code": "ACTION_NOT_ALLOWED",
  "allowed_actions": {"service": ["send_email", "send_notification"]}
}
```

**第二层：SSRF 防护**（防止 AI 通过 actuate 访问内网）

```json
// 禁止的 actuate 请求示例：
{
  "operation": "actuate",
  "target": "service",
  "action": "http_request",
  "params": {"url": "http://192.168.1.1/admin", "method": "POST"}
}

// 被拦截：
{
  "error": "目标地址 '192.168.1.1' 为内网地址，已被安全策略拦截",
  "error_code": "SSRF_BLOCKED",
  "reason": "actuate 不允许访问内网地址（10.x / 172.16-31.x / 192.168.x / localhost）且禁止重定向到内网"
}
```

**第三层：频率限制与敏感操作确认**

| 防护规则 | 限制 |
|----------|------|
| 内网地址拦截 | 禁止访问 10.x / 172.16-31.x / 192.168.x / 127.x / localhost |
| URL 白名单（可选） | 只允许访问配置的域名列表 |
| 请求频率限制 | 每个 Agent 每分钟最多 60 次 actuate |
| 敏感操作确认 | `target: "device"` 的操作需要二次确认（confirm 参数） |
| 参数长度限制 | params 的 JSON 不超过 10KB |

敏感操作确认示例（v1.6 挑战-响应，唯一确认通道）：
```json
// 首次请求（需确认的敏感操作，携带意图声明）：
{
  "operation": "actuate",
  "target": "device",
  "action": "turn_off",
  "params": {"device_id": "server-1"},
  "meta": {"why": "maintenance_poweroff"}
}
// 响应（pending_confirmation 非错误状态，含后果摘要与确认令牌）：
{"status": "pending_confirmation", "impact": {"estimated_rows": 1, "reversibility": "reversible"}, "confirm_token": "ctk_abc123", "message": "确认关闭设备 server-1？"}

// 确认重发（同一请求 + meta.confirm_token）：
{
  "operation": "actuate",
  "target": "device",
  "action": "turn_off",
  "params": {"device_id": "server-1"},
  "meta": {"why": "maintenance_poweroff", "confirm_token": "ctk_abc123"}
}
// 响应：{"status": "executed", "action": "turn_off", "device_id": "server-1"}
```

#### 10.3.3 版本协商

请求中携带协议版本，响应中返回服务端当前版本与支持的操作列表：

```json
// 请求头（HTTP 双落点之二）：
"dsqp-version": "1.0"

// 或请求体一等字段（嵌入式/MCP/HTTP 全通道；header 与 body 同时出现时 body 优先）：
{ "operation": "query", "table": "t", "protocol_version": "1.0" }

// 响应中（仅请求显式声明版本时回显——协商驱动；未声明响应不含以下两字段，wire 零变化）：
{
  "protocol_version": "1.6",
  "supported_operations": ["select", "insert", "upsert", "update", "delete", "bulk_insert", "bulk_upsert", "aggregate", "observe", "actuate", "subscribe", "remember", "recall", "forget", "saga", "pipeline", "call", "begin", "commit", "rollback", "..."]
}
```

**版本语义（2026-09-06 plan35 落地定稿）**：

- 服务端当前版本 = **v1.6**（与 §九 版本历史表对齐）；支持集 = `1.0`..=`1.6`
  （"加不加删"原则下 1.0 起全部 1.x 声明语义仍成立）。
- 请求**未声明**版本：按服务端当前版本处理，响应不回显版本字段（存量客户端
  与既有部署 wire 零变化）。
- 声明**在支持集内**：放行，响应回显 `protocol_version`（服务端实际版本）与
  `supported_operations`（wire 原子操作全集，由实现宏单一事实源派生——§2.0
  速查表的 `query`/`transact`/`memory`/`watch`/`graph` 是 MCP 路由面动作名，
  wire 上分别对应 select / saga+pipeline / remember·recall·forget /
  observe+subscribe / graph_* 族）。
- 声明**更高版本或非法格式**：拒绝（`INVALID_REQUEST`，错误消息含支持集供
  客户端自愈）——fail-closed：静默按旧语义解释未知版本 = 静默错误结果，重于
  拒绝。
- 实现校验点：executor dispatch 入口（一切副作用之前——协商失败不消耗幂等键/
  触发闸门 token）。

遵循"加不加删"原则：只增加操作和参数，永不删除或修改已有语义。
规范↔代码零漂移由 `tests/dsqp_spec_drift_tests.rs` 门禁双向保障（§2.0 操作表
存在性 + §九 最新版本 == 实现常量；任一侧单方面演进即红）。

#### 10.3.4 批量操作上限与资源控制

| 限制项 | 上限 | 说明 |
|--------|------|------|
| 单次 transact 操作数 | ≤ 20 步 | 防止超大批量事务和死循环 |
| transact pipeline | 禁止循环引用（检测 DAG） | 防止死循环 |
| transact 总执行超时 | 30 秒 | 防止长时间阻塞 |
| insert 单次行数 | 10000 | 防止超大写入 |
| watch 订阅数 | 50 | 每个 Agent 最多 50 个订阅 |
| query 返回行数 | 10000 | 超过截断并返回 `RESULT_TRUNCATED` |
| 向量维度 | ≤ 4096 | 防止 DoS（超大数组） |
| actuate 请求频率 | 60 次/分钟/Agent | 防止滥用 |
| actuate params 大小 | ≤ 10KB | 防止超大参数 |
| 动态语言生成超时 | 5 秒 | 防止 Python 阻塞服务 |

超过上限返回错误：
```json
{
  "error": "单次事务操作数超过上限（当前: 150, 上限: 100）",
  "error_code": "BATCH_LIMIT_EXCEEDED",
  "limit": 100,
  "current": 150,
  "retryable": false
}
```

#### 10.3.5 admin 操作安全

`admin` 操作（backup/restore/create_table/drop_table）具有破坏性：

- **默认禁用**：需要服务端显式配置 `admin_enabled: true`
- **意图声明与确认**：毁灭性操作（drop_table/restore 等）必填 `meta.why`；影响预计算超阈值走 `pending_confirmation` 挑战-响应（`meta.confirm_token`）
- **审计日志**：所有 admin 操作记录完整的操作者、时间、参数

```json
// 首次请求（携带意图声明）：
{"operation": "admin", "action": "drop_table", "table": "temp_data", "meta": {"why": "migration_cleanup"}}
// 响应：{"status": "pending_confirmation", "impact": {"table": "temp_data", "estimated_rows": 0, "reversibility": "irreversible"}, "confirm_token": "ctk_xyz789", "message": "确认删除表 temp_data？此操作不可恢复"}

// 确认重发：
{"operation": "admin", "action": "drop_table", "table": "temp_data", "meta": {"why": "migration_cleanup", "confirm_token": "ctk_xyz789"}}
// 响应：{"status": "executed", "action": "drop_table", "table": "temp_data"}
```

> **v1.6 升级（DC-1，ADR-034）**：确认唯一通道 = `pending_confirmation` 状态 + `meta.confirm_token`（挑战-响应：token 绑定操作全值指纹——键名排序 + 标准 JSON 序列化、值参与哈希；一次性消费；TTL 默认 5 分钟）。顶层 `confirm` 字段、`confirm_required`/`confirm_token` 错误通道字段与 `CONFIRM_REQUIRED` 错误码已**物理删除**，不留兼容读取尾巴。详见 10.3.16。

#### 10.3.6 审计日志与合规

所有 DSQP 请求（尤其是 `actuate`、`admin`、`delete`）必须记录审计日志：

```json
{
  "timestamp": "2026-06-13T10:30:00Z",
  "agent_id": "claude-session-abc",
  "operation": "delete",
  "table": "users",
  "filters": {"id": 42},
  "result": "success",
  "rows_affected": 1,
  "ip": "192.168.1.100"
}
```

#### 10.3.7 敏感数据掩码

Schema 中标记 `sensitive: true` 的字段，响应中自动脱敏：

```json
// Schema 定义：
{"name": "phone", "type": "string", "sensitive": true}

// 查询响应（自动脱敏）：
{"name": "张三", "phone": "138****5678"}
```

#### 10.3.8 分页语义

- `page`/`page_size` 是**唯一分页接口**（ADR-010）：`page` 从 1 开始，`page_size` 默认 20
- 响应返回 `total`（符合条件总行数，不受 page_size 影响）与 `has_more`（是否还有更多数据）
- 游标（cursor）、偏移（offset）是服务端**内部实现优化**（键集分页/seek 法），不对调用方暴露
- **v1.6 澄清（D13）**：`RESULT_TRUNCATED` 与 `has_more` 分工——常规分页场景由 `total`/`has_more` 表达"还有下一页"；`RESULT_TRUNCATED`（warnings 通道）仅用于**服务端硬上限**触发的一次性截断（如绝对行数上限），两者互斥不叠加。

#### 10.3.9 传输层加密

DSQP 流量不得以明文穿越不可信网络。满足方式（二选一）：

| 方式 | 配置 |
|------|------|
| **进程内 TLS 终止**（F59，feature `tls`） | `[tls]` 段 `enabled=true` + 证书/私钥 PEM 路径（rustls，TLS 1.2+/1.3） |
| **部署层反向代理终止** | 进程保持明文监听（仅 loopback/内网），TLS 由 nginx/k8s ingress 等承担 |

> 原文"HTTP 模式强制 HTTPS"（v1.4）语义化为上述两种合法路径——嵌入式/一体机
> 形态用进程内 TLS（单二进制自足），云原生/传统部署用反代终止（证书运维
> 白拿）。stdio 模式建议在受信任环境中使用（不变）。

#### 10.3.10 速率限制

DSQP Server 应实现全局速率限制，防止恶意或失控的 AI Agent 耗尽资源：

| 资源 | 默认限制 |
|------|---------|
| 单 Agent 每秒请求数 | 100 QPS |
| 单次查询返回行数 | 10,000 行（强制上限） |
| 单 Agent 并发 watch 订阅数 | 50 个 |
| transact 最大步骤数 | 20 步 |
| 向量维度上限 | 4,096 维 |
| 单个请求体大小 | 1 MB |

超过限制返回 `RATE_LIMITED` 错误码（`retryable: true`）。

#### 10.3.11 分布式追踪

所有 DSQP 请求应携带 `trace_id`，响应中返回 `trace_id` 和 `span_id`，便于分布式环境中追踪请求链路：

```json
// 请求
{"operation": "query", "table": "users", "filters": {"age": {">": 20}}, "trace_id": "abc-123"}

// 响应
{"status": "success", "data": [...], "trace_id": "abc-123", "span_id": "span-456"}
```

> `trace_id` 为可选字段。若请求未携带，服务端自动生成 UUID 作为 trace_id 并在响应中返回。

#### 10.3.12 幂等性支持

对于网络重试场景，AI 可以携带 `idempotency_key` 确保操作不重复执行：

```json
{
  "operation": "insert",
  "table": "orders",
  "data": {"user_id": 1, "amount": 99.9},
  "idempotency_key": "order_20260613_user1_999"
}
```

- 相同 `idempotency_key` 的重复请求直接返回首次结果，不重复执行
- `idempotency_key` 有效期 24 小时
- `insert(mode: upsert)` 天然幂等（基于主键），但普通 `insert` / `update` / `delete` 不幂等

#### 10.3.13 pipeline 部分失败

当 `transact` 的 pipeline 模式中某步骤失败且 `error_policy: continue`，响应包含每步骤状态：

```json
{
  "operation": "transact",
  "mode": "pipeline",
  "status": "partial_success",
  "steps": [
    {"step": 1, "action": "query", "status": "success", "data": [...]},
    {"step": 2, "action": "insert", "status": "failed", "error": "字段验证失败"},
    {"step": 3, "action": "update", "status": "skipped", "reason": "依赖步骤2的输出"}
  ],
  "overall_status": "partial_success"
}
```

#### 10.3.14 memory 操作作用域

`memory` 操作的记忆有明确的作用域：

| 作用域 | 说明 | 生命周期 |
|--------|------|---------|
| `session` | 当前会话（默认） | 会话结束即清除 |
| `agent` | 当前 Agent 全局 | 跨会话持久 |
| `user` | 当前用户 | 跨 Agent 共享 |

```json
// 记住用户偏好（用户级别，跨会话）
{
  "operation": "memory",
  "action": "remember",
  "key": "preferred_language",
  "value": "中文",
  "scope": "user"
}

// 回忆用户偏好
{
  "operation": "memory",
  "action": "recall",
  "query_text": "语言偏好",
  "scope": "user"
}
```

#### 10.3.15 图操作与表数据耦合

`graph` 操作中的节点可以映射到具体表的行，通过 `node_type` 和 `node_id` 关联：

```json
// 添加用户之间的关系边（节点映射到 users 表的行）
{
  "operation": "graph",
  "action": "add_edge",
  "data": {
    "from": {"node_type": "users", "node_id": 1},
    "to": {"node_type": "users", "node_id": 2},
    "edge_type": "follows"
  }
}

// 查询用户1的关注者（返回 users 表的行数据）
{
  "operation": "graph",
  "action": "query_edge",
  "data": {
    "node_type": "users",
    "node_id": 1,
    "edge_type": "follows",
    "direction": "in",
    "return_data": true
  }
}
// 返回：[{"id": 2, "name": "李四", ...}, {"id": 3, "name": "王五", ...}]
```

#### 10.3.16 意图闸门（meta 意图声明，v1.6 新增）

**设计目标**：让 AI 的每一次高危操作都携带**机器可校验的意图声明**（`meta.why`），系统在执行前判定"意图与操作是否匹配"，不匹配即拦截——把"AI 误操作"从人工事后追责升级为协议层事前拦截。

**meta 容器**（请求顶层新增字段）：

| 字段 | 类型 | 说明 |
|------|------|------|
| `meta.why` | string | 意图标签 ID，受限字符集 `^[a-z][a-z0-9_]*$`，与表策略标签集**字面量精确匹配**（不支持通配符、无大小写变体）。毁灭性操作必填 |
| `meta.note` | string | 自由文本旁注，仅入审计，不参与匹配 |
| `meta.approval` | object | 审批凭据（需要审批的操作，见"审批双档"） |
| `meta.confirm_token` | string | 二次确认令牌（挑战-响应，见下） |

> 顶层 `confirm` 字段与 `CONFIRM_REQUIRED` 错误码已**物理删除**（v1.6 DC-1，ADR-034）——确认唯一通道 = `pending_confirmation` 状态 + `meta.confirm_token`，无兼容读取尾巴。

```json
// 示例：带意图声明的删除
{
  "operation": "delete",
  "table": "orders",
  "filters": {"expired": true},
  "meta": {"why": "clean_expired", "note": "清理过期订单"}
}
```

**毁灭性操作判定（机制而非名单）**：

| 判定规则 | 说明 |
|----------|------|
| `delete` + `"filters": {}` | 全表删除，视为毁灭性 |
| admin `drop_table` / `restore` | 结构性破坏 |
| actuate | 由部署白名单条目的 `destructive` 标记位判定；`target: "internal"` 的 call 递归按被调用操作自身规则判定 |

具体动作名不写入标准——协议只定义判定机制，名单由部署配置。internal call 的嵌套操作在闸门**预检阶段整体判定**（ADR-039）：任一环节触发 `pending_confirmation` 时，token 发放在**外层请求**的指纹上，执行中途不悬停、不逐层发放。

**三层闸门**（成本递增，逐层短路）：

| 层 | 判定内容 | 拦截动作 | 放行动作 |
|----|---------|---------|---------|
| L1 标签匹配 | `meta.why` ∈ 表策略标签集 | 缺 why → `META_WHY_REQUIRED`；不命中且 enforce 档 → `INTENT_MISMATCH` | 进入 L2 |
| L2 影响预计算 | 估算影响行数 + 可逆性 | 返回 `pending_confirmation`（含 impact 摘要 + confirm_token） | 进入 L3 或执行 |
| L3 审批 | `meta.approval` 凭据校验 | `APPROVAL_REQUIRED` | 执行 |

**治理档位**（表级 `governance_mode`）：

| 档位 | 行为 |
|------|------|
| `observe` | 放行 + 响应 warnings 回传 `INTENT_MISMATCH` + 强制审计（`intent_match_result: "observed"`）。告警导出通道（Webhook/邮件等）由部署配置，标准不定义 |
| `enforce` | 标签不命中即拦截，返回 `INTENT_MISMATCH` |

**pending_confirmation 响应**（独立状态，非 error 通道）：

```json
{
  "status": "pending_confirmation",
  "impact": {
    "table": "orders",
    "operation": "delete",
    "estimated_rows": 15230,
    "reversibility": "irreversible",
    "delete_mode": "filtered"
  },
  "confirm_token": "ctk_9f3a...",
  "expires_at": "2026-08-25T10:35:00Z",
  "message": "预计删除 15,230 行且不可逆，请确认后重发"
}
```

AI 将 `confirm_token` 原样放入 `meta.confirm_token` 重发同一请求即完成确认。

**confirm_token 挑战-响应规则**：

- token 绑定**操作指纹** = SHA-256(规范化序列化(`operation`, `table`, `filters`/`action`/`params` 的**全值**——键名递归排序 + 标准 JSON 序列化，禁止忽略值, `meta.why`（原值参与，确认期间不得换标签）, `estimated_rows`, `issued_at`))
- **一次性消费**（原子 test-and-set：并发确认恰好一个成功）；失效对部署内全部实例生效；TTL 默认 5 分钟（RECOMMENDED）
- **主体作用域**：token 的发放/消费/作废记录按承载层认证主体（`agent_id` 注入口径）隔离——跨主体呈现的 token 在另一主体作用域内不存在，必拒。无认证部署主体取常量，隔离自然退化（ADR-039）
- 指纹不符 / 过期 / 已消费 / 跨主体 → `CONFIRM_INVALID`（换 filters 或换 why 复用旧 token 必被拒）

**安全边界（ADR-039）**：confirm_token 证明的是**同一主体通道内的操作连续性**（重发与被确认请求指纹一致），不证明"人类在场"——确认重发走的仍是与原请求相同的通道和主体。需要人类背书作为放行前提的部署必须用审批 verify 档（工单一次性消费记录即人类批准证据）。

**TOCTOU 复核**（确认后、执行前复核影响行数；复核与执行构成不可分割临界区——同事务或等价串行化，容差覆盖自然漂移、不覆盖主动竞速）：

| 实际行数 vs 快照 | 处置 |
|-----------------|------|
| 实际 ≤ 快照 | 放行 |
| 超出 ≤ 容差（默认 10% 且至少 1 行，可配） | 放行 + 警告审计 |
| 超出 > 容差 | 拦截，token 作废，要求重新确认 |

**幂等键 × pending 三规则**（缓存作用域键 = 认证主体 + `idempotency_key`，不同主体复用同一键值互不可见——ADR-039）：

1. pending 拦截时携带 `idempotency_key` → 服务端缓存拦截状态（含 confirm_token，缓存 TTL 与 token TTL 一致），同键重试返回**相同** pending 响应，不换发新 token
2. 确认请求与首次同键 → 确认成功后键标记已消费，后续同键请求返回执行结果，不重复执行
3. 键已消费但 token 缺失/不一致 → `CONFIRM_INVALID`

**审批双档**：

| 档位 | 行为 |
|------|------|
| record-only（默认） | 格式校验 + 审计留痕，不验证工单状态 |
| verify（可选） | ApprovalVerifier 抽象接口：校验状态 + 授权范围 + 行数上限 + 一次性消费（消费记录按主体作用域隔离并入审计链，校验输入含消费主体——他人已批工单跨主体消费必拒）。标准只定接口语义，不规定工单系统对接方式 |

**标签晋升防蠕变**：

- 临时标签必须带 TTL（默认 7 天，RECOMMENDED）；每表临时标签上限默认 20，**超限 fail-closed** 返回 `INTENT_MISMATCH`
- 命中阈值（默认 10 次）仅为提醒信号，通过审计事件（`intent_match_result: "observed"`）由部署侧监控订阅，标准不定义提醒通道
- **晋升必须人工裁定**：治理角色通过 admin `set_intent_policy` 将临时标签转正，操作入审计链（操作人/理由/时间戳）；**禁止自动晋升**

**审计扩展**（10.3.6 审计记录新增字段）：

| 字段 | 说明 |
|------|------|
| `meta.why` / `meta.approval` | 原值留痕 |
| `intent_match_result` | `matched` / `observed` / `blocked` |
| token 生命周期事件 | `issued` / `consumed` / `invalidated` 各记一条（主体、指纹摘要、失效原因：过期/指纹不符/跨主体/并发竞争败者）——取证重建确认链的唯一依据（ADR-039） |

---

## 十一、DSQP 与 PKS-DB 的相互论证

### 11.1 为什么需要相互论证

DSQP 作为协议规范，需要证明其设计不是空中楼阁——**协议的可执行性必须由参考实现来验证**。PKS-DB 作为参考实现，也需要证明其能力可以被标准化的方式描述和接入。

```
┌─────────────────────────────────────────────────────────┐
│  DSQP 协议（操作描述层）                                  │
│  "AI 应该用什么格式描述操作意图"                          │
└─────────────────────────────────────────────────────────┘
                          │
                          │ 相互论证
                          ▼
┌─────────────────────────────────────────────────────────┐
│  PKS-DB 数据库（执行层）                                  │
│  "60+ 篇顶会论文证明 DSQP 描述的意图能被高效执行"          │
└─────────────────────────────────────────────────────────┘
```

- **DSQP 的先进性** → 通过 PKS-DB 的论文和实现来证明
- **PKS-DB 的信创价值** → 通过 DSQP 的标准化来放大

### 11.2 DSQP 9 个数据操作与 PKS-DB 引擎的映射

| DSQP 操作 | PKS-DB 引擎 | 学术基础 |
|-----------|-------------|---------|
| `query`（点查）| Bitcask 引擎 | LSM-Tree，O(1) 点查 |
| `query`（向量搜索）| HNSW / IVF-PQ / DiskANN | 近似最近邻检索论文 |
| `query`（全文检索）| BM25 倒排索引 | 信息检索经典算法 |
| `query`（混合搜索）| RRF 融合 | Reciprocal Rank Fusion |
| `query`（列存扫描）| PAX 引擎 | 列式存储，只读请求列 |
| `query`（自动 JOIN）| Entity Graph + BFS | 图遍历算法 |
| `insert` | Bitcask / PAX / AutoEmbed | 自动向量化 |
| `transact`（Saga）| Saga 补偿事务 | 分布式事务论文 |
| `watch` | Observe + Subscription | 增量事件流 |
| `graph` | Graph Engine + KG Engine | 知识图谱推理 |
| `memory` | AI Memory Module | MemGPT 思路 |
| `actuate` | 外部服务桥接 | 标准化接口 |
| `admin` | 管理接口 | 运维标准 |

### 11.3 智能路由依赖 PKS-DB 的多引擎能力

DSQP 的核心设计——AI 只描述意图，数据库自动选择执行路径——依赖 PKS-DB 的以下能力：

```
AI 发送：{"operation": "query", "table": "docs", "query_text": "Rust数据库"}

PKS-DB 智能路由决策：
  1. 表有向量字段？  → 有 → 检查 query 文本能否生成向量
  2. 能否生成向量？  → 能 → HybridSearch（BM25 + HNSW，RRF 融合）
  3. 数据量？        → >1000万 → DiskANN（磁盘向量索引）
  4. 返回 top_k=10 结果
```

**AI 不知道也不需要知道**：向量维度、索引类型、相似度算法、融合权重。

### 11.4 性能数据

DSQP 查询在 PKS-DB 上的典型延迟：

| 场景 | 延迟 | 说明 |
|------|------|------|
| 主键点查（Bitcask）| <5μs | O(1) 哈希查找 |
| 向量搜索（HNSW，100万数据）| <1ms | 近似最近邻 |
| 全文检索（BM25）| <10ms | 倒排索引 |
| 混合搜索（BM25 + HNSW）| <15ms | RRF 融合 |
| 指纹缓存命中（模板填充）| ~100μs | 跳过解析/生成 |
| 列存扫描（PAX）| <50ms | 只读请求列 |
| Python 桥接首次（复杂 SQL）| ~10ms | 含 SQL 生成 |

### 11.5 信创标准建议

在提交国家/行业标准时，建议的材料结构：

| 材料 | 内容 |
|------|------|
| **协议规范** | 本文档（dsqp.md） |
| **参考实现** | PKS-DB 源码 + 性能报告 |
| **对标分析** | 与 SQL/GraphQL/MCP 的对比（第一章 1.4 节） |
| **安全分析** | 第六章 + 第十章（注入防护、白名单、SSRF、加密） |
| **学术支撑** | 60+ 顶会论文列表（PKS-DB 底层技术） |
| **第三方采用** | 至少 2 个外部采用方的测试报告 |

**核心论点**：DSQP 是中国原创的 AI 系统交互协议，PKS-DB 是其高性能参考实现。两者组合解决了"AI 安全操作后端系统"这一国家高度重视的问题。

---

## 十二、术语表

| 术语 | 解释 |
|------|------|
| **DSQP** | Declarative System Query Protocol（声明式系统查询协议），用 JSON 结构声明操作意图，一套协议替代 SQL + REST API + MQTT |
| **operation** | 操作类型，DSQP 必填字段，取值为 9 个数据操作之一（另含 admin 管理通道，默认禁用，schema 枚举共 10 值）：insert/query/update/delete/transact/memory/watch/graph/actuate |
| **MCP** | Model Context Protocol，AI Agent 与外部工具连接的传输协议 |
| **智能路由** | 数据库根据请求内容自动选择最优执行路径（引擎/索引/策略） |
| **指纹** | 根据查询结构生成的唯一标识，用于 SQL 模板缓存 |
| **select 投影** | 指定返回哪些字段，未列出的字段不返回 |
| **filters 过滤** | 指定查询条件，只返回符合条件的数据 |
| **点号路径** | select/filters 中用 `表名.字段名` 格式指定关联表字段，如 `orders.amount`。不写表名前缀时自动推断到主表 |
| **自动推断** | 当字段不在主表中，数据库通过 Entity Graph 自动找到关联表并 JOIN |
| **页码分页** | `page`/`page_size` 唯一分页接口：`page` 从 1 开始，响应返回 `total` + `has_more`，翻页时 `page`+1。游标/偏移是服务端内部实现优化，不对调用方暴露 |
| **dry_run** | 预校验模式，只验证请求格式不执行查询 |
| **distinct 去重** | 返回不重复的值，常用于标签/类型查询 |
| **动静分离** | 固定的走静态语言（Rust 高速），变动的走动态语言（Python 等） |
| **Entity Graph** | PKS-DB 内部的表关联关系图，用于自动推断多表 JOIN 路径 |
| **Saga** | 一种事务模式，失败时自动执行补偿操作 |
| **TTL** | Time To Live，数据过期时间（秒） |
| **向量搜索** | 根据数据的数学向量相似度进行搜索（如"找相似的文档"） |
| **全文检索** | 根据文本内容的相关性进行搜索（如"搜索包含'数据库'的文章"） |
| **混合搜索** | 同时使用全文检索和向量搜索，融合结果 |
| **静默错误** | 返回了数据但数据是错的，AI 无法察觉（DSQP 通过自动推断将此类错误率降到 ~0.1%） |
| **watch** | 实时数据订阅操作，监听表的数据变化（insert/update/delete），获取增量事件推送 |
| **actuate** | 执行动作操作，让 AI 控制设备、触发服务、调用 API，使 DSQP 超越纯数据库协议 |
| **upsert** | 存在则更新、不存在则插入的写入模式（insert + mode: "upsert"） |
| **subscription_id** | watch 操作返回的订阅标识，用于后续 poll 和 stop |
| **SSRF** | Server-Side Request Forgery（服务端请求伪造），actuate 操作的安全防护之一，禁止 AI 通过服务调用访问内网地址，且禁止外部 URL 重定向到内网 |
| **oneOf** | JSON Schema 的 discriminated union 模式，MCP inputSchema 用它为 9 个数据操作分别定义参数结构 |
| **idempotency_key** | 幂等键，相同 key 的重复请求直接返回首次结果，防止网络重试导致重复操作 |
| **node_type / node_id** | graph 操作中节点与表行的映射，如 `{"node_type": "users", "node_id": 1}` |
| **memory scope** | 记忆作用域：session（会话级）、agent（Agent全局）、user（用户级跨Agent） |
| **trace_id / span_id** | 分布式追踪标识，用于追踪请求在多个服务间的完整链路 |
| **rate limiting** | 速率限制，防止单个 Agent 耗尽系统资源 |
| **meta.why** | 意图标签 ID（v1.6）：毁灭性操作必填，与表策略标签集字面量精确匹配 |
| **意图闸门** | 执行前判定"意图与操作是否匹配"的三层协议机制：标签匹配 → 影响预计算 → 审批（v1.6） |
| **pending_confirmation** | 二次确认中间状态（v1.6）：返回 impact 影响摘要 + confirm_token，AI 确认后重发执行 |
| **confirm_token** | 服务端发放的一次性确认令牌（v1.6）：绑定操作全值指纹（含 meta.why），原子一次性消费，按认证主体作用域隔离，TTL 默认 5 分钟 |
| **治理档位** | 表级意图策略开关（v1.6）：observe（放行+警告+审计）/ enforce（不命中即拦截） |
