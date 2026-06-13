# DSQP 协议评审与决策记录

> 日期: 2026-06-13
> 参与者: 用户、Trae AI、a1.md 作者 AI、DeepSeek AI
> 目的: 对 DSQP v1.5 协议进行深度评审，确定方向性决策
> 版本: v2（融合三方 AI 反馈后的最终版）

---

## 一、背景

基于多方讨论：
- **a1.md**（另一个 AI 的分析）：完成度评估 + 8 个协议缺陷 + 4 个整改方案
- **DSQP_V05_DESIGN.md**：v0.5 架构设计（filters 多表语义、Entity Graph、计划缓存）
- **本次会话**：MCP 实际测试 + 协议方向性讨论
- **DeepSeek 反馈**：对 v1 评审文档的第三方评审，补充了 warning 字段、Map 独立性、幂等等建议
- **另一个 AI 反馈**：对 v1 评审文档的评审，补充了 watch notification 自定义类型、error_policy 三值、自增 ID 每表独立等建议

本文档是**最终整理版**，供多方评审。

---

## 二、已确定的协议决策（已落地）

### 决策 1: `operation` 字段名（非 `op`）

**结论**: 使用 `operation`，不使用 `op`

**理由**:
- `operation` 语义清晰，无歧义，标准术语
- `op` 是缩写，当别人问"OP 是什么"时容易混淆
- token 节省微乎其微，不值得牺牲语义

**状态**: ✅ 已在代码和文档中统一

**对应 ADR**: ADR-009

---

### 决策 2: page/page_size 为唯一对外分页接口

**结论**: 对外只暴露 `page`/`page_size`，cursor 是内部优化，不暴露给调用方

**理由**:
- 关注点分离：调用方不关心数据库内部用什么游标实现
- 调用方无状态负担：不需要记住上次返回的 cursor
- 不同存储引擎可以用不同的内部分页策略（有的游标快，有的页码快）
- cursor 暴露给外部不可靠：依赖外界传递下次位置不靠谱

**状态**: ✅ 已在 spec 和代码中统一

**对应 ADR**: ADR-010

---

### 决策 3: backup/restore 归属 admin 工具

**结论**: backup/restore 从 transact 模式移到独立的 admin 工具

**理由**:
- 行业惯例：PostgreSQL(pg_dump)、MySQL(mysqldump)、MongoDB(mongodump) 都是独立管理工具
- 职责分离：transact 是数据事务，backup/restore 是系统运维
- 安全隔离：admin 操作需要独立的确认机制

**状态**: ✅ 已在代码和文档中统一

**对应 ADR**: ADR-011

---

## 三、本次讨论确定的协议方向

### 决策 4: pipeline 设计 — 数据结构区分串行/并行

**结论**: 用 JSON 数据结构本身的语义区分执行模式，不加额外字段

```
数组 [...]  → 有序 → 串行执行（顺序执行，前一步结果可传给后一步）
Map   {...} → 无序 → 并行执行（同时执行，完成后按 key 合并结果）
```

**串行示例（数组）**:
```json
{
  "operation": "transact",
  "mode": "pipeline",
  "steps": [
    {"name": "step1", "operation": "insert", "table": "orders", "data": {"user_id": 1}},
    {"name": "step2", "operation": "insert", "table": "logs", "data": {"action": "created"}}
  ]
}
```

**并行示例（Map）**:
```json
{
  "operation": "transact",
  "mode": "pipeline",
  "steps": {
    "查用户": {"operation": "query", "table": "users", "filters": {"id": 1}},
    "查VIP": {"operation": "query", "table": "vip", "filters": {"user_id": 1}}
  }
}
```

**并行结果合并**:
```json
{
  "result": {
    "查用户": {"status": "success", "data": [{"id": 1, "name": "张三"}]},
    "查VIP": {"status": "success", "data": [{"level": "premium"}]}
  }
}
```

**约束（v2 补充）**: Map 内的步骤**应彼此独立**，不存在数据依赖。如果 stepB 需要 stepA 的结果，则必须用数组（串行）。Map 中声明依赖会引入隐含顺序，破坏并行意图。

**理由**:
- JSON 规范定义数组有序、对象无序，用数据结构本身表达语义最自然
- Map 的 key 天然就是步骤名，不需要额外的 name 字段
- AI 能 100% 区分 JSON 数组和对象
- 零额外字段，纯数据结构驱动

**对应 ADR**: ADR-012

---

### 决策 5: pipeline when 条件 — 保持简单，用 JSON 结构化

**结论**: when 条件用 JSON 结构化表达式，不用字符串表达式语言

