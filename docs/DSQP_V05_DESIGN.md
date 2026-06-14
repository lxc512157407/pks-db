# DSQP v0.5 协议优化设计文档

> 日期: 2026-06-05
> 基于讨论: MCP + DSQP 架构定位、多表关联查询、跨表 $or/$and 语义

***

## 一、架构定位

```
┌──────────────────────────────────────────────────┐
│                    AI Agent                       │
│   通过 MCP Tools 获取 schema（表、字段、关系）      │
│   生成 DSQP 请求 = 纯执行意图                      │
└──────────────────────┬───────────────────────────┘
                       │ DSQP JSON
                       ▼
┌──────────────────────────────────────────────────┐
│                 PKS-DB 引擎                       │
│   Entity Graph 校验 → 查询计划生成 → 执行          │
└──────────────────────────────────────────────────┘
```

| 角色               | 职责                    |
| ---------------- | --------------------- |
| **MCP**          | 描述 schema（表、字段、关系、类型） |
| **DSQP**         | 纯执行指令（做什么，不描述关系）      |
| **Entity Graph** | 注册表间关系，引擎自动推导 JOIN 路径 |
| **PKS-DB**       | 执行引擎                  |

**核心原则：DSQP 只传操作，不传关系。关系由开发者注册到 Entity Graph，引擎自动处理。**

***

## 二、DsqpRequest 结构变更

### 2.1 当前结构 (v0.3)

```rust
pub struct DsqpRequest {
    pub operation: DsqpOperation,
    pub table: String,
    pub filters: HashMap<String, Value>,       // 字段→值
    pub fields: Vec<String>,                   // 字段列表
    pub data: HashMap<String, Value>,
    pub atomic_data: HashMap<String, Value>,   // 原子操作（分离）
    pub joins: Vec<JoinSpec>,                  // ⚠️ 删除
    pub aggregate: Option<AggregateSpec>,
    // ... 其他字段
}
```

### 2.2 新结构 (v0.5)

```rust
pub struct DsqpRequest {
    pub operation: DsqpOperation,
    pub table: String,

    // ===== 变更多表过滤 =====
    /// 多表过滤：表名→字段条件
    /// 顶层默认 AND
    /// 特殊 key: "$or"→跨表OR, "$and"→显式AND, "$not"→取反
    #[serde(default)]
    pub filters: HashMap<String, Value>,

    // ===== 变更多表字段选择 =====
    /// 多表字段投影：表名→字段列表
    #[serde(default)]
    pub fields: HashMap<String, Vec<String>>,

    // ===== 合并 data/atomic_data =====
    /// 写入数据，支持 MongoDB 风格运算符
    #[serde(default)]
    pub data: HashMap<String, Value>,

    // ===== 新增 =====
    /// 关联路径消歧（多条关系路径时选填）
    #[serde(default)]
    pub via: HashMap<String, String>,

    // ===== 删除 =====
    // ❌ atomic_data: 合并到 data
    // ❌ joins: 引擎自动推导

    // ===== 保持不变 =====
    #[serde(default)]
    pub pagination: Option<Pagination>,
    #[serde(default)]
    pub order_by: Vec<OrderBy>,
    #[serde(default)]
    pub distinct: bool,
    #[serde(default)]
    pub sensitive: Vec<String>,
    #[serde(default)]
    pub response_template: Option<Value>,
    #[serde(default)]
    pub aggregate: Option<AggregateSpec>,
}
```

***

## 三、filters 语义设计

### 3.1 规则

| 语法                   | 作用域 | 语义                       |
| -------------------- | --- | ------------------------ |
| `"表名": { 字段条件 }`     | 跨表  | **AND**                  |
| `"$or": { 表条件... }`  | 跨表  | **OR**                   |
| `"$and": { 表条件... }` | 跨表  | 显式 **AND**（`$or` 内部嵌套用）  |
| `"$not": { 表条件... }` | 跨表  | 取反                       |
| 单表内字段条件              | 字段  | 默认 **AND**（和 MongoDB 一致） |

### 3.2 示例

#### 单表查询（向后兼容）

```json
{
  "table": "users",
  "filters": {
    "users": { "name": "Alice", "age": { "$gt": 25 } }
  }
}
```

#### 多表 AND（默认）

```json
{
  "table": "goods",
  "filters": {
    "users": { "name": "Alice" },
    "orders": { "status": "pending" },
    "goods": { "category": "electronics" }
  }
}
```

等价 SQL：

```sql
SELECT ... FROM goods
JOIN orders ON orders.id = goods.order_id
JOIN users ON users.id = orders.user_id
WHERE users.name = 'Alice'
  AND orders.status = 'pending'
  AND goods.category = 'electronics'
```

#### 跨表 OR

```json
{
  "table": "goods",
  "filters": {
    "$or": {
      "users": { "name": "Alice" },
      "orders": { "status": "pending" }
    }
  }
}
```

