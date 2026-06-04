# PKS-DB v0.5 DSQP 协议规范

> 本文档是 PKS-DB v0.5 的完整协议规范，包含所有 DSQP 操作的请求/响应格式、存储引擎架构、查询计划缓存设计。
>
> 版本：v0.5 | 最后更新：2026-06-05

---

## 一、架构总览

### 1.1 三层架构

```
MCP 层（业务层）
  │  自动生成 MCP Tools schema，AI 通过 MCP 理解数据结构
  │  AI 只需要知道"有哪些表、哪些字段"
  ▼
DSQP 协议层（执行层）
  │  AI 生成 DSQP 请求（纯操作，不含关系信息）
  │  多表 filters + 跨表 $or/$and
  ▼
原生 DSQP 引擎层（存储层）
  │  基于 emdb fork，原生理解 DSQP 语义
  │  EntitySchema 注册 + 字段索引 + 查询计划缓存 + JOIN 路径推导
  ▼
emdb 存储引擎（底层）
     Bitcask append-only + mmap 零拷贝 + 64-shard hash index + SkipMap range scan
```

### 1.2 设计原则

| 原则 | 说明 |
|------|------|
| MCP 描述，DSQP 执行 | AI 通过 MCP 理解 schema，通过 DSQP 执行操作 |
| 不传关系，引擎推导 | filters 只传表名+条件，引擎根据 EntitySchema.relations 自动推导 JOIN 路径 |
| 模式缓存，值不缓存 | 查询计划缓存只缓存模式指纹，不缓存结果数据（和 Redis 互补） |
| emdb fork，原生支持 | 基于 emdb 1.0 fork，在引擎层原生支持 DSQP，消除桥接开销 |

### 1.3 emdb 已有能力（不重复造轮子）

| 能力 | emdb API | 说明 |
|------|---------|------|
| KV 读写 | `ns.insert()` / `ns.get()` | 64-shard seqlock hash index，8-12ns/get |
| Range scan | `ns.range_iter()` | crossbeam_skiplist SkipMap，lock-free 并发 |
| 批量写入 | `ns.insert_many()` | 单次 journal append |
| 事务 | `Transaction` overlay | BTreeMap 暂存 + commit 时 bulk replay |
| Hint file | `db.checkpoint()` | 快速重启，不需要 scan 全部 datafile |
| Compaction | `db.compact()` | 重写只保留 live records |
| 加密 | AES-256-GCM / ChaCha20-Poly1305 | 可选启用 |
| TTL | `db.insert_with_ttl()` | 内置过期 |
| Group commit | `FlushPolicy::Group` | 多写者共享 fsync |
| Zero-copy | `db.get_zerocopy()` | 直接读 mmap 区域 |

---

## 二、存储引擎层改造（emdb fork → 原生 DSQP）

### 2.1 新增模块

| 模块 | 文件 | 职责 |
|------|------|------|
| EntitySchema | `crates/emdb/src/schema.rs` | 实体定义（字段、主键、关系） |
| 字段索引 | `crates/emdb/src/field_index.rs` | 倒排索引：字段值 → 主键集合 |
| 查询规划 | `crates/emdb/src/planner.rs` | JOIN 路径推导 + 执行计划生成 + 计划缓存 |
| DSQP 执行 | `crates/emdb/src/dsqp.rs` | 引擎层 DSQP 操作入口 |

### 2.2 EntitySchema 定义

```rust
/// 实体（表）的 schema 定义
pub struct EntitySchema {
    pub name: String,
    pub fields: Vec<FieldDef>,
    pub primary_key: String,
    pub relations: Vec<RelationDef>,
}

pub struct FieldDef {
    pub name: String,
    pub ty: FieldType,        // Int, Float, String, Bool, Bytes, Json
    pub indexed: bool,        // 是否建立字段索引
}

pub struct RelationDef {
    pub foreign_table: String,
    pub local_key: String,
    pub foreign_key: String,
}
```

引擎启动时通过 `engine.register_entity(schema)` 注册。注册时：
- 为 `indexed: true` 的字段自动创建字段索引
- 为 `relations` 中的关系注册到全局关系图

### 2.3 字段索引

```rust
/// 倒排索引：字段值 → 主键集合
/// 存储在 emdb 的独立 namespace 中：`_idx_{table}_{field}`
pub struct FieldIndex {
    // 复用 emdb Namespace 存储
    // key: 序列化的字段值
    // value: 序列化的 Vec<i64>（主键列表）
}
```

