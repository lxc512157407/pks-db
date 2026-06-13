# 实时订阅（watch）

监听数据变更事件流，支持 AI Agent 实时感知数据变化。通过 `watch` 操作的 `action` 参数管理订阅生命周期。

!!! info "事件驱动架构"
    ```
    数据写入/修改/删除 ──→ 事件生成 ──→ watch 订阅 ──→ Agent 接收通知 ──→ actuate 触发响应
    ```

---

## 一、action 速查表

| `action` | 说明 | 关键参数 |
|----------|------|----------|
| `start` | 注册观察者 | `table`、`filters` |
| `poll` | 拉取增量事件 | `subscription_id`、`since` |
| `push` | 拉取推送事件 | `subscription_id` |
| `stop` | 取消订阅 | `subscription_id` |

---

## 二、start — 注册订阅

```json
{
  "operation": "watch",
  "action": "start",
  "table": "orders",
  "filters": {"status": "pending"}
}
// 返回：{"data": [{"subscription_id": 42, "push_mode": "notification"}]}
```

| 参数 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `table` | `string` | 是 | 要监听的表 |
| `filters` | `object` | 否 | 过滤条件（数学运算符），只接收匹配的事件 |

!!! info "传输模式"
    - **stdio（MCP）**：通过 MCP notification 推送事件
    - **HTTP（SSE）**：通过 Server-Sent Events 推送

---

## 三、poll — 拉取增量事件

使用 `since` 游标拉取自上次以来的变更事件：

```json
{
  "operation": "watch",
  "action": "poll",
  "subscription_id": 42,
  "since": 1718294400
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "watch",
  "data": [
    {"event_type": "insert", "table": "orders", "id": 101, "timestamp": 1718300000, "data": {"amount": 99.9}}
  ],
  "total": 1,
  "latest_id": 101
}
```

!!! tip "since 游标机制"
    `since` 是事件序列号。首次传 `0` 获取所有事件，后续传上次返回的 `latest_id` 实现增量拉取。

---

## 四、push — 拉取推送事件

拉取通过 MCP/SSE 推送模式积累的事件：

```json
{"operation": "watch", "action": "push", "subscription_id": 42}
// 返回：{"events_pushed": 3, "pending_before": 3}
```

---

## 五、stop — 取消订阅

```json
{"operation": "watch", "action": "stop", "subscription_id": 42}
// 返回：{"data": [{"subscription_id": 42, "cancelled": true}]}
```

---

## 六、事件格式

```json
{
  "event_type": "insert",
  "table": "orders",
  "id": 101,
  "timestamp": 1718300000,
  "data": {"order_id": 101, "user_id": 1, "amount": 99.9}
}
```

| `event_type` | 说明 |
|-------------|------|
| `insert` | 新数据写入 |
| `update` | 数据被修改 |
| `delete` | 数据被删除 |

---

## 七、actuate — 触发响应动作

AI Agent 感知到数据变化后，可通过 `actuate` 操作执行响应（DSQP v1.5 第 9 个操作）：

```json
{
  "operation": "actuate",
  "data": {
    "action_type": "notify",
    "target": "slack",
    "payload": {"channel": "#orders", "message": "新订单已创建"}
  }
}
```

| `action_type` | 说明 | 示例 `target` |
|-------------|------|-------------|
| `webhook` | 调用外部 HTTP 接口 | URL 地址 |
| `trigger` | 触发内部触发器 | 触发器名称 |
| `notify` | 发送通知 | `email` / `sms` / `push` / `slack` |
| `script` | 执行脚本 | 脚本名称 |

!!! warning "安全限制"
    - `actuate` 是**危险操作**，需要二次确认（`confirm: "yes"`）
    - Webhook 禁止访问内网地址（SSRF 防护）
    - 通知渠道必须在白名单中

---

## 八、典型用例

```json
// 1. 注册订阅
{"operation": "watch", "action": "start", "table": "orders", "filters": {"status": "pending"}}

// 2. 轮询事件
{"operation": "watch", "action": "poll", "subscription_id": 42, "since": 0}

// 3. 处理事件后触发响应
{"operation": "actuate", "data": {"action_type": "notify", "target": "slack", "payload": {"message": "处理订单 #101"}}}

// 4. 不再需要时取消订阅
{"operation": "watch", "action": "stop", "subscription_id": 42}
```

!!! tip "watch 生命周期"
    `start` 创建订阅通道 → `poll` / `push` 拉取事件 → `stop` 关闭通道。

---

## 相关文档

- [操作总览](overview.md)
- [AI 记忆（memory）](memory.md) — Agent 记忆管理
- [插入数据（insert）](insert.md) — 触发事件的数据写入