**否决的方案**（a1.md 提出的字符串模板）:
```
❌ ${查用户.result[0].level} == "premium" && ${查VIP.result_count} > 0
```
否决理由：
- 在 JSON 协议里嵌字符串表达式 = 变相的 SQL 注入风险
- 需要自定义解析器、处理转义、处理空值
- 违反 DSQP v0.5 核心原则："DSQP 只传操作，一切用 JSON 结构化表达"

**采用的方案**:
```json
"when": {
  "and": [
    {"step": "查用户", "field": "status", "equals": "success"},
    {"step": "查用户", "field": "result_count", "greaterThan": 0}
  ]
}
```

**支持的运算符（有限集合）**:
- 比较: `equals`, `notEquals`, `greaterThan`, `greaterThanOrEqual`, `lessThan`, `lessThanOrEqual`
- 逻辑: `and`, `or`, `not`
- 存在性: `exists`, `isEmpty`

**复杂业务逻辑不是 DSQP 的职责**:
```
DSQP 做的：
  ✅ 数据 CRUD、简单批量操作、事务、图查询、记忆、订阅
  ✅ 简单条件判断（前一步成功/失败、有结果/无结果）

传统服务做的：
  ✅ 复杂业务逻辑（审批流、状态机、规则引擎）
  ✅ 条件分支（if-else 多层嵌套）
  ✅ 调用外部 API、第三方服务编排
```

**对应 ADR**: ADR-013

---

### 决策 6: watch push — notification + SSE 双方案共存

**结论**: watch 必须支持 push 模式（数据库有变动要主动推送）

**否决的方案**（"只做 poll"）:
- 数据库变动后用户需要及时感知，poll 有延迟
- push 是真实需求，不能因为实现复杂就砍掉

**采用的方案（v2 修正：双方案共存，非互斥）**:

```
方案A（stdio 模式）：MCP notifications
  自定义 notification 类型: "notifications/dsqp/watch"
  params: {
    "subscription_id": 42,
    "table": "orders",
    "events": [
      {"event_type": "insert", "id": 101, "data": {...}}
    ]
  }
  优点：完全在 MCP 协议内，stdio 和 HTTP 都能用
  风险：不是所有 MCP client 都监听自定义 notification

方案B（HTTP 模式）：SSE
  GET /dsqp/events/{id} → 返回 text/event-stream
  优点：标准 HTTP 协议，通用
  缺点：stdio 模式不可用

降级策略（简单，非三段式）:
  client 不支持 notification → 自动降级为 poll
  不做 capabilities 声明 → SSE 端点 → poll 的三段式探测
```

**否决 a1.md 的三段式降级方案**:
- 过度设计：capabilities 声明 → HTTP SSE → stdio 自动降级 poll
- 方案 A 和方案 B 不矛盾，可以同时支持，按传输模式自动选择

**对应 ADR**: ADR-014

---

### 决策 7: 类型安全 — 不做自动转换

**结论**: 类型不匹配时返回 `INVALID_TYPE` 错误 + 建议值，不静默转换

**理由**:
- AI 生成 JSON 时经常出错：`{"age": "18"}`（字符串而非数字）
- 静默转换 `"18"` → `18` 会掩盖真实 bug
- 数据类型不一致比报错严重得多：有的行 age 存整数，有的存字符串
- `"false"` → false 碰巧对，但 `"no"` → ??? 无法转换，静默失败更危险

**与 a1.md 的分歧**:
- a1.md 认为"类型自动转换可降低优先级"
- **我们的判断：这是 P0 安全问题，不是可选优化**
- DeepSeek 和另一个 AI 均强烈支持此判断

**对应 ADR**: ADR-015

---

### 决策 8: actuate — 保留但标记可选实现

**结论**: actuate 保留在 DSQP 9 个操作中，但在协议层面标记为可选

**理由**:
- DSQP 定位是"AI 与数据系统交互的统一协议"，actuate（设备/服务/通知）是这个定位的一部分
- 但一个纯数据存储的 MCP server 可以不实现 actuate
- 在 `capabilities` 中声明 `"actuate": false` 即可
- 版本协商时也应体现：`GET /capabilities` 返回 `{"actuate": false}`

**与 a1.md 的关系**:
- a1.md 初始判断"actuate 是协议膨胀" → 后来自我撤回 → 我们同意撤回
- 但我们补充：actuate 应标记为可选实现，不强绑定

**对应 ADR**: ADR-016

---

### 决策 9: pipeline error_policy — 三值枚举（v2 新增）

**结论**: error_policy 定义三个值

```
"fail_fast"  → 遇到第一个错误立即停止，已执行的步骤不回滚
"continue"   → 遇到错误跳过，继续执行后续步骤
"abort"      → 遇到错误全部回滚（只有 saga 模式才支持）
```

**retry 不是 policy**:
- retry 是执行层面的策略（重试几次、间隔多少），不是策略枚举
- 如果需要重试，应该在步骤级别定义：`{"retry": 3, "retry_delay_ms": 1000}`