等价 SQL：

```sql
SELECT ... WHERE users.name = 'Alice' OR orders.status = 'pending'
```

#### 混合 AND + OR

```json
{
  "table": "goods",
  "filters": {
    "goods": { "category": "electronics" },
    "$or": {
      "users": { "name": "Alice" },
      "orders": { "status": "pending", "total": { "$gt": 100 } }
    }
  }
}
```

等价 SQL：

```sql
WHERE goods.category = 'electronics'
  AND (users.name = 'Alice' OR (orders.status = 'pending' AND orders.total > 100))
```

#### OR 内嵌套 AND

```json
{
  "table": "goods",
  "filters": {
    "$or": {
      "$and": {
        "users": { "name": "Alice" },
        "goods": { "category": "electronics" }
      },
      "orders": { "status": "cancelled" }
    }
  }
}
```

等价 SQL：

```sql
WHERE (users.name = 'Alice' AND goods.category = 'electronics')
   OR orders.status = 'cancelled'
```

#### 单表内字段 OR

```json
{
  "table": "goods",
  "filters": {
    "goods": {
      "category": "electronics",
      "$or": [
        { "price": { "$lt": 100 } },
        { "rating": { "$gte": 4.5 } }
      ]
    }
  }
}
```

等价 SQL：

```sql
WHERE goods.category = 'electronics'
  AND (goods.price < 100 OR goods.rating >= 4.5)
```

### 3.3 完整示例：查 Alice 的 pending 订单下符合条件的商品

```json
{
  "operation": "select",
  "table": "goods",
  "filters": {
    "users": { "name": "Alice" },
    "orders": { "status": "pending" },
    "goods": { "category": "electronics", "price": { "$lt": 500 } },
    "$or": {
      "orders": { "total": { "$gt": 1000 } },
      "goods": { "rating": { "$gte": 4.0 } }
    }
  },
  "fields": {
    "goods": ["name", "price", "rating"],
    "orders": ["order_id", "total"]
  },
  "order_by": [
    { "field": "goods.price", "direction": "asc" }
  ],
  "pagination": { "limit": 20, "offset": 0 }
}
```

等价 SQL：

```sql
SELECT g.name, g.price, g.rating, o.order_id, o.total
FROM goods g
JOIN orders o ON o.id = g.order_id
JOIN users u ON u.id = o.user_id
WHERE u.name = 'Alice'
  AND o.status = 'pending'
  AND g.category = 'electronics'
  AND g.price < 500
  AND (o.total > 1000 OR g.rating >= 4.0)
ORDER BY g.price ASC
LIMIT 20
```

***

## 四、via 消歧机制

### 4.1 问题

当两个表之间有多条关系路径时，引擎无法自动选择：

```
users ──(user_id)────→ orders
users ──(approver_id)─→ orders
```

### 4.2 解决方案

默认走第一条注册的关系。歧义时用 `via` 指定。

#### 直接关联消歧

```json
{
  "table": "orders",
  "filters": {
    "users": { "name": "Alice" }
  },
  "via": {
    "users": "approver_id"
  }
}
```

#### 多跳路径消歧

当间接关联存在多条路径时（如 `goods → orders → users` vs `goods → reviews → users`），通过 `via` 指定完整路径。引擎优先匹配 `via` 指定的路径，否则走最短路径。

```json
{
  "table": "goods",
  "filters": {
    "users": { "name": "Alice" }
  },
  "via": {
    "users": "orders.user_id"
  }
}
// 明确走 goods → orders → users 路径，不走 goods → reviews → users
```

### 4.3 启动时路径预计算（优化）

引擎启动时预先计算所有表对之间的最短路径，缓存结果。请求时 O(1) 查表，无需每次 BFS。

```rust
// 引擎初始化时
fn precompute_paths(relations: &EntityGraph) -> HashMap<(String, String), Vec<JoinStep>> {
    // Floyd-Warshall 或 BFS 遍历所有表对
    // 缓存到引擎实例中
}
```

### 4.4 Entity Relations 注册

```json
{
  "table_name": "orders",
  "relations": {
    "users": {
      "target_table": "users",
      "key": "user_id",
      "target_key": "id",
      "access": "auto"
    },
    "approver": {
      "target_table": "users",
      "key": "approver_id",
      "target_key": "id",
      "access": "explicit"
    }
  }
}
```

***

## 五、更新操作合并

### 5.1 当前（分离）

```json
// 普通更新
{ "data": { "name": "Bob", "age": 30 } }

// 原子更新
{ "atomic_data": { "balance": { "$sub": 100 } } }
```

### 5.2 新设计（统一）

```json
// 普通更新
{ "data": { "name": "Bob", "age": 30 } }

// 混合更新
{ "data": { "balance": { "$sub": 100 }, "name": "Bob" } }

// 删字段
{ "data": { "temp_field": { "$unset": true } } }
```

新增运算符：

