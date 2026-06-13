# 知识图谱（graph）

基于三元组（Subject-Predicate-Object）的知识图谱引擎，通过 `graph` 操作的三元组相关 `action` 执行知识管理。支持模式查询、多跳路径推理、传递闭包和前向规则推理。

!!! info "知识图谱 vs 图流"
    知识图谱使用 `graph` 操作的 `add_triple`、`query_triple`、`path` 等 action，侧重于**知识推理**。[图流操作](graph.md) 使用 `add_edge` 等 action，侧重于**加权关系管理**。

---

## 一、action 速查表

| `action` | 说明 | 关键参数 |
|----------|------|----------|
| `add_triple` | 添加三元组 | `data.subject`、`data.predicate`、`data.object` |
| `query_triple` | 模式查询 | `data.subject` / `data.predicate` / `data.object` |
| `path` | 多跳路径推理 | `data.from`、`data.to`、`data.predicates` |
| `transitive_closure` | 传递闭包 | `data.subject`、`data.predicate`、`data.max_depth` |
| `forward_reason` | 前向规则推理 | `data.rules` |
| `stats` | 统计信息 | — |

---

## 二、add_triple — 添加三元组

```json
{
  "operation": "graph",
  "action": "add_triple",
  "table": "knowledge",
  "data": {"subject": "北京", "predicate": "capital_of", "object": "中国"}
}
```

批量添加：

```json
{
  "operation": "graph",
  "action": "add_triple",
  "table": "knowledge",
  "data": {
    "entries": [
      {"subject": "Rust", "predicate": "invented_in", "object": "2010"},
      {"subject": "Rust", "predicate": "created_by", "object": "Graydon Hoare"}
    ]
  }
}
// 返回：{"data": [{"added": 2}], "total": 2}
```

---

## 三、query_triple — 模式查询

三个字段均可选，留空表示通配：

```json
{"operation": "graph", "action": "query_triple", "table": "knowledge", "data": {"subject": "Rust"}}
```

| 查询模式 | subject | predicate | object | 说明 |
|----------|:-------:|:---------:|:------:|------|
| 查实体属性 | ✅ | — | — | "Rust 的所有属性" |
| 查特定关系 | ✅ | ✅ | — | "Rust 的创作者是谁" |
| 反向查询 | — | ✅ | ✅ | "谁发明了编程语言" |
| 全量扫描 | — | — | — | 返回所有三元组 |

---

## 四、path — 多跳路径查询

沿谓词链进行多跳推理，发现间接关系：

```json
{
  "operation": "graph",
  "action": "path",
  "table": "knowledge",
  "data": {"from": "张三", "to": "项目A", "predicates": "是上级,管理"}
}
// 返回：{"data": [{"path": "是上级->管理", "targets": ["项目A"], "count": 1}]}
```

!!! example "路径推理"
    已知：张三 →(是上级)→ 李四 →(管理)→ 项目A
    查询 `predicates: "是上级,管理"` → 返回 `["项目A"]`

---

## 五、transitive_closure — 传递闭包

递归展开某关系的所有传递节点：

```json
{
  "operation": "graph",
  "action": "transitive_closure",
  "table": "knowledge",
  "data": {"subject": "CEO", "predicate": "管理", "max_depth": 5}
}
// 返回：{"data": [{"predicate": "管理*", "closure": ["VP工程", "总监A", "经理B"], "count": 3}]}
```

!!! tip "组织架构展开"
    传递闭包非常适合展开管理层级：CEO →(管理*)→ 所有下属员工。

---

## 六、forward_reason — 前向推理

基于规则引擎从已有三元组推导新知识：

```json
{
  "operation": "graph",
  "action": "forward_reason",
  "table": "knowledge",
  "data": {
    "rules": [{
      "name": "祖父规则",
      "pattern": {"subject": "?x", "predicate": "是父亲", "object": "?y"},
      "pattern2": {"subject": "?y", "predicate": "是父亲", "object": "?z"},
      "infer": {"subject": "?x", "predicate": "是祖父", "object": "?z"}
    }]
  }
}
// 返回：{"data": [{"derived_triples": 3, "total_triples": 25, "num_rules": 1}]}
```

!!! info "规则变量"
    规则中使用 `?x`、`?y`、`?z` 作为变量占位符，引擎自动匹配并推导新三元组。

---

## 七、stats — 统计信息

```json
{"operation": "graph", "action": "stats", "table": "knowledge"}
// 返回：{"data": [{"num_triples": 1250, "num_entities": 480, "num_predicates": 15, "num_rules": 3}]}
```

---

## 相关文档

- [操作总览](overview.md)
- [图查询（graph）](graph.md) — 加权关系图操作（`action: "add_edge"` 等）
- [AI 记忆（memory）](memory.md) — Agent 记忆系统