**对应 ADR**: ADR-017

---

### 决策 10: warning 字段 — 非阻塞警告（v2 新增）

**结论**: 响应中增加可选的 `warnings` 字段

```json
{
  "status": "success",
  "data": [...],
  "warnings": [
    {
      "code": "AMBIGUOUS_FIELD",
      "message": "字段 'name' 在 users 和 teachers 表中都存在，已全部返回",
      "fields": ["users.name", "teachers.name"]
    }
  ]
}
```

**解决的问题**:
- Entity Graph 零报错策略的歧义问题（返回数据 + warning 告知有歧义）
- 类型不匹配但不严重的情况（转换了但告知 AI）
- 结果截断（返回了但告知被截断了）

**特点**:
- warning 是非阻塞的（不影响 `status: success`）
- AI 可以读到 warning 并决定是否调整请求

**对应 ADR**: ADR-018

---

### 决策 11: 事务四维正交模型（v2 新增）

**结论**: transact 的四个维度完全正交，互不干扰

```
数组 vs Map      → 有序 vs 无序      （执行顺序维度）
when 条件        → 做 vs 不做         （条件执行维度）
error_policy     → 出错后怎么办       （错误处理维度）
saga 补偿        → 回滚 vs 不回滚     （事务保证维度）
```

**组合示例**:
- pipeline 步骤可以是 Map（并行）+ 带 when（条件）+ fail_fast（出错就停）
- saga 可以是数组（串行）+ 带 compensation（补偿）+ abort（出错回滚）

**saga 与 pipeline 的关系（v2 确定）**:
- saga 和 pipeline 是两种独立的事务模式，不是包含关系
- saga = 补偿回滚（每步有对应的 undo 操作，失败时逆序执行补偿）
- pipeline = 条件编排（步骤间有数据依赖和条件分支，失败时按 error_policy 处理）
- 适用于不同场景：saga 适合跨服务/跨系统的最终一致性，pipeline 适合单系统内的多步骤操作
- 未来可以考虑组合（pipeline + 每步带 compensation），但当前分开实现

**对应 ADR**: ADR-019

---

## 四、对 a1.md 的深度分析与反驳

### a1.md 的价值
- 精读规范 2399 行，分析有深度
- 自我修正能力好（撤回了 2 条判断）
- 提出了可落地的具体方案

### 反驳点

#### 反驳 1: 完成度偏高
- a1.md 评估核心 CRUD 80%
- **实际约 60-65%**：带过滤查询刚 panic 修复、无 JOIN、无外键、自增 ID 全局共享
- 规范层面的差距分析本身也有价值（告诉你规范承诺了什么），但必须结合实际代码评估

#### 反驳 2: watch 三段式降级过度设计
- a1.md 设计了 capabilities 声明 → HTTP SSE → stdio 降级 poll 的三段方案
- **MCP notification + SSE 双方案就够了**，按传输模式自动选择，不做三段式探测

#### 反驳 3: 类型转换不应降级
- a1.md 认为"类型自动转换可降低优先级"
- **这是数据安全的根本问题，是 P0**（三方 AI 一致同意）

#### 反驳 4: pipeline 字符串表达式违反 DSQP 原则
- a1.md 设计了 `${查用户.result[0].level} == "premium"` 的字符串模板
- **DSQP v0.5 核心原则是用 JSON 替代 SQL**，pipeline 条件判断又回到字符串解析 = 倒退

#### 反驳 5: cursor 失效问题已不存在
- a1.md 讨论 cursor 失效机制过于复杂
- **我们已经决定 page/page_size 为唯一对外接口，cursor 是内部优化不暴露**，这个问题对外部用户不存在

#### 反驳 6: 认证授权分析脱离架构
- a1.md 初始认为"缺少认证授权模型是严重缺陷" → 后来撤回
- **我们的补充**：虽然 DSQP 层不需要 RBAC，但应加 `agent_id` 做审计溯源

#### 反驳 7: 分析脱离实际代码
- a1.md 通篇分析规范文档，没有看 PKS-DB 实际实现
- 完成度评估基于规范定义的功能数量，而非实际能跑的功能
- 实际测试立刻暴露的问题（panic、自增 ID、中文编码）a1.md 完全没提到

---

## 五、a1.md 中合理的部分（保留）

| a1.md 的判断 | 结论 | 备注 |
|:---|:---|:---|
| oneOf MCP 兼容性存疑 | ✅ 合理 | 扁平 inputSchema + 详细 description 更实用 |
| Entity Graph 零报错策略需加 warning | ✅ 合理 | 已纳入决策 10（warning 字段） |
| pipeline 模板引擎需要规范 | ✅ 合理 | 已纳入决策 5（用 JSON 结构化解决） |
| actuate 白名单需要落地 | ✅ 合理 | 纯实现层面补齐 |
| 敏感字段自动掩码 | ✅ 合理 | executor 读取 schema.sensitive 生效 |