| 运算符      | 含义  | 示例                               |
| -------- | --- | -------------------------------- |
| `$add`   | 加法  | `{ "balance": { "$add": 100 } }` |
| `$sub`   | 减法  | `{ "balance": { "$sub": 100 } }` |
| `$mul`   | 乘法  | `{ "price": { "$mul": 0.8 } }`   |
| `$div`   | 除法  | `{ "total": { "$div": 2 } }`     |
| `$inc`   | 自增  | `{ "version": { "$inc": 1 } }`   |
| `$dec`   | 自减  | `{ "stock": { "$dec": 1 } }`     |
| `$set`   | 赋值  | `{ "name": { "$set": "Bob" } }`  |
| `$unset` | 删字段 | `{ "temp": { "$unset": true } }` |

***

## 六、过滤运算符补齐

当前缺失的运算符：

| 运算符       | 含义     | 示例                                                                 |
| --------- | ------ | ------------------------------------------------------------------ |
| `$and`    | 显式 AND | `{ "$and": [{ "age": { "$gt": 20 } }, { "age": { "$lt": 60 } }] }` |
| `$nin`    | 不在列表中  | `{ "status": { "$nin": ["deleted", "archived"] } }`                |
| `$exists` | 字段存在性  | `{ "email": { "$exists": true } }`                                 |
| `$regex`  | 正则匹配   | `{ "name": { "$regex": "^A.*" } }`                                 |

***

## 七、引擎执行流程

```
DSQP Request
      │
      ▼
┌─────────────────┐
│ 1. 模式提取      │
│    去掉具体值     │
│    提取查询模式指纹│
└────────┬────────┘
         │
         ▼
┌─────────────────────┐
│ 2. 计划缓存命中检查  │
│    命中 → 跳到步骤 4 │
│    未命中 → 继续     │
└────────┬────────────┘
         │ (未命中)
         ▼
┌─────────────────┐
│ 3. 查询计划生成  │
│    解析 filters  │
│    分离表名/特殊 key │
│    BFS 找 JOIN 路径 │
│    via 消歧检查   │
│    写入计划缓存   │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│ 4. 执行          │
│    用缓存的计划   │
│    scan 存储引擎  │  ← 数据永远最新
│    内存过滤      │
│    合并结果      │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│ 5. 后处理        │
│    排序/分页/投影 │
└─────────────────┘
```

### 查询计划生成算法

```
输入: target_table, filters, entity.relations
输出: join_chain (有序 JOIN 路径列表)

1. 从 filters 中提取所有表名
2. 如果只有 target_table → 单表查询，直接 scan
3. 构建无向图: 节点=表名, 边=relations
4. BFS: 从 target_table 出发，找所有涉及表的最短路径
5. 合并路径去重，得到 join_chain
6. 如果某条边有多个 relations → 检查 via 消歧
7. 按 join_chain 顺序执行 scan + filter
8. 合并结果
```

***

## 七-B、缓存策略：查询计划缓存（Plan Cache）

### 设计原则

> **缓存查询模式（Plan），不缓存查询结果（Value）。**
> 结果缓存是 Redis 的事，PKS-DB 做计划缓存与 Redis 互补。

### 为什么不做结果缓存？

```
上层架构：

  AI Agent
     │
     ├── Redis（结果缓存）: 请求→结果值，命中时直接返回
     │   如果命中 → 请求根本到不了 PKS-DB
     │
     └── PKS-DB（计划缓存）: 请求模式→执行计划，数据永远最新
         Redis 没命中 → 到 PKS-DB → 用缓存的计划 + 重新 scan = 最新数据
```

如果 PKS-DB 做结果缓存，和 Redis 完全重叠，且 Redis 未命中时 PKS-DB 的结果缓存大概率也未命中。**做计划缓存才有差异化价值。**

### 缓存结构

```rust
/// 查询计划缓存 — 缓存解析结果，不缓存数据
struct CachedQueryPlan {
    involved_tables: Vec<String>,           // 涉及的表
    join_chain: Vec<JoinStep>,              // JOIN 路径（BFS 结果）
    filter_tree: ParsedFilterTree,          // 解析后的过滤器结构
    via_resolved: HashMap<String, String>,  // 消歧结果
}

// moka cache: pattern_fingerprint → CachedQueryPlan
```

### 模式指纹计算

去掉 filters 中的具体值，只保留结构（表名 + 字段名 + 运算符类型）：

```
请求1: { "users": { "name": "Alice" }, "orders": { "status": "pending" } }
模式:  { "users": { "name": "$eq" },    "orders": { "status": "$eq" } }
指纹:  sha256(模式) = "abc123"

请求2: { "users": { "name": "Bob" }, "orders": { "status": "shipped" } }
模式:  { "users": { "name": "$eq" },  "orders": { "status": "$eq" } }
指纹:  sha256(模式) = "abc123"  ← 相同！命中缓存

请求3: { "users": { "name": "Alice" }, "orders": { "total": { "$gt": 100 } } }
模式:  { "users": { "name": "$eq" },   "orders": { "total": "$gt" } }
指纹:  sha256(模式) = "def456"  ← 不同，未命中
```

