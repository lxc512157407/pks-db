# Schema 定义

本指南详细介绍 PKS-DB 的 Schema 定义方式，包括 `EntityDef` 结构、`FieldDef` 字段定义、`FieldType` 类型枚举、表间关系（relations）以及 Schema 设计最佳实践。

!!! info "声明式 Schema"
    PKS-DB 采用声明式 Schema 设计。表结构在创建时通过 `EntityDef` 一次性定义，后续插入的数据必须符合 Schema 约束。

---

## 1. EntityDef 结构

`EntityDef` 是表定义的顶层结构：

```rust
pub struct EntityDef {
    pub table_name: String,
    pub fields: Vec<FieldDef>,
    pub relations: HashMap<String, RelationDef>,
    pub mode: NamespaceMode,
}
```

| 字段 | 类型 | 说明 |
|:---|:---|:---|
| `table_name` | `String` | 表名（唯一标识） |
| `fields` | `Vec<FieldDef>` | 字段定义列表 |
| `relations` | `HashMap<String, RelationDef>` | 表间关联关系 |
| `mode` | `NamespaceMode` | 存储模式（`Region` 或 `Legacy`） |

=== "Python"

    ```python
    db.create_table({
        "table_name": "users",
        "fields": [...],
        "relations": {...}
    })
    ```

=== "Rust"

    ```rust
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![...],
        relations: HashMap::new(),
        ..Default::default()
    })?;
    ```

### NamespaceMode 存储模式

| 模式 | 说明 | 适用场景 |
|:---|:---|:---|
| `Region`（默认） | Region 分区 + 封存时优化（Zone Map、Field Index） | AI Agent 查询模式（点过滤、多条件） |
| `Legacy` | 普通 Bitcask + SkipMap | 范围扫描密集的表（事件日志、时序数据） |

!!! tip "大多数场景用默认 Region 模式"
    Region 模式针对 AI Agent 的高选择性查询做了优化（Zone Map 剪枝 + 字段索引）。只有当你的表主要是范围扫描（如时间序列日志）时，才考虑 Legacy 模式。

---

## 2. FieldDef 字段定义

每个字段通过 `FieldDef` 定义：

```rust
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    pub primary_key: bool,
    pub nullable: bool,
    pub sensitive: bool,
    pub default: Option<serde_json::Value>,
    pub indexed: bool,
    pub zone_map: bool,
}
```

| 属性 | 类型 | 默认值 | 说明 |
|:---|:---|:---|:---|
| `name` | String | — | 字段名（必填） |
| `field_type` | FieldType | `String` | 字段类型 |
| `primary_key` | bool | `false` | 是否为主键 |
| `nullable` | bool | `true` | 是否允许为空 |
| `sensitive` | bool | `false` | 敏感字段（查询时自动脱敏） |
| `default` | Option<Value> | `None` | 默认值 |
| `indexed` | bool | `false` | 构建字段索引（Roaring Bitmap） |
| `zone_map` | bool | `false` | 构建 Zone Map（min/max 统计） |

### Python 中的写法

```python
{
    "name": "age",
    "field_type": "i64",
    "primary_key": False,
    "nullable": True,
    "indexed": True,
    "zone_map": True
}
```

---

## 3. FieldType 类型枚举

PKS-DB 支持以下字段类型：

```rust
pub enum FieldType {
    I64,
    F64,
    String,
    Bool,
    Bytes,
    Json,
}
// 向量类型通过 Vector(dim) 指定
```

### 类型速查表

| 类型 | Rust | Python `field_type` | 说明 | 典型用途 |
|:---|:---|:---|:---|:---|
| 64 位整数 | `FieldType::I64` | `"i64"` | 有符号 64 位整数 | ID、计数、时间戳 |
| 64 位浮点 | `FieldType::F64` | `"f64"` | IEEE 754 双精度浮点 | 价格、评分、坐标 |
| 字符串 | `FieldType::String` | `"string"` | UTF-8 字符串 | 名称、描述、文本 |
| 布尔 | `FieldType::Bool` | `"bool"` | true / false | 状态标记、开关 |
| 二进制 | `FieldType::Bytes` | `"bytes"` | 字节数组 | 图片、序列化数据 |
| JSON | `FieldType::Json` | `"json"` | 嵌套 JSON 对象 | 复杂结构化数据 |
| 向量 | `FieldType::Vector(dim)` | `"vector"` + `dimension` | 浮点向量 | 语义嵌入、特征向量 |