- 插入行时：根据 schema 中 `indexed: true` 的字段，自动更新字段索引
- 删除行时：自动清除对应索引条目
- 查询时：`WHERE field = value` 直接走 `FieldIndex.lookup()` 返回主键集合，再 `get()` 具体行

### 2.4 查询规划器

```rust
pub struct QueryPlan {
    pub access_method: AccessMethod,   // IndexScan / TableScan
    pub join_steps: Vec<JoinStep>,     // 多表 JOIN 步骤
    pub filter_tree: ParsedFilterTree, // 解析后的过滤树
}

/// JOIN 路径推导：
/// 1. 从 filters 提取涉及的所有表名
/// 2. 从 EntitySchema.relations 构建关系图
/// 3. BFS 找主表到其他表的最短路径
/// 4. 引擎启动时 Floyd-Warshall 预计算所有表对路径，运行时 O(1) 查表
pub fn plan_query(
    schemas: &EntityRegistry,
    primary_table: &str,
    filters: &FilterTree,
    via: &Option<HashMap<String, String>>,
) -> QueryPlan;
```

### 2.5 引擎层 DSQP 执行方法

```rust
impl Emdb {
    /// 注册实体 schema
    pub fn register_entity(&self, schema: EntitySchema) -> Result<()>;

    /// 原生 DSQP select（直接在引擎层执行）
    pub fn dsqp_select(
        &self,
        entity: &str,
        filters: &HashMap<String, Value>,
        fields: &HashMap<String, Vec<String>>,
        order_by: &[OrderBy],
        pagination: Option<Pagination>,
        via: &Option<HashMap<String, String>>,
    ) -> Result<Vec<HashMap<String, Value>>>;

    /// 原生 DSQP update（支持原子运算符）
    pub fn dsqp_update(
        &self,
        entity: &str,
        filters: &HashMap<String, Value>,
        data: &HashMap<String, Value>,
    ) -> Result<Vec<HashMap<String, Value>>>;
}
```

### 2.6 改造对比

| 维度 | v0.3（桥接模式） | v0.5（原生模式） |
|------|-----------------|-----------------|
| 数据格式 | `Vec<u8>` 黑盒，上层 serde_json | 保持 `Vec<u8>`，引擎通过 schema 理解内部结构 |
| 过滤执行 | 上层全表 scan + 内存过滤 | 引擎利用字段索引直接定位，跳过全扫描 |
| 多表 JOIN | 上层实现（未实现） | 引擎层 BFS 路径推导 + 哈希连接 |
| 计划缓存 | 上层实现（moka 结果缓存） | 引擎层模式缓存，与存储更紧密 |
| 事务 | 上层 HashMap 快照 | 引擎层 Transaction overlay（emdb 原生） |

### 2.7 实施阶段

| 阶段 | 任务 | 依赖 |
|------|------|------|
| **1** | `schema.rs` — EntitySchema 注册 | 无 |
| **2** | `field_index.rs` — 等值查询字段索引 | 阶段 1 |
| **3** | `dsqp.rs` — engine.dsqp_select 单表版 | 阶段 2 |
| **4** | 上层 executor 简化（调用引擎原生方法） | 阶段 3 |
| **5** | `planner.rs` — 查询计划缓存（模式指纹） | 阶段 3 |
| **6** | `planner.rs` — 多表 JOIN（BFS + 哈希连接） | 阶段 5 |
| **7** | 事务增强（批量操作 + 补偿计划缓存） | 阶段 6 |

---

## 三、DSQP 核心操作

### 3.1 `select` — 查询