### 缓存失效策略

> **核心思路：PKS-DB 内部变更 = 主动失效，不需要被动检测。**
> PKS-DB 自己管理 entity，字段增删是内部事件，通过 observe/subscribe 机制触发缓存失效。
> 不需要像外部数据库那样做 Schema Drift 检测。

```
开发者修改 entity（增/删字段、修改 relations）
       ↓
entity registry 变更通知（内部事件）
       ↓
observe/subscribe 触发
       ↓
invalidate_plan_cache(table_name)  ← 清除涉及该表的所有计划缓存
       ↓
下次查询 → 重新解析 → 写入新计划缓存
```

| 触发条件                | 行为                 | 来源             |
| ------------------- | ------------------ | -------------- |
| entity 字段增删         | 清除该表所有计划缓存         | **内部事件（主动失效）** |
| entity relations 变更 | 清除涉及表的所有计划缓存       | **内部事件（主动失效）** |
| entity 删除           | 清除该表所有计划缓存         | **内部事件（主动失效）** |
| TTL 过期              | moka 自动淘汰（默认 1 小时） | 时间             |
| 引擎重启                | 从磁盘加载持久化的计划缓存      | 启动事件           |

**与外部数据库的区别**：外部数据库（PostgreSQL 等从库）需要被动检测 Schema Drift，
PKS-DB 内部天然感知 schema 变更，不存在"不知道 schema 变了"的问题。

### 缓存与 Redis 的协作关系

```
AI Agent 查询请求
      │
      ▼
  Redis 结果缓存
      │
      ├── 命中 → 直接返回（PKS-DB 不参与）
      │
      └── 未命中
           │
           ▼
      PKS-DB 计划缓存
           │
           ├── 计划命中 → 用缓存计划 + scan 引擎 = 最新数据
           │
           └── 计划未命中 → 解析 + BFS + 写入计划缓存 + scan = 最新数据
           │
           ▼
      返回结果（不缓存结果，Redis 那层的事）
```

### 与当前 cache.rs 的关系

| 维度          | 当前 cache.rs (v0.3)          | 优化后 (v0.5)                        |
| ----------- | --------------------------- | --------------------------------- |
| 缓存内容        | SHA256(请求) → Vec\<Row> 结果数据 | SHA256(模式) → CachedQueryPlan 执行计划 |
| 数据新鲜度       | 可能过期                        | **永远最新**（每次重新 scan）               |
| 与 Redis 的关系 | 冲突（做同一件事）                   | **互补**（不同层级）                      |
| 缓存命中场景      | 完全相同的请求                     | **相同查询模式，不同参数值**                  |
| 命中收益        | 跳过 scan（但 Redis 已做）         | **跳过 BFS + 解析**（Redis 无法做）        |
| 典型收益        | 低（被 Redis 截流）               | **高**（AI 生成相似结构的请求很常见）            |

***

## 八、迁移计划

### 阶段 1：协议层（先改不改执行）

| 任务                                       | 文件          | 改动                 |
| ---------------------------------------- | ----------- | ------------------ |
| filters 改为多表语义                           | protocol.rs | 语义变更，类型不变          |
| fields 改为 `HashMap<String, Vec<String>>` | protocol.rs | 类型变更               |
| 删 joins/JoinSpec                         | protocol.rs | 删除                 |
| 合并 atomic\_data 到 data                   | protocol.rs | 删除 atomic\_data 字段 |
| 新增 via 字段                                | protocol.rs | 新增                 |
| 补 $and/$nin/$exists/$regex               | protocol.rs | 新增 FilterOp 枚举     |
| 补 $set/$unset 运算符                        | protocol.rs | 新增 AtomicOperation |

### 阶段 2：执行器层

| 任务                  | 文件          | 改动           |
| ------------------- | ----------- | ------------ |
| 查询计划生成器             | executor.rs | 新增模块         |
| 多表 scan + 合并        | executor.rs | 新增           |
| entity.relations 使用 | executor.rs | 读取 relations |
| 统一 data 处理          | executor.rs | 合并 update 逻辑 |
| 更新测试用例              | executor.rs | 更新           |

### 阶段 3：存储层优化

| 任务               | 文件               | 改动 |
| ---------------- | ---------------- | -- |
| select 主键走 get() | emdb\_backend.rs | 优化 |
| 二级索引             | emdb\_backend.rs | 新增 |
| 内部序列化换 bincode   | emdb\_backend.rs | 优化 |

***

## 九、设计决策记录 (ADR)

### ADR-004: filters 多表语义

**日期**: 2026-06-05

**决策**: filters 的 key 为表名，支持 `$or`/`$and`/`$not` 跨表逻辑运算符

**理由**:

1. AI 只需描述 `我要什么数据 + 条件`，不需要知道表间关系
2. 引擎根据 entity.relations 自动推导 JOIN 路径
3. 与 MongoDB 语法一致，学习成本低
4. MCP 已提供 schema，DSQP 不需要自描述

### ADR-005: 删除 joins 字段

**日期**: 2026-06-05

**决策**: 删除 `DsqpRequest.joins` 和 `JoinSpec`，由引擎自动推导

**理由**:

1. 当前代码未实现 JOIN 逻辑，属于死代码
2. MCP 承担了 schema 描述职责，DSQP 只需执行
3. 引擎用 entity.relations 自动推导，避免 AI 知道外键字段名

### ADR-006: 合并 data/atomic\_data

**日期**: 2026-06-05

**决策**: 统一为 `data` 字段，通过运算符区分普通赋值和原子操作

**理由**:

1. 降低 AI 生成请求的认知负担（不需要区分两个字段）
2. 与 MongoDB 的 `$set`/`$inc` 模式一致

***

## 十、研究参考与外部验证

### 10.1 多表 JOIN 路径推导的外部验证

| 来源                                  | 核心发现                                                                                                  | 与 PKS-DB 的关系                                                                      |
| ----------------------------------- | ----------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------- |
| **QueryWeaver (FalkorDB, 2026.01)** | 用知识图谱做 Text-to-SQL 的多表 JOIN 路径推导，BFS 找最短路径解决 5-hop 查询问题。向量检索只能找到语义相似的表，无法发现中间连接表（"connective tissue"） | **直接验证方案可行性** — 我们的 entity.relations + BFS 与 QueryWeaver 的 SchemaGraph + BFS 架构一致 |
| **Callsphere (2026.03)**            | 多表 Text-to-SQL 精度：单表 95%+，多表降至 70-80%。SchemaGraph + BFS 找 JOIN 路径是业界标准解法                              | 验证了 MCP 提供完整 schema 描述的重要性                                                        |
| **SIGMOD 2026**                     | "Query Optimization for Database-Returning Queries" — 查询返回数据库引用而非数据                                   | 与 DSQP `observe` 操作的增量推送思路相关                                                      |

参考链接：

* <https://www.falkordb.com/blog/text-to-sql-knowledge-graphs/>

* <https://callsphere.ai/blog/multi-table-text-to-sql-joins-subqueries-complex-relationships>

### 10.2 Agent Memory 研究参考（v0.7+ 规划）

| 来源                                             | 核心发现                                                                           | PKS-DB 落地                            |
| ---------------------------------------------- | ------------------------------------------------------------------------------ | ------------------------------------ |
| **"Is Agent Memory a Database?" (arXiv 2026)** | 直接探讨 Agent Memory 与数据库的关系，提出 Memory 不是简单的存储，而是需要结构化演化                          | PKS-DB 的 entity.relations 天然支持结构化记忆  |
| **D-MEM (arXiv 2026.03)**                      | 多巴胺门控的 Agent 记忆：Fast/Slow 双路路由，低信息量请求 O(1) 快速通道，高信息量触发深度演化。API token 消耗降低 80%+ | v0.5 的 Fast/Slow 查询路由借鉴此思想           |
| **2026 Agent Memory 三大流派**                     | 图记忆 (Mem0, 26% accuracy 提升)、OS 层级记忆 (Letta/MemGPT)、压缩记忆                        | PKS-DB 的 observe/subscribe 可原生支持其中任一 |
| **Mem0 (2026)**                                | Graph Memory 版本，支持 Neo4j 后端，P95 延迟降低 91%，token 成本节省 90%                        | entity.relations 已具备图记忆基础            |
| **CSDN Agent 记忆综述 (2026.05)**                  | 五层认知记忆（工作、情景、长期、程序、索引），90天衰减遗忘曲线                                               | subscribe + TTL 可实现类似机制              |

参考链接：

* <https://arxiv.org/html/2605.26252v1>

* <https://arxiv.org/pdf/2603.14597v1>

* <https://upshotech.com/en/blog/ai-agent-memory-wars-three-schools-en>

### 10.3 查询优化参考

| 来源                                                | 核心发现                                          | PKS-DB 落地                   |
| ------------------------------------------------- | --------------------------------------------- | --------------------------- |
| **"Query Optimization in the Wild" (arXiv 2025)** | 自适应 JOIN：运行时从 hash join 切换到 nested loops join | 嵌入式场景不需要，但 Fast/Slow 路由思路类似 |
| **TableRAG (华为, 2025)**                           | SQL + RAG 混合推理框架，异构文档推理                       | PKS-DB 的 `call` 算子可参考       |
| **SQUiD (arXiv 2026)**                            | LLM 自动从非结构化文本合成关系数据库 schema                   | MCP 自动生成 entity 注册的参考       |

参考链接：

* <https://arxiv.org/html/2510.20082v2>