### 使用示例

=== "Python"

    ```python
    db.create_table({
        "table_name": "mixed_types",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "name", "field_type": "string"},
            {"name": "price", "field_type": "f64"},
            {"name": "in_stock", "field_type": "bool"},
            {"name": "metadata", "field_type": "json"},
            {"name": "image", "field_type": "bytes"},
            {"name": "embedding", "field_type": "vector", "dimension": 768},
        ],
        "relations": {}
    })
    ```

=== "Rust"

    ```rust
    db.create_table(EntityDef {
        table_name: "mixed_types".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "price".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "in_stock".into(), field_type: FieldType::Bool, ..Default::default() },
            FieldDef { name: "metadata".into(), field_type: FieldType::Json, ..Default::default() },
            FieldDef { name: "image".into(), field_type: FieldType::Bytes, ..Default::default() },
            FieldDef { name: "embedding".into(), field_type: FieldType::Vector(768), ..Default::default() },
        ],
        ..Default::default()
    })?;
    ```

!!! tip "Vector 维度选择"
    | 模型 | 典型维度 |
    |:---|:---|
    | OpenAI text-embedding-3-small | 1536 |
    | BGE-base-zh | 768 |
    | MiniLM | 384 |
    | 测试/原型 | 64-128 |

---

## 4. 索引选项详解

### 4.1 indexed（字段索引）

为高选择性字段构建 Roaring Bitmap 索引，加速等值过滤：

```python
{"name": "category", "field_type": "string", "indexed": True}
```

**适用场景**：枚举值较少但过滤频繁的字段（如 `status`、`category`、`type`）。

!!! warning "不要对所有字段加索引"
    索引会占用额外内存并降低写入速度。只为**高选择性**（区分度高）且**过滤频繁**的字段建索引。

### 4.2 zone_map（Zone Map）

为有序字段构建 min/max 统计信息，加速范围查询的块剪枝：

```python
{"name": "created_at", "field_type": "i64", "zone_map": True}
```

**适用场景**：时间戳、自增 ID、有序数值字段。

!!! info "Zone Map 工作原理"
    Zone Map 记录每个数据块（Stripe）的最小值和最大值。范围查询时，如果查询范围 `[min, max]` 与块的 `[block_min, block_max]` 不相交，整个块被跳过，无需读取。

### 4.3 sensitive（敏感字段）

标记为敏感的字段在查询响应中自动脱敏：

```python
{"name": "phone", "field_type": "string", "sensitive": True}
# 查询返回: {"phone": "138****5678"} 而非完整手机号
```

---

## 5. 表间关系（Relations）

`relations` 定义表与表之间的关联，用于自动 JOIN：

```rust
pub struct RelationDef {
    pub target_table: String,
    pub key: String,          // 本表的关联键
    pub target_key: String,   // 目标表的关联键
    pub access: AccessLevel,  // 访问级别
}
```

### 5.1 定义关系

=== "Python"

    ```python
    db.create_table({
        "table_name": "orders",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "user_id", "field_type": "i64"},
            {"name": "amount", "field_type": "f64"},
        ],
        "relations": {
            "user": {
                "target_table": "users",
                "key": "user_id",
                "target_key": "id",
                "access": "auto"
            }
        }
    })
    ```

=== "Rust"

    ```rust
    use pks_db::entity::relation::{RelationDef, AccessLevel};

    let mut relations = HashMap::new();
    relations.insert("user".into(), RelationDef {
        target_table: "users".into(),
        key: "user_id".into(),
        target_key: "id".into(),
        access: AccessLevel::Auto,
    });

    db.create_table(EntityDef {
        table_name: "orders".into(),
        fields: vec![...],
        relations,
        ..Default::default()
    })?;
    ```

### 5.2 AccessLevel 访问级别

| 级别 | 说明 |
|:---|:---|
| `Auto` | 自动 JOIN，查询时可直接访问关联表字段 |
| `Explicit` | 需要显式声明才能 JOIN |
| `Private` | 不允许跨表访问 |

