# AI 记忆（memory）

AI Agent 原生记忆管理系统，支持短期/长期记忆存储、语义检索和自动过期。通过 `memory` 操作的 `action` 参数区分三种行为。

!!! info "设计理念"
    记忆系统参考 **MemGPT**（Packer et al., ICLR 2024），将 LLM 的上下文窗口与持久化记忆解耦。

---

## 一、remember — 存入记忆

```json
{"operation": "memory", "action": "remember", "key": "lang", "value": "中文", "scope": "session"}
```

存储带 TTL 的短期记忆：

```json
{"operation": "memory", "action": "remember", "key": "temp_task", "value": "处理订单 #1024", "scope": "session", "ttl": 3600}
```

存储长期记忆（不设 TTL）：

```json
{"operation": "memory", "action": "remember", "key": "user_role", "value": "全栈工程师", "scope": "user"}
```

| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|:----:|--------|------|
| `action` | `string` | 是 | — | 固定为 `"remember"` |
| `key` | `string` | 是 | — | 记忆键名 |
| `value` | `string` | 是 | — | 记忆内容 |
| `scope` | `string` | 否 | `"session"` | 作用域：`session` / `agent` / `user` |
| `ttl` | `integer` | 否 | — | 过期时间（秒），设置后为**短期记忆** |

!!! info "短期 vs 长期"
    - 设置 `ttl` → **短期记忆**，到期自动清除
    - 不设置 `ttl` → **长期记忆**，自动建立 BM25 索引，可被 `recall` 检索

---

## 二、recall — 检索记忆

```json
{"operation": "memory", "action": "recall", "query_text": "语言偏好"}
```

按作用域过滤检索：

```json
{"operation": "memory", "action": "recall", "query_text": "用户角色", "scope": "user", "top_k": 5}
```

**响应：**

```json
{
  "status": "success",
  "operation": "memory",
  "data": [
    {"key": "user_role", "value": "全栈工程师", "scope": "user", "_score": 6.2},
    {"key": "lang", "value": "中文", "scope": "session", "_score": 4.1}
  ],
  "total": 2
}
```

| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|:----:|--------|------|
| `query_text` | `string` | 否 | `""` | 语义搜索查询 |
| `scope` | `string` | 否 | — | 按作用域过滤 |
| `top_k` | `integer` | 否 | `10` | 返回数量 |

!!! tip "检索逻辑"
    `recall` 内部使用 BM25 全文检索 + 重要性加权排序。

---

## 三、forget — 遗忘记忆

```json
{"operation": "memory", "action": "forget", "key": "lang"}
```

**响应：**

```json
{
  "status": "success",
  "operation": "memory",
  "data": [{"key": "lang", "forgotten": true}],
  "total": 1
}
```

!!! warning "按 key 删除"
    `forget` 需要提供 `key` 字段。删除时会同步清理 BM25 文本索引和向量索引。

---

## 四、记忆作用域

| 作用域 | 说明 | 生命周期 |
|--------|------|---------|
| `session` | 当前会话（默认） | 会话结束即清除 |
| `agent` | 当前 Agent 全局 | 跨会话持久 |
| `user` | 当前用户 | 跨 Agent 共享 |

---

## 五、典型用例

```json
// 每轮对话后记住关键信息
{"operation": "memory", "action": "remember", "key": "user_name", "value": "张三", "scope": "user"}

// 新对话开始时回忆用户信息
{"operation": "memory", "action": "recall", "query_text": "用户叫什么名字", "scope": "user"}

// 清除过时的临时记忆
{"operation": "memory", "action": "forget", "key": "temp_task"}
```

---

## 相关文档

- [操作总览](overview.md)
- [全文检索](text-search.md) — recall 内部使用 BM25 检索
- [Agent Memory 功能](../features/agent-memory.md) — 记忆系统架构设计
- [TTL 自动过期](../features/ttl.md) — 短期记忆的过期机制
