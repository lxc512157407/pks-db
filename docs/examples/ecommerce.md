# 电商系统案例

本案例演示如何使用 PKS-DB 构建电商后端，涵盖商品搜索、订单处理（Saga 补偿事务）、实时库存监控（watch）等核心场景。

!!! info "为什么用 PKS-DB 做电商"
    电商系统的核心痛点是"事务一致性 + 全文搜索 + 实时库存"三者的整合。传统方案需要 MySQL（事务）+ Elasticsearch（搜索）+ Redis（库存缓存）三套系统。PKS-DB 用一个嵌入式引擎覆盖全部需求。

---

## 1. 架构总览

```
┌─────────────────────────────────────────────────────┐
│                    电商后端                           │
├──────────┬──────────────┬──────────────┬───────────┤
│ 商品搜索  │  订单处理     │  库存监控     │ 用户管理  │
│ query    │  transact    │  watch       │ CRUD     │
│ (BM25)   │  (saga)      │  (实时事件)  │          │
├──────────┴──────────────┴──────────────┴───────────┤
│              PKS-DB 嵌入式引擎                        │
│  Bitcask (KV) + BM25 (全文) + Saga (事务) + Watch   │
└─────────────────────────────────────────────────────┘
```

---

## 2. Schema 设计

电商系统包含商品、订单、用户、库存四张表：

=== "Python"

    ```python
    from pksdb import PksDb

    db = PksDb()

    # 商品表
    db.create_table({
        "table_name": "products",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "name", "field_type": "string"},
            {"name": "description", "field_type": "string"},
            {"name": "price", "field_type": "f64"},
            {"name": "category", "field_type": "string", "indexed": True},
            {"name": "tags", "field_type": "string"},
        ],
        "relations": {
            "inventory": {
                "target_table": "inventory",
                "key": "id",
                "target_key": "product_id",
                "access": "auto"
            }
        }
    })

    # 订单表
    db.create_table({
        "table_name": "orders",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "user_id", "field_type": "i64", "indexed": True},
            {"name": "product_id", "field_type": "i64"},
            {"name": "quantity", "field_type": "i64"},
            {"name": "amount", "field_type": "f64"},
            {"name": "status", "field_type": "string"},  # pending/paid/shipped/cancelled
            {"name": "created_at", "field_type": "i64", "zone_map": True},
        ],
        "relations": {
            "products": {"target_table": "products", "key": "product_id", "target_key": "id", "access": "auto"},
            "users": {"target_table": "users", "key": "user_id", "target_key": "id", "access": "auto"},
        }
    })

    # 用户表
    db.create_table({
        "table_name": "users",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "name", "field_type": "string"},
            {"name": "email", "field_type": "string"},
            {"name": "balance", "field_type": "f64"},
        ],
        "relations": {}
    })

    # 库存表
    db.create_table({
        "table_name": "inventory",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "product_id", "field_type": "i64", "indexed": True},
            {"name": "stock", "field_type": "i64"},
            {"name": "reserved", "field_type": "i64"},  # 预占数量
        ],
        "relations": {
            "products": {"target_table": "products", "key": "product_id", "target_key": "id", "access": "auto"}
        }
    })
    ```

=== "Rust"

    ```rust
    use pks_db::{PksDb, entity::{EntityDef, FieldDef, FieldType}};

    let db = PksDb::open_memory()?;

    db.create_table(EntityDef {
        table_name: "products".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "price".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "category".into(), field_type: FieldType::String, indexed: true, ..Default::default() },
        ],
        ..Default::default()
    })?;
    ```

!!! tip "关系定义"
    `relations` 定义了表间的关联关系（外键）。设置 `access: "auto"` 后，查询时可通过点号语法自动 JOIN 关联表字段，如 `products.inventory.stock`。

---

## 3. 商品搜索（全文 + 分类过滤）

### 3.1 插入商品数据