* <https://arxiv.org/html/2506.10380v1>

* <https://arxiv.org/html/2505.19025v2>

### 10.4 计划缓存论文验证（SIGMOD 2026 / ICDE 2026）

> 以下论文直接验证了 PKS-DB 查询计划缓存的设计方向，
> 并为 v0.6+ 的"学习型计划执行引擎"演进提供了理论基础。

| 来源                                                  | 核心发现                                                                     | 对 PKS-DB 的价值                                                        |
| --------------------------------------------------- | ------------------------------------------------------------------------ | ------------------------------------------------------------------- |
| **APQO (SIGMOD 2026)** — OceanBase + 华东师范大学         | 持续演化的计划缓存，处理动态工作负载。首个支持计划缓存在线演化的学习型 PQO 方法。查询长尾延迟降低三个数量级，节省 40%-60% 查询延迟 | 创意 5（热点预加载）的增强版 — 不只是启动时加载，而是运行时持续演化，自动添加新计划、淘汰不用的计划。v0.6+ 可借鉴      |
| **PLARQ (SIGMOD 2026)** — UQ + WHU                  | 参数化查询优化，相似性计划候选生成 + 注意力排序模型。PostgreSQL 端到端性能提升高达 **420.31x**             | 证实了"相同模式、不同参数的查询可通过计划缓存显著提升"的基础假设。PKS-DB 目前只需复用可用的执行结构，比 PLARQ 简单很多 |
| **SPQO (2024)**                                     | 安全计划缓存复用：为每个缓存计划分配分类器，基于查询日志训练，在线阶段持续更新                                  | 回答"计划缓存会不会选错计划"的问题。PKS-DB 暂时不需要 ML，但创意 6（执行反馈淘汰）借鉴了此思路              |
| **DataSwift (2025)**                                | LLM + GNN + Thompson Sampling Bandit 的安全查询优化。回归率仅 0.7%，对最慢 5% 查询提升 1.4x  | "安全优先"原则：如果模式指纹匹配但执行时性能异常，应自动回退到完整解析 + BFS                          |
| **Plan-based AQP 评估 (ICDE 2026, arXiv:2511.16455)** | 反直觉发现：磁盘数据库中性能提升主要来自查询计划重排序，而非基数更新。盲目更新基数信息反而带来额外开销                      | 计划缓存核心价值是**复用解析/BFS 路径**，而非维护复杂统计信息。淘汰应基于命中频率，而非统计信息变化              |

**关键结论**：

1. **计划缓存的价值已被顶级会议反复验证**（SIGMOD/ICDE），不是伪命题
2. **PKS-DB v0.5 只需做最简版**：模式指纹 → JOIN 路径 + 过滤树 → 持久化 + 热点预加载
3. **v0.6+ 可引入学习型增强**：APQO 的持续演化、SPQO 的安全选择、DataSwift 的性能回退保护
4. **不要过度设计**：Plan-based AQP 论文明确指出，盲目维护统计信息反而有害

***

### 10.5 创意优化清单

| 创意                    | 优先级            | 来源                                       | 状态  | 说明                                 |
| --------------------- | -------------- | ---------------------------------------- | --- | ---------------------------------- |
| **Fast/Slow 查询路由**    | P0 (v0.5)      | D-MEM 双路路由思想                             | 待实现 | 单表走 Fast Path，多表走 Slow Path，20 行代码 |
| **JOIN 路径预计算缓存**      | P0 (v0.5)      | QueryWeaver SchemaGraph + Floyd-Warshall | 待实现 | 引擎启动时预计算，运行时 O(1) 查表               |
| **Saga 补偿计划缓存**       | P0 (v0.5)      | 批量事务设计 + Saga Patterns                   | 待实现 | 事务执行时预生成补偿计划，回滚时直接复用               |
| **计划缓存持久化（热点预加载）**    | P0 (v0.5)      | PolarDB Auto Plan Cache + APQO           | 待实现 | 引擎关闭时写盘，启动时加载，零冷启动                 |
| **执行反馈驱动的计划淘汰**       | P0 (v0.5+)     | SPQO + DataSwift "安全优先"                  | 待实现 | 记录每次执行延迟，低效计划降权/淘汰，性能异常自动回退        |
| **计划缓存 + 索引联动预取**     | P0 (v0.5/v0.6) | DCLex CombinedCache + TPCD               | 待实现 | 计划命中时预通知索引层加载相关数据块                 |
| **选择性 CDC**           | P1 (v0.6)      | PostgreSQL 17 行/列级过滤 + 计划缓存命中率统计         | 待实现 | 只同步高频查询的表和字段，CDC 流量降低 50-90%       |
| **预测性计划缓存**           | P1 (v0.6+)     | APQO (SIGMOD 2026) 轻量级在线学习               | 待实现 | 预测未缓存计划是否值得预先构建                    |
| **observe 增量游标**      | P2 (v0.7)      | SIGMOD 2026 Database-Returning Queries   | 待实现 | observe 返回游标引用，后续走增量推送             |
| **懒同步（按需拉取）**         | P2 (v0.8+)     | Graft 项目懒复制                              | 待实现 | 被查询时才向主库拉取增量，适合冷数据                 |
| **Agent Memory 原生支持** | P3 (v0.7+)     | D-MEM + Mem0 + Letta 三大流派                | 待实现 | entity.relations 作为图记忆基础           |