### 5.3 多表关联查询

定义关系后，可通过点号语法查询关联表字段：

```python
# 查询订单及其关联的用户名
result = db.execute({
    "operation": "query",
    "table": "orders",
    "select": ["id", "amount", "users.name"],
    "filters": {"users.name": {"=": "张三"}}
})
```

---

## 6. 最佳实践

### 6.1 主键设计

```python
# ✅ 推荐：使用自增整数作为主键
{"name": "id", "field_type": "i64", "primary_key": True}

# ✅ 也可：使用字符串主键（如 UUID）
{"name": "uid", "field_type": "string", "primary_key": True}
```

!!! tip "主键选择"
    - 整数主键（`i64`）性能最优，Bitcask 哈希查找 O(1)。
    - 字符串主键适合分布式场景或自然键。
    - 每张表必须有且仅有一个主键。

### 6.2 向量字段命名

```python
# ✅ 推荐：统一命名为 embedding
{"name": "embedding", "field_type": "vector", "dimension": 768}

# 多向量场景：语义化命名
{"name": "title_embedding", "field_type": "vector", "dimension": 384}
{"name": "content_embedding", "field_type": "vector", "dimension": 768}
```

### 6.3 时间戳字段

```python
# ✅ 推荐：时间戳加 zone_map，支持高效范围查询
{"name": "created_at", "field_type": "i64", "zone_map": True}
{"name": "updated_at", "field_type": "i64", "zone_map": True}
```

### 6.4 枚举字段

```python
# ✅ 推荐：状态/分类字段加 indexed
{"name": "status", "field_type": "string", "indexed": True}
{"name": "category", "field_type": "string", "indexed": True}
```

### 6.5 敏感数据

```python
# ✅ 敏感字段标记 sensitive
{"name": "phone", "field_type": "string", "sensitive": True}
{"name": "id_card", "field_type": "string", "sensitive": True}
```

---

## 7. 完整 Schema 示例

以下是一个博客系统的完整 Schema 定义：

```python
db.create_table({
    "table_name": "authors",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "name", "field_type": "string"},
        {"name": "email", "field_type": "string", "sensitive": True},
        {"name": "bio_embedding", "field_type": "vector", "dimension": 384},
    ],
    "relations": {}
})

db.create_table({
    "table_name": "articles",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "author_id", "field_type": "i64", "indexed": True},
        {"name": "title", "field_type": "string"},
        {"name": "content", "field_type": "string"},
        {"name": "status", "field_type": "string", "indexed": True},  # draft/published
        {"name": "views", "field_type": "i64"},
        {"name": "content_embedding", "field_type": "vector", "dimension": 768},
        {"name": "created_at", "field_type": "i64", "zone_map": True},
        {"name": "updated_at", "field_type": "i64", "zone_map": True},
    ],
    "relations": {
        "author": {
            "target_table": "authors",
            "key": "author_id",
            "target_key": "id",
            "access": "auto"
        }
    }
})

db.create_table({
    "table_name": "comments",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "article_id", "field_type": "i64", "indexed": True},
        {"name": "author_name", "field_type": "string"},
        {"name": "content", "field_type": "string"},
        {"name": "created_at", "field_type": "i64", "zone_map": True},
    ],
    "relations": {
        "article": {
            "target_table": "articles",
            "key": "article_id",
            "target_key": "id",
            "access": "auto"
        }
    }
})
```

!!! tip "Schema 设计检查清单"
    - [ ] 每张表有唯一主键
    - [ ] 时间戳字段标记 `zone_map`
    - [ ] 高频过滤的枚举字段标记 `indexed`
    - [ ] 敏感字段标记 `sensitive`
    - [ ] 外键关系在 `relations` 中定义
    - [ ] 向量维度与 Embedding 模型匹配

---

## 下一步

- [Rust API 使用](rust-api.md) — 在 Rust 中使用 EntityDef
- [迁移指南（从 SQLite）](migration.md) — SQL 表结构到 PKS-DB Schema 的映射
- [性能调优](performance.md) — 索引和 Zone Map 的性能影响
