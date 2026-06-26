# 迁移指南（从 SQLite）

本指南帮助开发者从 SQLite 迁移到 PKS-DB，涵盖 SQL 到 DSQP v1.5 的操作映射、数据迁移步骤、常见陷阱以及性能对比。

!!! info "为什么从 SQLite 迁移到 PKS-DB"
    SQLite 是最流行的嵌入式数据库，但它为人类设计查询接口（SQL）。PKS-DB 为 AI Agent 设计查询接口（DSQP），且内置向量搜索、全文检索、AI 记忆等 AI 原生能力。

---

## 1. 核心差异对比

| 维度 | SQLite | PKS-DB |
|:---|:---|:---|
| 查询语言 | SQL（字符串拼接） | DSQP v1.5（结构化 JSON） |
| 注入风险 | SQL 注入 | 无（协议层验证） |
| 向量搜索 | 需扩展（sqlite-vec） | 内置 HNSW |
| 全文检索 | FTS5 扩展 | 内置 BM25 |
| AI 记忆 | 无 | 内置 `memory` 操作 |
| 事务模型 | ACID（单机） | `transact`（Saga 补偿事务） |
| 加密 | 需扩展（SQLCipher） | 内置 SM4-GCM |
| 部署方式 | 嵌入式（.so/.dll） | 嵌入式（.so/.dll） |
| 存储引擎 | B-Tree | Bitcask + PAX |

---

## 2. SQL 到 DSQP v1.5 操作映射

### 2.1 速查表

| SQL 操作 | DSQP v1.5 等价 | 说明 |
|:---|:---|:---|
| `CREATE TABLE` | `create_table()` | 建表 |
| `INSERT INTO` | `{"operation": "insert"}` | 插入 |
| `SELECT` | `{"operation": "query"}` | 查询 |
| `UPDATE` | `{"operation": "update"}` | 更新 |
| `DELETE` | `{"operation": "delete"}` | 删除 |
| `INSERT OR REPLACE` | `{"operation": "upsert"}` | 存在则更新 |
| `SELECT ... WHERE x > n` | `{"filters": {"x": {">": n}}}` | 条件过滤 |
| `SELECT ... LIMIT n OFFSET m` | `{"page": m/n+1, "page_size": n}` | 分页 |
| `SELECT ... ORDER BY` | `{"order_by": [{"field": "...", "dir": "..."}]}` | 排序 |
| `SELECT COUNT(*)` | `{"operation": "aggregate", "agg_type": "count"}` | 聚合 |
| `SELECT DISTINCT` | `{"distinct": true}` | 去重 |
| `BEGIN/COMMIT` | `{"operation": "transact", "mode": "saga", ...}` | 事务 |
| `FTS5 MATCH` | `{"operation": "query", "query_text": "..."}` | 全文检索 |

!!! warning "DSQP v1.5 关键变更"
    - `SELECT` → `query`（不是 `select`）
    - `FTS5 MATCH` → `query` + `query_text`（不是 `textsearch`）
    - `WHERE age > 25` → `"filters": {"age": {">": 25}}`（不是 `$gt`）
    - `LIMIT/OFFSET` → `"page"` / `"page_size"`（不是 `pagination`）

### 2.2 详细映射

#### 建表

```sql
-- SQLite
CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    age INTEGER,
    score REAL,
    created_at INTEGER
);
```

```python
# PKS-DB
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True, "nullable": False},
        {"name": "name", "field_type": "string", "nullable": False},
        {"name": "age", "field_type": "i64"},
        {"name": "score", "field_type": "f64"},
        {"name": "created_at", "field_type": "i64", "zone_map": True},
    ],
    "relations": {}
})
```

#### 插入

```sql
-- SQLite
INSERT INTO users (id, name, age) VALUES (1, '张三', 25);
INSERT INTO users (id, name, age) VALUES (2, '李四', 30);
```

```python
# PKS-DB（批量插入）
db.execute({
    "operation": "insert",
    "table": "users",
    "data": [
        {"id": 1, "name": "张三", "age": 25},
        {"id": 2, "name": "李四", "age": 30}
    ]
})
```

#### 查询

```sql
-- SQLite
SELECT name, age FROM users WHERE age > 20 AND city = '北京' ORDER BY age DESC LIMIT 10;
```

```python
# PKS-DB（DSQP v1.5）
db.execute({
    "operation": "query",
    "table": "users",
    "select": ["name", "age"],
    "filters": {"age": {">": 20}, "city": "北京"},
    "order_by": [{"field": "age", "dir": "desc"}],
    "page": 1,
    "page_size": 10
})
```