---

## 六、两个第三方 AI 的反馈精华（v2 吸收）

### 来自 AI-1 的精华

| 反馈 | 采纳状态 | 处理方式 |
|:---|:---|:---|
| watch notification 应自定义类型 `notifications/dsqp/watch` | ✅ 采纳 | 纳入决策 6 |
| notification + SSE 不矛盾，可同时支持 | ✅ 采纳 | 纳入决策 6 |
| error_policy 三值：fail_fast/continue/abort | ✅ 采纳 | 纳入决策 9 |
| retry 是步骤级策略不是 policy | ✅ 采纳 | 纳入决策 9 |
| warning 字段建议 | ✅ 采纳 | 纳入决策 10 |
| 自增 ID 每表独立 | ✅ 采纳 | 纳入开放问题 1（已确定方向） |
| saga vs pipeline 是两种独立事务模式 | ✅ 采纳 | 纳入决策 11 |

### 来自 DeepSeek 的精华

| 反馈 | 采纳状态 | 处理方式 |
|:---|:---|:---|
| Map 内步骤应明确声明彼此独立 | ✅ 采纳 | 纳入决策 4 约束条款 |
| 幂等性（idempotency_key）需要讨论 | ✅ 采纳 | 纳入开放问题 7 |
| 批处理限制需要明确 | ✅ 采纳 | 纳入开放问题 8 |
| 版本协商机制需要明确 | ✅ 采纳 | 纳入开放问题 9 |
| cursor 失效问题已不存在 | ✅ 确认 | 与我们的判断一致 |
| 分析脱离实际代码的提醒 | ✅ 采纳 | 纳入反驳 7 |

### 抛弃的糟糠

| 反馈 | 摒弃原因 |
|:---|:---|
| "规范层面差距分析也有价值" | 虽然对，但容易误导完成度评估，不如直接对照实际代码 |
| error_policy 包含 retry | retry 是步骤级策略，混入 policy 语义混乱 |
| saga 统一抽象为"带补偿的 pipeline" | 过度抽象，当前分开实现更清晰 |

---

## 七、待讨论的开放问题

| # | 问题 | 状态 | 备注 |
|:---|:---|:---|:---|
| 1 | 自增 ID 全局共享 vs 每表独立 | **倾向每表独立** | address 表 id 从 4 开始应该是 1；每表 meta 存 next_id 计数器 |
| 2 | DSQP 内部是否对齐 `>`/`>=` 替代 `$gt`/`$gte` | 进行中 | 另一个 AI 在处理，PKS-DB 要成为 DSQP 原生数据库 |
| 3 | 外键约束支持 | 增强功能 | 开发阶段定义关系，AI 推断关联是锦上添花，运行时强制检查可选 |
| 4 | MCP inputSchema 用扁平结构还是 oneOf | **倾向扁平** | 确保所有 MCP 客户端兼容；description 中详细说明参数格式 |
| 5 | pipeline error_policy 的具体值 | ✅ **已确定** | fail_fast / continue / abort（决策 9） |
| 6 | saga 与 pipeline 的关系 | ✅ **已确定** | 正交关系，非包含（决策 11） |
| 7 | 幂等性 idempotency_key | 待讨论 | v1.5 规范中有定义但评审未深入，需确认去重策略和缓存层 |
| 8 | 批处理限制 | 待讨论 | 单次 transact 最多多少步？insert 最多多少行？ |
| 9 | 版本协商机制 | 待讨论 | DSQP 协议本身如何支持版本升级？是否在请求头中带 DSQP-Version？ |

---

## 八、核心设计原则总结

1. **DSQP 只传操作，不传关系** — 关系由 Entity Graph 注册，引擎自动推导 JOIN
2. **一切用 JSON 结构化表达** — 不嵌字符串表达式，不用模板引擎
3. **page/page_size 唯一对外分页** — cursor 是内部优化，不暴露
4. **数据结构驱动语义** — 数组=串行，Map=并行，不需要额外字段
5. **类型安全优先** — 不做隐式转换，类型不匹配直接报错
6. **复杂逻辑不进 DSQP** — 审批流、状态机、规则引擎交给传统服务
7. **安全是 P0** — 类型校验、白名单、确认机制是基石
8. **能力声明** — 可选操作（如 actuate）通过 capabilities 声明，不强绑定
9. **四维正交** — 执行顺序、条件执行、错误处理、事务保证四个维度独立设计
10. **非阻塞警告** — warning 字段让 AI 感知问题但不打断流程
