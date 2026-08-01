# 图查询（graph）

基于图流索引（Graph Stream Index）的关系数据管理。通过 `graph` 操作的 `action` 参数执行不同的图操作，支持添加边、查询边、度数查询和 Top-N 节点。

!!! info "graph vs 知识图谱"
    `graph` 操作通过不同的 `action` 区分图流操作（`add_edge`）和知识图谱操作（`kg_add`）。详见 [知识图谱](knowledge-graph.md)。

---

## 一、action 速查表

| `action` | 说明 | 关键参数 |
|----------|------|----------|
| `add_edge` | 添加图边 | `data.src`、`data.dst`、`data.weight` |
| `query_edge` | 查询边是否存在 | `data.src`、`data.dst` |
| `degree` | 查询节点度数 | `data.node` |
| `top_nodes` | 查询 Top-N 节点 | `top_k` |
| `stats` | 图统计信息 | — |
| `path` | 路径查询 | `data.from`、`data.to` |

---

## 二、add_edge — 添加边

```json
{
  "operation": "graph",
  "action": "add_edge",
  "table": "social",
  "data": {"src": "张三", "dst": "李四", "weight": 1.5}
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "graph",
  "data": [{"src": "张三", "dst": "李四", "weight": 1.5}],
  "total": 1
}
```

| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|:----:|--------|------|
| `data.src` | `string`/`int` | 是 | — | 源节点 |
| `data.dst` | `string`/`int` | 是 | — | 目标节点 |
| `data.weight` | `number` | 否 | `1.0` | 边权重（不能为负） |

---

## 三、query_edge — 查询边

```json
{"operation": "graph", "action": "query_edge", "table": "social", "data": {"src": "张三", "dst": "李四"}}
```

**响应包含 `estimated_weight` 和 `is_heavy` 字段。** 图流索引使用沙漏（Hourglass）草图区分重边和轻边。

---

## 四、degree — 度数查询

```json
{"operation": "graph", "action": "degree", "table": "social", "data": {"node": "张三"}}
```

**响应：**

```json
{
  "status": "success",
  "data": [{"node": "张三", "out_degree": 15, "in_degree": 8, "total_degree": 23}],
  "total": 1
}
```

---

## 五、top_nodes — Top-N 节点

```json
{"operation": "graph", "action": "top_nodes", "table": "social", "top_k": 10}
```

**响应：**

```json
{
  "status": "success",
  "data": [
    {"node": "张三", "total_degree": 150},
    {"node": "李四", "total_degree": 98}
  ],
  "total": 2
}
```

---

## 六、kg_stats — 统计信息

```json
{"operation": "graph", "action": "kg_stats", "table": "social"}
// 返回：{"data": [{"num_edges": 1250, "num_nodes": 480}], "total": 1}
```

---

## 七、典型用例

### 社交网络

```json
// 建立关注关系
{"operation": "graph", "action": "add_edge", "table": "social", "data": {"src": "alice", "dst": "bob", "weight": 1.0}}

// 查询 alice 的社交度数
{"operation": "graph", "action": "degree", "table": "social", "data": {"node": "alice"}}

// 找出社交达人
{"operation": "graph", "action": "top_nodes", "table": "social", "top_k": 10}
```

### 推荐系统

```json
// 记录用户-商品交互（weight = 交互频率）
{"operation": "graph", "action": "add_edge", "table": "interactions", "data": {"src": "user_1", "dst": "product_A", "weight": 5.0}}

// 查询高频商品
{"operation": "graph", "action": "top_nodes", "table": "interactions", "top_k": 20}
```

!!! warning "表不存在时"
    若图索引尚未创建（表内无边数据），查询操作返回空结果而非错误。

---

## 相关文档

- [操作总览](overview.md)
- [知识图谱（graph）](knowledge-graph.md) — 三元组存储与推理
- [图流索引设计](../features/learned-index.md) — Graph Stream Index 内部实现