### 10.6 存储引擎与行业趋势参考（2024-2026）

> 以下发现来自对 KV 存储引擎、AI-Native 数据库、Agent 数据库架构的最新研究。
> **重要：emdb 已实现了存储层核心能力，PKS-DB 不重复造轮子。**

#### emdb 已有能力（PKS-DB 直接使用，不重复实现）

| 能力              | emdb API                   | 说明                       |
| --------------- | -------------------------- | ------------------------ |
| 快速启动（Hint File） | `db.checkpoint()`          | 持久化 tail\_hint，快速 reopen |
| 合并压缩            | `db.compact()`             | 重写只保留 live records       |
| Zero-Copy 读     | `db.get_zerocopy()`        | 直接读 mmap 区域，零分配          |
| Range Scans     | `enable_range_scans(true)` | SkipMap 二级索引，PKS-DB 已启用  |
| Group Commit    | `FlushPolicy::Group`       | 多写者共享 fsync              |
| TTL             | `db.insert_with_ttl()`     | 内置过期机制                   |
| Backup          | `db.backup_to()`           | 原子备份                     |
| Stats           | `db.stats()`               | 运行时统计                    |
| 加密              | AES-256-GCM / ChaCha20     | 可选加密                     |
| Namespace 隔离    | `db.namespace("table")`    | PKS-DB 已用于表隔离            |

#### PKS-DB 的价值定位：emdb 之上的 AI 查询引擎

```
emdb 提供的（直接用，不重复造）:
  KV 读写、compaction、hint file、range scan、加密、TTL、backup、group commit、namespace

PKS-DB 提供的（emdb 没有的）:
  DSQP 协议 → 多表查询 → 计划缓存 → Entity Graph → MCP 集成
```

#### 行业趋势参考

| 来源                                    | 核心发现                                                                   | 与 PKS-DB 的关系                                                             |
| ------------------------------------- | ---------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| **CompassDB (arXiv 2024)**            | Perfect Hash 替代 LSM-Tree，点查 O(1)，吞吐提升 2.5-4x                           | emdb 内部已是 64-shard hash index（O(1)），SkipMap 只是 range scan 二级索引。**不需要优化** |
| **TiDB AI-Native (PingCAP, 2026.04)** | "AI agents are the new primary users"。Manus 中 Agent 创建 90%+ 实例，99% 一次性 | 验证方向正确。PKS-DB 嵌入式 = 零实例成本                                                |
| **Tiger Data (2025.10)**              | Fluid Storage zero-copy 数据库 fork                                       | 思路可借鉴：emdb namespace 可实现类似隔离                                             |
| **AgentDB (2025)**                    | 数据库即文件，轻量级、可丢弃                                                         | PKS-DB 更轻：进程内操作，连文件都不需要                                                  |
| **Bauplan Labs (2025)**               | "Git-for-Data" + "verify-then-merge"                                   | Entity 变更验证思路可借鉴                                                         |
| **Bitcask Hint File**                 | hint file 加速启动                                                         | **emdb 已有** **`checkpoint()`**，不需要自己做                                    |

参考链接：

* <https://arxiv.org/html/2406.18099v1> (CompassDB)

* <https://www.pingcap.com/blog/ai-native-database/> (TiDB AI-Native)

* <https://www.tigerdata.com/blog/fast-zero-copy-database-forks> (Tiger Data Forks)

* <https://gradientflow.substack.com/p/inside-the-race-to-build-agent-native> (Agent-Native DB 综述)

* <https://arpitbhayani.me/blogs/bitcask/> (Bitcask 详解)

### 10.7 创意优化清单（修正版）

> 基于 emdb 能力审计后的修正。删除了与 emdb 重复的创意。