```python
products = [
    {"id": 1, "name": "Rust 编程语言实战", "description": "从入门到精通 Rust 系统编程", "price": 89.0, "category": "图书", "tags": "编程,Rust"},
    {"id": 2, "name": "机械键盘 RGB 背光", "description": "客制化机械键盘 青轴 热插拔", "price": 459.0, "category": "外设", "tags": "键盘,RGB"},
    {"id": 3, "name": "Rust 异步编程", "description": "tokio 运行时与异步生态深度解析", "price": 79.0, "category": "图书", "tags": "编程,异步"},
    {"id": 4, "name": "无线鼠标 静音", "description": "办公无线蓝牙鼠标 充电静音", "price": 129.0, "category": "外设", "tags": "鼠标,无线"},
]

db.execute({
    "operation": "insert",
    "table": "products",
    "data": products
})
```

### 3.2 全文搜索 + 分类过滤

使用 `query` 操作并传入 `query_text` 触发 BM25 全文检索：

```python
# 搜索 "Rust" 相关商品，只看图书分类
result = db.execute({
    "operation": "query",
    "table": "products",
    "query_text": "Rust 编程",
    "filters": {"category": "图书"},
    "top_k": 10
})

for p in result.get("data", []):
    print(f"  {p['name']} - ¥{p['price']}")
```

### 3.3 价格范围过滤

使用 `query` 操作配合数学运算符进行范围过滤：

```python
# 查找 50-200 元的外设商品
result = db.execute({
    "operation": "query",
    "table": "products",
    "filters": {
        "category": "外设",
        "price": {">=": 50, "<=": 200}
    },
    "order_by": [{"field": "price", "dir": "asc"}],
    "page": 1,
    "page_size": 20
})
```

!!! warning "使用数学运算符"
    DSQP v1.5 过滤运算符使用数学符号：`>`、`>=`、`<`、`<=`、`=`、`!=`。
    不要使用 `$gt`、`$gte`、`$lt`、`$lte` 等 MongoDB 风格前缀。

---

## 4. 订单处理（transact + Saga 补偿事务）

下单是一个典型的多步骤事务：**创建订单 → 扣减库存 → 扣款**。任一步骤失败需要回滚前面的操作。

### 4.1 Saga 事务流程

```
transact (mode: saga)
    │
    ├── 步骤1: 创建订单 (status=pending)
    │     补偿: 删除订单
    │
    ├── 步骤2: 扣减库存 (stock -= quantity)
    │     补偿: 恢复库存 (stock += quantity)
    │
    ├── 步骤3: 用户扣款 (balance -= amount)
    │     补偿: 退款 (balance += amount)
    │
    └── 全部成功 → 订单状态改为 paid
         任一失败 → 逆序执行补偿
```

### 4.2 实现

使用 `transact` 操作并设置 `mode: "saga"`：

```python
def place_order(db, user_id: int, product_id: int, quantity: int) -> dict:
    """下单：创建订单 → 扣库存 → 扣款（Saga 补偿事务）"""

    # 先查询商品价格和库存
    product = db.execute({
        "operation": "query",
        "table": "products",
        "filters": {"id": product_id}
    })
    if not product.get("data"):
        return {"error": "商品不存在"}

    price = product["data"][0]["price"]
    amount = price * quantity

    inv = db.execute({
        "operation": "query",
        "table": "inventory",
        "filters": {"product_id": product_id}
    })
    if not inv.get("data") or inv["data"][0]["stock"] < quantity:
        return {"error": "库存不足"}

    # 执行 Saga 补偿事务
    result = db.execute({
        "operation": "transact",
        "mode": "saga",
        "steps": [
            {
                "name": "创建订单",
                "operation": "insert",
                "table": "orders",
                "data": {
                    "user_id": user_id,
                    "product_id": product_id,
                    "quantity": quantity,
                    "amount": amount,
                    "status": "pending"
                }
            },
            {
                "name": "扣减库存",
                "operation": "update",
                "table": "inventory",
                "filters": {"product_id": product_id},
                "data": {"stock": {"$sub": quantity}}
            },
            {
                "name": "用户扣款",
                "operation": "update",
                "table": "users",
                "filters": {"id": user_id},
                "data": {"balance": {"$sub": amount}}
            }
        ],
        "compensations": {
            "创建订单": {
                "name": "取消订单",
                "operation": "update",
                "table": "orders",
                "filters": {"user_id": user_id, "status": "pending"},
                "data": {"status": "cancelled"}
            },
            "扣减库存": {
                "name": "恢复库存",
                "operation": "update",
                "table": "inventory",
                "filters": {"product_id": product_id},
                "data": {"stock": {"$add": quantity}}
            },
            "用户扣款": {
                "name": "退款",
                "operation": "update",
                "table": "users",
                "filters": {"id": user_id},
                "data": {"balance": {"$add": amount}}
            }
        }
    })

    return result
```