**请求格式**（v0.5 多表）：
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
  "via": {},
  "order_by": [{ "field": "goods.price", "direction": "asc" }],
  "pagination": { "limit": 20, "offset": 0 },
  "distinct": false,
  "sensitive": ["credit_card"]
}
```

**响应格式**（扁平带前缀）：
```json
{
  "data": [
    {
      "goods.name": "Laptop",
      "goods.price": 999,
      "goods.rating": 4.5,
      "orders.order_id": "ORD-123",
      "orders.total": 1200
    }
  ],
  "total": 42,
  "operation": "select",
  "table": "goods",
  "error": null
}
```

> **设计决策**：响应使用 `表名.字段名` 扁平前缀而非嵌套对象。
> 原因：直接映射 `HashMap<String, Value>`，AI 生成/解析更简单，无需递归，单表场景零开销。

**单表查询**（filters 中只有一个表，即 table 本身）：
```json
{
  "operation": "select",
  "table": "users",
  "filters": {
    "users": { "name": "Alice", "age": { "$gt": 25 } }
  },
  "fields": {
    "users": ["name", "age"]
  }
}
```

### 3.2 `insert` — 插入

```json
{
  "operation": "insert",
  "table": "users",
  "data": { "name": "Alice", "age": 30, "balance": 1000.0 }
}
```

响应：
```json
{
  "data": [{"id": 101, "name": "Alice", "age": 30, "balance": 1000.0}],
  "total": 1,
  "operation": "insert",
  "table": "users"
}
```

### 3.3 `update` — 更新（统一原子运算符）

v0.5 合并了 `data` 和 `atomic_data`，统一用 MongoDB 风格运算符：

**普通赋值**：
```json
{
  "operation": "update",
  "table": "users",
  "filters": { "users": { "id": 101 } },
  "data": { "name": "Alice B." }
}
```

**原子运算**：
```json
{
  "operation": "update",
  "table": "accounts",
  "filters": { "accounts": { "id": 1 } },
  "data": {
    "balance": { "$sub": 100 },
    "version": { "$inc": 1 },
    "updated_at": { "$set": "2026-06-05T10:00:00Z" }
  }
}
```

**更新运算符**：

| 运算符 | 说明 | 示例 |
|--------|------|------|
| 直接赋值 | 替换字段值 | `"name": "Alice"` |
| `$set` | 显式赋值（部分更新） | `"name": { "$set": "Alice" }` |
| `$inc` | 自增 | `"count": { "$inc": 1 }` |
| `$dec` | 自减 | `"stock": { "$dec": 1 }` |
| `$add` | 加法 | `"balance": { "$add": 100 }` |
| `$sub` | 减法 | `"balance": { "$sub": 100 }` |
| `$unset` | 删除字段 | `"temp": { "$unset": true }` |

### 3.4 `delete` — 删除

```json
{
  "operation": "delete",
  "table": "users",
  "filters": { "users": { "status": "inactive" } }
}
```

响应：
```json
{
  "data": [],
  "total": 5,
  "operation": "delete",
  "table": "users"
}
```

---

## 四、聚合查询（`aggregate`）

```json
{
  "operation": "aggregate",
  "table": "orders",
  "filters": { "orders": { "status": "completed" } },
  "aggregate": {
    "aggregates": [
      { "function": "count", "alias": "total_orders" },
      { "function": "sum", "field": "amount", "alias": "revenue" },
      { "function": "avg", "field": "amount", "alias": "avg_order" }
    ],
    "group_by": ["user_id"],
    "having": { "revenue": { "$gt": 1000 } }
  }
}
```

---

## 五、事务操作

### 5.1 批量事务（单请求）

```json
{
  "transaction": [
    {
      "operation": "update",
      "table": "accounts",
      "filters": { "accounts": { "id": 1 } },
      "data": { "balance": { "$sub": 100 } }
    },
    {
      "operation": "update",
      "table": "accounts",
      "filters": { "accounts": { "id": 2 } },
      "data": { "balance": { "$add": 100 } }
    }
  ]
}
```

### 5.2 交互式事务

```json
{ "operation": "begin", "data": { "isolation_level": "read_committed" } }
```
响应：`{ "transaction_id": "txn_123", "status": "active" }`

```json
{ "transaction_id": "txn_123", "operation": "update", "table": "accounts", "filters": { "accounts": { "id": 1 } }, "data": { "balance": { "$sub": 100 } } }
```

```json
{ "transaction_id": "txn_123", "operation": "commit" }
```

```json
{ "transaction_id": "txn_123", "operation": "rollback" }
```

---

## 六、AI Agent 原生操作

### 6.1 `observe` — 监听变更

```json
{
  "operation": "observe",
  "table": "orders",
  "filters": { "orders": { "status": "pending" } },
  "observer_id": "agent_sensor_1"
}
```

### 6.2 `subscribe` — 长时订阅

```json
{
  "operation": "subscribe",
  "table": "temperature_sensors",
  "subscription_id": "temp_monitor",
  "filters": { "temperature_sensors": { "value": { "$gt": 30 } } },
  "ttl_seconds": 86400
}
```

### 6.3 `actuate` — 受控行动

```json
{
  "operation": "actuate",
  "table": "actuators",
  "action": "lock_door",
  "parameters": { "door_id": 5 }
}
```

### 6.4 `call` — AI 算子调用

```json
{
  "operation": "call",
  "operator": "text_embedding",
  "arguments": { "text": "Hello world" },
  "timeout_ms": 500
}
```

---

## 七、查询计划缓存

### 7.1 设计原则

- **缓存模式，不缓存值** — 和 Redis 互补，不竞争
- 模式是旧的，数据是新的 — 每次执行都重新 scan 存储引擎

### 7.2 模式指纹计算

```
原始请求:
  { "filters": { "users": { "name": "Alice" }, "orders": { "status": "pending" } } }