| 创意                                | 优先级            | 来源                            | 状态  | 说明                                    |
| --------------------------------- | -------------- | ----------------------------- | --- | ------------------------------------- |
| **Fast/Slow 查询路由**                | P0 (v0.5)      | D-MEM 双路路由                    | 待实现 | 单表走 Fast Path，多表走 Slow Path           |
| **JOIN 路径预计算缓存**                  | P0 (v0.5)      | QueryWeaver BFS               | 待实现 | Floyd-Warshall 预计算，运行时 O(1) 查表        |
| **Saga 补偿计划缓存**                   | P0 (v0.5)      | Saga Patterns                 | 待实现 | 事务执行时预生成补偿计划，回滚时复用                    |
| **计划缓存持久化**                       | P0 (v0.5)      | PostgreSQL Prepared Statement | 待实现 | emdb 已有 checkpoint()，计划缓存可直接用 emdb 存储 |
| **执行反馈驱动的计划淘汰**                   | P0 (v0.5+)     | SPQO + DataSwift              | 待实现 | 低效计划降权/淘汰，性能异常自动回退                    |
| **计划缓存 + 索引联动预取**                 | P0 (v0.5/v0.6) | DCLex CombinedCache           | 待实现 | 计划命中时预通知索引层                           |
| **选择性 CDC**                       | P1 (v0.6)      | PostgreSQL 17                 | 待实现 | 只同步高频查询的表和字段                          |
| **预测性计划缓存**                       | P1 (v0.6+)     | APQO (SIGMOD 2026)            | 待实现 | 预测未缓存计划是否值得预先构建                       |
| **Agent 经济学验证**                   | P1 (v0.6)      | TiDB + Manus 案例               | 待验证 | 用实际 Agent 工作负载验证嵌入式优势                 |
| **Entity Namespace Fork**         | P2 (v0.7)      | Tiger Data Fluid Storage      | 待实现 | 利用 emdb namespace 做 Agent 任务隔离        |
| **observe 增量游标**                  | P2 (v0.7)      | SIGMOD 2026                   | 待实现 | observe 返回游标，后续走增量推送                  |
| **Entity Schema Version Control** | P2 (v0.7)      | Bauplan Git-for-Data          | 待实现 | entity 版本化，变更自动触发 plan cache 失效       |
| **懒同步（按需拉取）**                     | P2 (v0.8+)     | Graft                         | 待实现 | 被查询时才拉取增量                             |
| **Agent Memory 原生支持**             | P3 (v0.7+)     | D-MEM + Mem0 + Letta          | 待实现 | entity.relations 作为图记忆基础              |

### 10.8 PKS-DB 的行业定位

```
Agent-Native 数据库光谱：

AgentDB (最轻)          PKS-DB (我们的位置)      Tiger Data (中等)        TiDB (最重)
─────────────────────────────────────────────────────────────────────────────────
文件级隔离               进程内 namespace         Postgres fork            分布式多租户
SQLite/DuckDB           emdb Bitcask            Fluid Storage COW        分离存储计算
零网络开销               零网络开销               网络通信                  网络通信
单 Agent 任务            单 Agent 任务            多 Agent 协作             百万 Agent
无事务                   批量事务                 完整 ACID                 分布式事务
无查询优化               计划缓存                 PostgreSQL 优化器         AI-Native 优化
```

**PKS-DB 的差异化**：

1. **嵌入式 + 零实例成本** — TiDB 解决不了的问题我们天然解决
2. **DSQP 协议** — 比 SQL 更 AI 友好，比 MongoDB 更结构化
3. **Entity Graph + 计划缓存** — 比 PostgreSQL 的优化器更轻，比无优化更强
4. **MCP 集成** — 从 schema 描述到查询执行的完整链路
5. **站在 emdb 肩膀上** — 不重复造存储轮子，专注 AI 查询层
6. **存储后端可插拔** — `StorageBackend` trait 隔离层，上层只依赖 `Arc<dyn StorageBackend>`。替换 emdb 只需实现一个新后端 + 改构造函数，上层代码零修改。为信创认证的自研备胎铺好了路

### 10.9 已排除的创意

| 创意                         | 排除原因                                               |
| -------------------------- | -------------------------------------------------- |
| **Schema Drift 检测**        | PKS-DB 内部管理 entity，observe/subscribe 主动触发缓存失效      |
| **MCP 自动生成**               | 已有                                                 |
| **结果缓存（Value Cache）**      | 与 Redis 重叠。改为计划缓存                                  |
| **基数信息维护**                 | Plan-based AQP (ICDE 2026) 指出盲目更新基数信息反而有害          |
| **分布式多租户**                 | TiDB 的赛道，PKS-DB 通过 namespace 隔离                    |
| **Bitcask Hint File**      | emdb 已有 `checkpoint()`                             |
| **Compaction**             | emdb 已有 `compact()`                                |
| **Perfect Hash 优化 KeyDir** | emdb 内部已是 64-shard hash index（O(1)），SkipMap 只是二级索引 |

***

## 十一、总结

| 维度      | v0.3                                | v0.5                    |
| ------- | ----------------------------------- | ----------------------- |
| 关系处理    | DSQP 传 joins + entity.relations（冗余） | 仅 entity.relations，引擎自动 |
| filters | 单表字段过滤                              | 多表过滤 + $or/$and/$not    |
| 更新      | data + atomic\_data 分离              | 统一 data + 运算符           |
| AI 认知负担 | 需要知道外键字段名                           | 只需知道表名和字段名              |
| 协议复杂度   | 11 个字段                              | 11 个字段（删2加1）            |
| 向后兼容    | —                                   | 单表场景完全兼容                |