!!! warning "Saga 补偿的关键"
    - 补偿操作必须**幂等**（可重复执行不产生副作用）。
    - 步骤3（扣款）失败时，Saga 会**逆序**执行步骤2和步骤1的补偿。
    - 补偿操作通过步骤名（`name`）匹配，确保命名唯一。

!!! tip "$sub / $add 运算符"
    `{"stock": {"$sub": quantity}}` 表示原子减法操作，避免先读后写的竞态条件。
    这些是更新操作中的原子运算符，与过滤运算符（`>`、`>=` 等）是不同的类别。

!!! tip "transact 操作格式"
    DSQP v1.5 使用 `transact` 操作替代旧的 `saga` 操作。
    格式为 `{"operation": "transact", "mode": "saga", "steps": [...], "compensations": {...}}`。

---

## 5. 实时库存监控（watch）

使用 `watch` 操作监听库存变化，实现实时告警：

```python
# 开始监听 inventory 表的变化
db.execute({
    "operation": "watch",
    "table": "inventory",
    "action": "start"
})

# 轮询获取变更事件
import time

def watch_inventory(db):
    """持续监控库存变化"""
    while True:
        events = db.execute({
            "operation": "watch",
            "table": "inventory",
            "action": "poll",
            "since": 0
        })

        for event in events.get("data", []):
            if event.get("op") == "update":
                stock = event.get("data", {}).get("stock", 0)
                if stock < 10:
                    print(f"⚠️ 库存告警: 商品 {event['key']} 仅剩 {stock} 件")
                else:
                    print(f"📦 库存更新: 商品 {event['key']} → {stock} 件")

        time.sleep(1)  # 每秒轮询一次
```

!!! info "watch 操作"
    DSQP v1.5 使用 `watch` 操作统一替代旧的 `observe` 和 `subscribe`。
    - `action: "start"`：注册对某张表的变更监听。
    - `action: "poll"`：拉取自某个 LSN（日志序列号）以来的增量变更事件。
    - 每个变更事件包含：表名、主键、操作类型（insert/update/delete）、变更后的数据。

---

## 6. 完整 Python 实现