模式指纹（去掉具体值，只保留结构）:
  { "filters": { "users": { "name": "$eq" }, "orders": { "status": "$eq" } } }

两个只有参数值不同的请求，模式指纹相同 → 命中计划缓存
```

### 7.3 缓存内容

```rust
struct CachedQueryPlan {
    involved_tables: Vec<String>,           // 涉及的表
    join_chain: Vec<JoinStep>,              // JOIN 路径（BFS/Floyd-Warshall 结果）
    filter_tree: ParsedFilterTree,          // 解析后的过滤器树
    access_method: AccessMethod,            // IndexScan / TableScan
    via_resolved: HashMap<String, String>,  // 消歧结果
}
```

### 7.4 缓存失效

| 触发条件 | 行为 | 来源 |
|---------|------|------|
| entity 字段增删 | 清除该表所有计划缓存 | 内部事件（observe/subscribe） |
| entity relations 变更 | 清除涉及表的所有计划缓存 | 内部事件 |
| entity 删除 | 清除该表所有计划缓存 | 内部事件 |
| TTL 过期 | moka 自动淘汰 | 时间 |
| 引擎重启 | 从磁盘加载持久化的计划缓存 | 启动事件 |

### 7.5 Fast/Slow 查询路由

```
DSQP 请求
  │
  ├── 单表 + 等值过滤 → Fast Path（FieldIndex.lookup + get）
  ├── 单表 + 范围/复杂过滤 → Medium Path（scan + 内存过滤）
  └── 多表 → Slow Path（查询计划生成器 + BFS + 哈希连接）
