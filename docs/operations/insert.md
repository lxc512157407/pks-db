# 插入数据（insert）

`insert` 操作向表中写入新记录。支持单条插入、批量插入、Upsert 模式、TTL 自动过期和敏感字段加密。

!!! info "自动主键生成"
    插入时系统自动分配递增的 `id` 字段作为主键，无需手动指定。

---

## 一、单条插入

`data` 为 JSON 对象时执行单条插入：

```json
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "age": 25, "city": "北京"}
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "insert",
  "table": "users",
  "data": [{"id": 1, "name": "张三", "age": 25, "city": "北京"}],
  "total": 1
}
```

---

## 二、批量插入

`data` 为 JSON 数组时执行批量插入：

```json
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "张三", "age": 25},
    {"name": "李四", "age": 30},
    {"name": "王五", "age": 28}
  ]
}
```

!!! tip "批量写入性能"
    批量插入利用底层 `append_batch` 一次性写入，性能远高于逐条插入。

---

## 三、Upsert 模式（mode: "upsert"）

设置 `mode: "upsert"` 实现"存在则更新、不存在则插入"的幂等写入：

```json
{
  "operation": "insert",
  "table": "users",
  "mode": "upsert",
  "filters": {"name": "张三"},
  "data": {"name": "张三", "age": 26}
}
```

执行逻辑：

- **找不到匹配记录** → 执行插入，返回 `"upsert_action": "inserted"`
- **找到匹配记录** → 执行更新，返回 `"upsert_action": "updated"`

!!! info "幂等写入首选"
    Upsert 是同步外部数据源、实现幂等写入的最佳方式。配合主键点查短路优化，查找过程为 O(1)。

---

## 四、TTL 自动过期

插入时指定 `ttl`（单位：秒），记录将在指定时间后自动过期：

```json
{
  "operation": "insert",
  "table": "sessions",
  "data": {"user": "agent-1", "token": "abc123"},
  "ttl": 1800
}
```

!!! warning "仅写入操作有效"
    `ttl` 仅对 `insert` 操作生效。`update` 操作不会重置已有记录的 TTL。

!!! tip "典型场景"
    - 会话 Token：`ttl: 1800`（30 分钟）
    - 验证码：`ttl: 300`（5 分钟）
    - 临时缓存：`ttl: 60`（1 分钟）

---

## 五、敏感字段（sensitive）

使用 `sensitive` 数组指定需要加密存储的敏感字段：

```json
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "password": "secret123", "email": "zhangsan@example.com"},
  "sensitive": ["password"]
}
```

写入时 `password` 字段会被 SM4-GCM 加密后存储，查询时自动解密返回明文（需要权限）。详见 [SM4-GCM 加密](../storage/sm4-encrypt.md)。

---

## 六、参数与响应

| 参数 | 类型 | 说明 |
|------|------|------|
| `data` | `object`/`array` | 写入数据（对象=单条，数组=批量） |
| `mode` | `string` | `"upsert"` 启用幂等写入模式 |
| `ttl` | `integer` | 自动过期时间（秒） |
| `sensitive` | `array` | 加密存储的字段列表 |

```json
{
  "status": "success",
  "operation": "insert",
  "table": "users",
  "data": [{}],
  "total": 3
}
```

!!! tip "自动索引"
    插入后，如果数据包含向量字段或文本字段，系统自动构建向量索引（HNSW）和全文索引（BM25）。

---

## 相关文档

- [操作总览](overview.md)
- [查询数据（query）](select.md)
- [更新数据（update）](update.md)
- [删除数据（delete）](delete.md)
- [TTL 自动过期](../features/ttl.md)