!!! tip "字段投影和分页"
    - 字段投影：`"select": ["name", "age"]`（DSQP v1.5 使用 `select` 数组，而非旧的 `"fields": {"users": [...]}` 格式）。
    - 分页：`"page": 1, "page_size": 10`（DSQP v1.5 使用 `page`/`page_size`，而非 `limit`/`offset`）。

#### 更新

```sql
-- SQLite
UPDATE users SET age = 26, city = '上海' WHERE id = 1;
```

```python
# PKS-DB
db.execute({
    "operation": "update",
    "table": "users",
    "filters": {"id": 1},
    "data": {"age": 26, "city": "上海"}
})
```

#### 删除

```sql
-- SQLite
DELETE FROM users WHERE age < 18;
```

```python
# PKS-DB
db.execute({
    "operation": "delete",
    "table": "users",
    "filters": {"age": {"<": 18}}
})
```

#### Upsert

```sql
-- SQLite
INSERT OR REPLACE INTO users (id, name, age) VALUES (1, '张三', 26);
```

```python
# PKS-DB
db.execute({
    "operation": "upsert",
    "table": "users",
    "data": {"id": 1, "name": "张三", "age": 26}
})
```

#### 聚合

```sql
-- SQLite
SELECT city, COUNT(*), AVG(age) FROM users GROUP BY city HAVING COUNT(*) > 10;
```

```python
# PKS-DB
db.execute({
    "operation": "aggregate",
    "table": "users",
    "agg_type": "count",
    "column": "*",
    "filters": {}  # having 条件
})
```

#### 全文检索

```sql
-- SQLite (FTS5)
SELECT * FROM articles WHERE articles MATCH 'Rust 数据库' LIMIT 10;
```

```python
# PKS-DB（内置 BM25，使用 query 操作）
db.execute({
    "operation": "query",
    "table": "articles",
    "query_text": "Rust 数据库",
    "top_k": 10
})
```

---

## 3. 数据类型映射

| SQLite 类型 | PKS-DB FieldType | 说明 |
|:---|:---|:---|
| `INTEGER` | `I64` | 整数 |
| `REAL` | `F64` | 浮点数 |
| `TEXT` | `String` | 文本 |
| `BLOB` | `Bytes` | 二进制 |
| `BOOLEAN` | `Bool` | 布尔（SQLite 无原生布尔） |
| — | `Vector(dim)` | 向量（SQLite 不支持） |
| `JSON` | `Json` | JSON 对象 |

---

## 4. 数据迁移步骤

### 步骤 1: 导出 SQLite 数据

```bash
# 导出为 JSON
sqlite3 mydata.db <<'SQL'
.mode json
.output users.json
SELECT * FROM users;
.output articles.json
SELECT * FROM articles;
SQL
```

或用 Python 导出：

```python
import sqlite3
import json

conn = sqlite3.connect("mydata.db")
conn.row_factory = sqlite3.Row

cursor = conn.execute("SELECT * FROM users")
rows = [dict(row) for row in cursor]

with open("users.json", "w", encoding="utf-8") as f:
    json.dump(rows, f, ensure_ascii=False)
```

### 步骤 2: 在 PKS-DB 中重建 Schema

```python
from pksdb import PksDb

db = PksDb()

# 根据 SQLite 表结构创建 PKS-DB Schema
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "name", "field_type": "string"},
        {"name": "age", "field_type": "i64"},
        {"name": "created_at", "field_type": "i64", "zone_map": True},
    ],
    "relations": {}
})
```

### 步骤 3: 导入数据

```python
import json

with open("users.json", "r", encoding="utf-8") as f:
    users = json.load(f)

# 批量插入
db.execute({
    "operation": "insert",
    "table": "users",
    "data": users
})
```

### 步骤 4: 验证数据

```python
# 验证记录数
result = db.execute({"operation": "aggregate", "table": "users", "agg_type": "count"})
print(f"迁移记录数: {result}")

# 抽样验证
result = db.execute({
    "operation": "query",
    "table": "users",
    "page": 1,
    "page_size": 5
})
for row in result.get("data", []):
    print(row)
```

!!! tip "大数据量迁移"
    如果数据量超过 10 万行，建议分批导入（每批 1000-5000 行），避免单次请求过大。

---

## 5. 常见陷阱

### 5.1 主键自增

```sql
-- SQLite: AUTOINCREMENT
CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, ...);
```

```python
# PKS-DB: 无 AUTOINCREMENT，需手动管理 ID
# 方案1: 应用层维护计数器
# 方案2: 使用时间戳或 UUID 作为主键
db.execute({
    "operation": "insert",
    "table": "users",
    "data": {"id": generate_id(), "name": "张三"}  # 手动生成 ID
})
```