```

---

## 八、via 消歧

当两个表之间存在多条关系路径时：

```json
{
  "operation": "select",
  "table": "orders",
  "filters": { "users": { "name": "Alice" } },
  "via": { "users": "approver_id" }
}
```

- 默认走第一条注册的 RelationDef
- 只在歧义时才需要 `via`
- 多数情况下不需要（只有一条路径时自动推导）

---

## 九、过滤运算符完整列表

### 9.1 字段级运算符

| 运算符 | 示例 | 说明 |
|--------|------|------|
| `$eq` | `{"age": 30}` | 等于（可省略） |
| `$ne` | `{"age": {"$ne": 30}}` | 不等于 |
| `$gt` | `{"age": {"$gt": 30}}` | 大于 |
| `$gte` | `{"age": {"$gte": 30}}` | 大于等于 |
| `$lt` | `{"age": {"$lt": 30}}` | 小于 |
| `$lte` | `{"age": {"$lte": 30}}` | 小于等于 |
| `$in` | `{"status": {"$in": ["active", "pending"]}}` | 在数组中 |
| `$nin` | `{"status": {"$nin": ["deleted"]}}` | 不在数组中 |
| `$like` | `{"name": {"$like": "%john%"}}` | SQL 风格通配符 |
| `$regex` | `{"email": {"$regex": "^[a-z]+@.*"}}` | 正则表达式 |
| `$exists` | `{"email": {"$exists": true}}` | 字段存在性 |
| `$is_null` | `{"email": {"$is_null": true}}` | 值为 null |

### 9.2 跨表逻辑运算符

| 运算符 | 示例 | 说明 |
|--------|------|------|
| `$and` | 表之间默认 AND | `"users": {...}, "orders": {...}` 隐式 AND |
| `$or` | `{"$or": {"users": {...}, "orders": {...}}}` | 跨表 OR |
| `$not` | `{"$not": {"orders": {...}}}` | 取反 |

### 9.3 语义层次

```
顶层 key 是表名 → 多表之间 AND
"$or" key → 跨表 OR
"$and" key → 显式 AND（在 $or 内部使用）
"$not" key → 取反
单表内字段条件 → 字段之间 AND（和 MongoDB 一致）
单表内 $or → 字段间 OR（和 MongoDB 一致）
```

---

## 十、DsqpRequest 完整结构

```json
{
  "operation": "select|insert|update|delete|aggregate|observe|subscribe|actuate|call",
  "table": "表名",
  "filters": {
    "表名": { "字段": "值或运算符" },
    "$or": { "表名": {...} },
    "$and": { "表名": {...} },
    "$not": { "表名": {...} }
  },
  "fields": {
    "表名": ["字段1", "字段2"]
  },
  "data": {
    "字段": "值或更新运算符"
  },
  "via": {
    "表名": "外键字段名"
  },
  "aggregate": {
    "aggregates": [{"function": "count|sum|avg|min|max", "field": "...", "alias": "..."}],
    "group_by": ["字段"],
    "having": { "alias": { "$gt": 值 } }
  },
  "order_by": [{"field": "表名.字段", "direction": "asc|desc"}],
  "pagination": {"limit": 20, "offset": 0},
  "distinct": false,
  "sensitive": ["字段名"],
  "transaction": [操作数组],
  "transaction_id": "事务ID",
  "observer_id": "观察者ID",
  "subscription_id": "订阅ID",
  "ttl_seconds": 86400,
  "action": "动作名",
  "parameters": {},
  "operator": "算子名",
  "arguments": {},
  "timeout_ms": 500
}
```

---

## 十一、响应统一结构

### 11.1 成功响应

```json
{
  "data": [
    { "表名.字段": "值" }
  ],
  "total": 42,
  "operation": "select",
  "table": "goods",
  "error": null,
  "error_code": null
}
```

> 响应使用 `表名.字段名` 扁平前缀，直接映射 `HashMap<String, Value>`。

### 11.2 错误响应

```json
{
  "data": [],
  "total": 0,
  "operation": "select",
  "table": "nonexistent",
  "error": "Table not found",
  "error_code": "table_not_found"
}
```

### 11.3 错误码

| 错误码 | HTTP 等价 | 含义 |
|--------|----------|------|
| `table_not_found` | 404 | 表不存在 |
| `field_not_found` | 400 | 字段不存在 |
| `invalid_filter` | 400 | 过滤条件语法错误 |
| `ambiguous_relation` | 300 | 多条关系路径，需要 via 消歧 |
| `transaction_conflict` | 409 | 事务冲突 |
| `permission_denied` | 403 | 权限不足 |
| `internal_error` | 500 | 内部错误 |

---

## 十二、信创与安全

| 功能 | 说明 |
|------|------|
| 存储后端可插拔 | `StorageBackend` trait 隔离，替换 emdb 零修改上层 |
| emdb fork 自主可控 | 源码在 `crates/emdb/`，Apache 2.0 许可，可审计修改 |
| 国密加密 | 可选（emdb 已有 AES-256-GCM，国密可扩展） |
| 审计日志 | `"audit": true` 开启请求级审计 |
| 敏感数据脱敏 | `"sensitive": ["ssn"]` 自动脱敏 |

---

## 十三、与 Redis 的定位区别

```
请求链路:
  AI → DSQP → PKS-DB（计划缓存，模式缓存）→ emdb（最新数据）
  AI → Redis（结果缓存，值缓存）→ 返回

PKS-DB 缓存的是"怎么查"（执行计划）
Redis 缓存的是"查到了什么"（结果值）

两者互补，不竞争：
  如果 Redis 命中 → 直接返回，不会到达 PKS-DB
  如果 Redis 未命中 → 到达 PKS-DB，用计划缓存加速查询
```

---

## 十四、已删除的设计

| 已删除 | 原因 |
|--------|------|
| `joins` / `JoinSpec` | 关系由引擎根据 EntitySchema.relations 自动推导 |
| `atomic_data` | 合并到 `data`，统一用运算符（`$inc`/`$sub`/`$set`） |
| 结果缓存（moka 值缓存） | 和 Redis 竞争，改为模式缓存 |
| 自研 `NativeBackend` | 改为 emdb fork + 原生 DSQP 改造 |
| Schema Drift 检测 | PKS-DB 内部 observe/subscribe 主动失效，不需要被动检测 |