```python
from pksdb import PksDb
import time

class EcommerceBackend:
    """基于 PKS-DB 的电商后端"""

    def __init__(self):
        self.db = PksDb()
        self._init_schema()
        self._seed_data()

    def _init_schema(self):
        # 商品表
        self.db.create_table({
            "table_name": "products",
            "fields": [
                {"name": "id", "field_type": "i64", "primary_key": True},
                {"name": "name", "field_type": "string"},
                {"name": "description", "field_type": "string"},
                {"name": "price", "field_type": "f64"},
                {"name": "category", "field_type": "string", "indexed": True},
            ],
            "relations": {}
        })
        # 订单表
        self.db.create_table({
            "table_name": "orders",
            "fields": [
                {"name": "id", "field_type": "i64", "primary_key": True},
                {"name": "user_id", "field_type": "i64", "indexed": True},
                {"name": "product_id", "field_type": "i64"},
                {"name": "quantity", "field_type": "i64"},
                {"name": "amount", "field_type": "f64"},
                {"name": "status", "field_type": "string"},
                {"name": "created_at", "field_type": "i64", "zone_map": True},
            ],
            "relations": {}
        })
        # 用户表
        self.db.create_table({
            "table_name": "users",
            "fields": [
                {"name": "id", "field_type": "i64", "primary_key": True},
                {"name": "name", "field_type": "string"},
                {"name": "balance", "field_type": "f64"},
            ],
            "relations": {}
        })
        # 库存表
        self.db.create_table({
            "table_name": "inventory",
            "fields": [
                {"name": "id", "field_type": "i64", "primary_key": True},
                {"name": "product_id", "field_type": "i64", "indexed": True},
                {"name": "stock", "field_type": "i64"},
            ],
            "relations": {}
        })

    def _seed_data(self):
        self.db.execute({"operation": "insert", "table": "products", "data": [
            {"id": 1, "name": "Rust 编程实战", "description": "系统编程入门到精通", "price": 89.0, "category": "图书"},
            {"id": 2, "name": "机械键盘", "description": "RGB 背光热插拔", "price": 459.0, "category": "外设"},
        ]})
        self.db.execute({"operation": "insert", "table": "users", "data": [
            {"id": 1, "name": "张三", "balance": 1000.0},
        ]})
        self.db.execute({"operation": "insert", "table": "inventory", "data": [
            {"id": 1, "product_id": 1, "stock": 50},
            {"id": 2, "product_id": 2, "stock": 5},
        ]})

    def search_products(self, keyword: str, category: str = None):
        params = {"operation": "query", "table": "products", "query_text": keyword, "top_k": 10}
        if category:
            params["filters"] = {"category": category}
        return self.db.execute(params)

    def place_order(self, user_id: int, product_id: int, quantity: int):
        return self.db.execute({
            "operation": "transact",
            "mode": "saga",
            "steps": [
                {"name": "创建订单", "operation": "insert", "table": "orders",
                 "data": {"user_id": user_id, "product_id": product_id, "quantity": quantity,
                          "amount": 89.0 * quantity, "status": "pending", "created_at": int(time.time())}},
                {"name": "扣减库存", "operation": "update", "table": "inventory",
                 "filters": {"product_id": product_id}, "data": {"stock": {"$sub": quantity}}},
                {"name": "用户扣款", "operation": "update", "table": "users",
                 "filters": {"id": user_id}, "data": {"balance": {"$sub": 89.0 * quantity}}},
            ],
            "compensations": {
                "创建订单": {"name": "取消订单", "operation": "update", "table": "orders",
                          "filters": {"user_id": user_id, "status": "pending"}, "data": {"status": "cancelled"}},
                "扣减库存": {"name": "恢复库存", "operation": "update", "table": "inventory",
                          "filters": {"product_id": product_id}, "data": {"stock": {"$add": quantity}}},
                "用户扣款": {"name": "退款", "operation": "update", "table": "users",
                          "filters": {"id": user_id}, "data": {"balance": {"$add": 89.0 * quantity}}},
            }
        })


# --- 运行示例 ---
shop = EcommerceBackend()

print("=== 商品搜索 ===")
for p in shop.search_products("Rust", "图书").get("data", []):
    print(f"  {p['name']} - ¥{p['price']}")

print("=== 下单 ===")
result = shop.place_order(user_id=1, product_id=1, quantity=2)
print(f"  事务结果: {result.get('status', 'unknown')}")

print("=== 库存检查 ===")
inv = shop.db.execute({"operation": "query", "table": "inventory", "filters": {"product_id": 1}})
print(f"  剩余库存: {inv['data'][0]['stock']}")
```

---

## 7. 替代传统电商技术栈

| 传统方案 | 组件 | 职责 | PKS-DB 替代 |
|:---|:---|:---|:---|
| MySQL / PostgreSQL | 独立数据库 | 事务、结构化存储 | Bitcask + `transact` |
| Elasticsearch | 独立搜索引擎 | 商品全文搜索 | BM25 倒排索引 |
| Redis | 独立缓存 | 库存实时缓存 | `watch` + 内存引擎 |
| 消息队列 (Kafka) | 独立中间件 | 库存变更通知 | `watch` |

!!! tip "架构简化收益"
    - **部署**：从 4 个独立服务简化为 1 个嵌入式库。
    - **一致性**：事务、搜索、缓存共享同一份数据，无需跨服务同步。
    - **延迟**：商品搜索 ~300µs，下单事务 < 1ms（无网络往返）。

!!! warning "适用边界"
    PKS-DB 是单机嵌入式数据库。高并发电商（日均亿级订单）仍建议使用分布式数据库。
    PKS-DB 适合中小规模电商、边缘计算场景、或作为大型系统中的热点数据缓存层。

---

## 下一步

- [AI Agent 记忆系统案例](ai-agent.md) — Agent 如何管理用户购物偏好记忆
- [Rust API 使用](../guides/rust-api.md) — 在 Rust 服务中嵌入 PKS-DB
- [性能调优](../guides/performance.md) — 批量插入和高并发优化