!!! warning "主键必须手动提供"
    PKS-DB 不会自动生成主键值。插入时必须提供主键字段。

### 5.2 JOIN 语法

```sql
-- SQLite: 显式 JOIN
SELECT u.name, o.amount FROM users u JOIN orders o ON u.id = o.user_id;
```

```python
# PKS-DB: 通过 relations 自动 JOIN（需在 Schema 中定义关系）
db.execute({
    "operation": "query",
    "table": "users",
    "select": ["name", "amount"],
    # 自动通过 relations 中定义的 user_id → id 关联
})
```

### 5.3 类型严格性

```sql
-- SQLite: 弱类型（可存任意类型到任意列）
INSERT INTO users (age) VALUES ('twenty');  -- SQLite 允许
```

```python
# PKS-DB: 强类型（Schema 定义后类型固定）
db.execute({"operation": "insert", "table": "users", "data": {"age": "twenty"}})
# 自动类型转换: "twenty" 无法转为 i64 → 报错
# "25" 可以转为 25（字符串数字 → 整数）
```

!!! info "自动类型转换"
    PKS-DB 支持安全的自动类型转换：`"25"` → `25`（字符串数字→整数），`"true"` → `true`（字符串→布尔）。但无法转换的值会报错。

### 5.4 事务差异

```sql
-- SQLite: ACID 事务
BEGIN;
INSERT INTO orders ...;
UPDATE inventory ...;
COMMIT;
```

```python
# PKS-DB: transact + Saga 补偿事务（非 ACID，但支持跨表回滚）
db.execute({
    "operation": "transact",
    "mode": "saga",
    "steps": [
        {"name": "创建订单", "operation": "insert", "table": "orders", "data": {...}},
        {"name": "扣减库存", "operation": "update", "table": "inventory", "filters": {...}, "data": {...}},
    ],
    "compensations": {
        "创建订单": {"name": "取消订单", ...},
        "扣减库存": {"name": "恢复库存", ...},
    }
})
```

!!! warning "Saga ≠ ACID"
    SQLite 的 ACID 事务保证原子性（要么全成功要么全回滚）。PKS-DB 的 `transact` 是补偿事务：步骤可能部分成功，失败时执行补偿操作。适合长事务和跨服务场景。

---

## 6. 性能对比

### 6.1 点查询（Point Lookup）

| 数据库 | 延迟 | 说明 |
|:---|:---|:---|
| SQLite | ~10-50µs | B-Tree 查找 |
| PKS-DB | < 5µs | Bitcask 哈希查找 O(1) |

### 6.2 批量插入

| 数据库 | 吞吐 | 说明 |
|:---|:---|:---|
| SQLite | ~50K ops/s | 单线程写入 |
| PKS-DB | > 1M ops/s | Group Commit + 追加写入 |

### 6.3 全文检索

| 数据库 | 延迟（10K 文档） | 说明 |
|:---|:---|:---|
| SQLite FTS5 | ~1-5ms | 倒排索引 |
| PKS-DB BM25 | ~303µs | 倒排索引 + 自适应分词 |

### 6.4 向量搜索

| 数据库 | 延迟（10K 向量） | 说明 |
|:---|:---|:---|
| SQLite + sqlite-vec | ~5-20ms | 暴力扫描 |
| PKS-DB HNSW | ~243µs | 近似最近邻图搜索 |

!!! tip "性能优势总结"
    PKS-DB 在点查询（10x）、批量插入（20x）、向量搜索（20-80x）方面显著优于 SQLite。
    这得益于 Bitcask 的追加写入设计和 HNSW 图索引。

---

## 7. 迁移决策清单

!!! tip "适合迁移的场景"
    - [ ] 需要 AI Agent 直接操作数据库（DSQP 替代 SQL）
    - [ ] 需要向量语义搜索（HNSW）
    - [ ] 需要全文检索（BM25）
    - [ ] 需要 AI 记忆管理（`memory` 操作）
    - [ ] 需要国密加密（SM4-GCM）
    - [ ] 对写入吞吐有极高要求（>100K ops/s）

!!! warning "不适合迁移的场景"
    - [ ] 依赖复杂的 SQL 窗口函数（ROW_NUMBER、RANK）
    - [ ] 依赖 CTE 递归查询
    - [ ] 需要多节点共享数据（PKS-DB 是单机嵌入式）
    - [ ] 依赖 SQLite 特有的触发器机制

---

## 下一步

- [Schema 定义](schema.md) — 详细了解 PKS-DB 的表结构设计
- [Python SDK 使用](python-sdk.md) — 用 Python 快速上手
- [性能调优](performance.md) — 迁移后的性能优化
