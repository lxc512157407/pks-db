# DSQP v1.5 对齐改动方案

> 基于规范 `F:\datachain\pks-dsqp\spec\dsqp-v1.5.md` 与当前代码的逐项对比。
> 每个改动点标注：**文件路径**、**当前状态**、**目标状态**、**具体改法**。
> 按优先级 P0→P1→P2 排列，每项可独立完成。

---

## P0：阻断性改动（MCP 对接必须修复）

### 1. MCP inputSchema `required` 字段名 bug

| 项目 | 内容 |
|------|------|
| **文件** | `src/mcp/server/registry.rs` L80 |
| **当前** | `"required": ["op"]` — MCP 客户端校验时查找 `op` 字段，但实际字段名是 `operation`，导致校验形同虚设 |
| **目标** | `"required": ["operation"]` |
| **改法** | 已修复（本会话已完成） |
| **状态** | ✅ 已完成 |

### 2. MCP description 补充各操作参数说明

| 项目 | 内容 |
|------|------|
| **文件** | `src/mcp/server/registry.rs` L13 |
| **当前** | description 只列了 9 个操作的简介，没写各操作需要哪些参数 |
| **目标** | description 中每个操作列出必填/可选参数名，filters 运算符列表，select 格式说明 |
| **改法** | 已修复（本会话已完成） |
| **状态** | ✅ 已完成 |

### 3. error_policy 枚举修正

| 项目 | 内容 |
|------|------|
| **文件** | `src/mcp/server/registry.rs` L75 + `src/storage/pipeline.rs` L93-101 |
| **当前** | registry 写 `["fail_fast", "continue", "retry"]`，pipeline.rs 只有 `FailFast`/`Continue` 两个值（没有 Retry） |
| **目标** | 规范定义 `fail_fast` / `continue` / `abort`（abort=回滚已执行步骤，仅 saga 支持） |
| **改法** | ① registry enum 改为 `["fail_fast", "continue", "abort"]`（已修复）<br>② pipeline.rs ErrorPolicy 枚举新增 `Abort` 变体 |
| **状态** | ⬜ registry 已修复，pipeline.rs 待改 |

### 4. DsqpResponse 结构体对齐规范响应格式

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/response.rs` L98-136 |
| **当前** | 只有 `data`/`total`/`operation`/`table`/`error`/`error_code` 6 个字段 |
| **目标** | 新增以下字段（全部 `skip_serializing_if = "Option::is_none"`）：<br>```rust<br>pub status: String,           // "success" | "error"（必填）<br>pub warnings: Vec<Warning>,   // 非阻塞警告<br>pub retryable: Option<bool>, // 错误时标记是否可重试<br>pub suggestion: Option<Suggestion>, // 修正建议<br>pub page: Option<u64>,       // 当前页码<br>pub page_size: Option<u64>,  // 每页条数<br>```<br>新增结构体：<br>```rust<br>pub struct Warning {<br>    pub code: String,    // AMBIGUOUS_FIELD / RESULT_TRUNCATED / TYPE_APPROXIMATE / PERFORMANCE_HINT<br>    pub message: String,<br>    #[serde(skip_serializing_if = "Option::is_none")]<br>    pub fields: Option<Vec<String>>,<br>}<br><br>pub struct Suggestion {<br>    pub message: String,<br>    #[serde(skip_serializing_if = "Option::is_none")]<br>    pub corrected_query: Option<Value>,<br>}<br>``` |
| **改法** | ① 新增 Warning 和 Suggestion 结构体<br>② DsqpResponse 增加 6 个新字段<br>③ `ok()` 方法设 `status: "success"`<br>④ `err()` 方法设 `status: "error"` + `retryable` 字段<br>⑤ 新增 `ok_with_warnings()` 便捷方法<br>⑥ `DsqpError` 增加 `retryable: bool` 和 `suggestion: Option<Suggestion>` 字段 |
| **状态** | ⬜ 待改 |

### 5. DsqpErrorCode 枚举对齐规范错误码

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/response.rs` L37-57 |
| **当前** | 17 个 PascalCase 错误码 |
| **目标** | 规范定义 20 个 SCREAMING_SNAKE_CASE 错误码（见下表） |
| **改法** | ① 枚举改用 `#[serde(rename_all = "SCREAMING_SNAKE_CASE")]`<br>② 重命名现有变体（如 `TableNotFound` → `TableNotFound`，serde 输出 `TABLE_NOT_FOUND`）<br>③ 新增缺失变体 |

**错误码对照表**：

| 规范错误码 | 当前 PascalCase 变体 | 操作 |
|------------|---------------------|------|
| `TABLE_NOT_FOUND` | `TableNotFound` | 重命名序列化 |
| `FIELD_NOT_FOUND` | `FieldNotFound` | 重命名序列化 |
| `OPERATION_NOT_SUPPORTED` | `InvalidOperation` | 重命名 + 语义调整 |
| `INVALID_FILTER` | `InvalidFilter` | 重命名序列化 |
| `INVALID_TYPE` | `TypeMismatch` | 重命名序列化 |
| `MISSING_REQUIRED` | `ValidationFailed` | 重命名序列化 |
| `DUPLICATE_KEY` | `UniqueViolation` | 重命名序列化 |
| `NOT_FOUND` | 无 | **新增** |
| `INVALID_REQUEST` | `InvalidRequest` | 重命名序列化 |
| `CAPACITY_EXCEEDED` | `CapacityExceeded` | 重命名序列化 |
| `FOREIGN_KEY_VIOLATION` | `ForeignKeyViolation` | 重命名序列化 |
| `TRANSACTION_NOT_FOUND` | `TransactionNotFound` | 重命名序列化 |
| `TRANSACTION_CONFLICT` | `TransactionConflict` | 重命名序列化 |
| `TRANSACTION_TIMEOUT` | `TransactionTimeout` | 重命名序列化 |
| `ACTION_NOT_ALLOWED` | `PermissionDenied` | 重命名 + 语义调整 |
| `SSRF_BLOCKED` | 无 | **新增** |
| `CONFIRM_REQUIRED` | 无 | **新增** |
| `BATCH_LIMIT_EXCEEDED` | 无 | **新增** |
| `VECTOR_DIM_LIMIT` | 无 | **新增** |
| `RESULT_TRUNCATED` | 无 | **新增** |
| `ENGINE_ERROR` | `StorageError` | 重命名序列化 |
| `TIMEOUT` | 无 | **新增** |
| `SERVICE_UNAVAILABLE` | 无 | **新增** |
| `CACHE_STALE` | 无 | **新增** |
| `RATE_LIMITED` | 无 | **新增** |
| `INTERNAL_ERROR` | `InternalError` | 重命名序列化 |
| `NOT_NULL_VIOLATION` | `NotNullViolation` | 重命名序列化 |

| **状态** | ⬜ 待改 |

### 6. DsqpRequest 新增协议字段

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/request.rs` L9-124 |
| **当前** | 缺少 `dry_run`/`explain`/`trace_id`/`idempotency_key`/`confirm`/`scope` |
| **目标** | 新增 6 个字段（全部 `Option` + `#[serde(default)]`）：<br>```rust<br>#[serde(default)]<br>pub dry_run: Option<bool>,           // 仅校验不执行<br>#[serde(default)]<br>pub explain: Option<bool>,          // 返回执行计划不执行<br>#[serde(default)]<br>pub trace_id: Option<String>,       // 链路追踪 ID<br>#[serde(default)]<br>pub idempotency_key: Option<String>,// 幂等键<br>#[serde(default)]<br>pub confirm: Option<String>,        // 敏感操作确认令牌<br>#[serde(default)]<br>pub scope: Option<String>,          // memory 作用域 session/agent/user<br>``` |
| **改法** | ① request.rs 新增 6 个字段<br>② Default impl 中全部设为 None<br>③ executor 入口检查 dry_run（true 时只做格式校验返回 valid/errors/warnings）<br>④ executor 入口检查 explain（true 时返回执行计划估算） |
| **状态** | ⬜ 待改 |

### 7. Pipeline `when` 从字符串表达式改为 JSON 结构化条件

| 项目 | 内容 |
|------|------|
| **文件** | `src/storage/pipeline.rs` L56-58（PipelineStep.when 类型）+ L158-185（evaluate_condition） |
| **当前** | `when: Option<String>`，evaluate_condition 解析 `${var} == value` 字符串表达式 |
| **目标** | `when: Option<WhenCondition>`，JSON 结构化条件 |

**WhenCondition 枚举定义**：
```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WhenCondition {
    /// AND 组合
    And { and: Vec<WhenCondition> },
    /// OR 组合
    Or { or: Vec<WhenCondition> },
    /// NOT 取反
    Not { not: Box<WhenCondition> },
    /// 叶子条件
    Leaf(WhenLeaf),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhenLeaf {
    pub step: String,       // 引用的步骤名
    pub field: String,      // 字段路径: "status" / "result_count" / "result[0].level"
    pub operator: WhenOp,   // 运算符
    pub value: Value,       // 比较值
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WhenOp {
    #[serde(rename = "equals")]
    Equals,
    #[serde(rename = "notEquals")]
    NotEquals,
    #[serde(rename = "greaterThan")]
    GreaterThan,
    #[serde(rename = "greaterThanOrEqual")]
    GreaterThanOrEqual,
    #[serde(rename = "lessThan")]
    LessThan,
    #[serde(rename = "lessThanOrEqual")]
    LessThanOrEqual,
    #[serde(rename = "contains")]
    Contains,
    #[serde(rename = "exists")]
    Exists,
    #[serde(rename = "isEmpty")]
    IsEmpty,
}
```

**规范示例对应**：
```json
// 规范写法:
"when": {
  "and": [
    {"step": "查用户", "field": "status", "operator": "equals", "value": "success"},
    {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
  ]
}
```

**evaluate_condition 改法**：
```rust
pub fn evaluate_condition(condition: &WhenCondition, context: &HashMap<String, Value>) -> bool {
    match condition {
        WhenCondition::And { and } => and.iter().all(|c| Self::evaluate_condition(c, context)),
        WhenCondition::Or { or } => or.iter().any(|c| Self::evaluate_condition(c, context)),
        WhenCondition::Not { not } => !Self::evaluate_condition(not, context),
        WhenCondition::Leaf(leaf) => Self::eval_leaf(leaf, context),
    }
}
```

| **注意** | 旧的字符串 when 需要保持向后兼容：serde untagged 可以自动区分（字符串→旧模式，对象→新模式），evaluate_condition 先检查是 JSON 结构还是遗留字符串 |
| **状态** | ⬜ 待改 |

### 8. Pipeline steps 支持 Map 并行执行

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/request.rs` L63（pipeline_steps 类型）+ `src/executor/pipeline/pipeline_ops.rs` |
| **当前** | `pipeline_steps: Vec<PipelineStep>` — 只支持数组串行 |
| **目标** | 支持 `Vec<PipelineStep>`（串行）和 `HashMap<String, PipelineStep>`（并行） |

**改法**：
```rust
// request.rs 新增字段（保留 pipeline_steps 兼容）
#[serde(default)]
pub pipeline_steps_parallel: Option<HashMap<String, PipelineStep>>,
```

**pipeline_ops.rs 执行逻辑**：
```rust
// 先检查 pipeline_steps_parallel 是否有值
// 有值 → 并行执行（用 rayon 或 std::thread，Map key 为步骤名）
// 无值 → 串行执行 pipeline_steps（现有逻辑不变）
```

| **状态** | ⬜ 待改 |

---

## P1：语义对齐改动

### 9. 补 `$contains` 过滤运算符

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/filter.rs` L11-37（FilterOp 枚举）+ L88-208（parse_filter）+ `src/executor/compound/helpers.rs` L77-107（value_matches_filter_op） |
| **当前** | 有 `$like`/`$regex`/`$in` 等，但没有 `$contains` |
| **目标** | 新增 `$contains` 运算符：字符串包含匹配（不转正则，纯 substring） |

**改法**：
```rust
// filter.rs — FilterOp 新增变体
Contains(String),

// filter.rs — parse_filter 新增分支
} else if let Some(op) = map.get("$contains") {
    FilterOp::Contains(op.as_str().unwrap_or("").to_string())
}

// helpers.rs — value_matches_filter_op 新增分支
FilterOp::Contains(substr) => {
    val.as_str().map_or(false, |s| s.contains(substr.as_str()))
}
```

| **状态** | ⬜ 待改 |

### 10. 激活 `distinct` 字段

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/request.rs` L31（字段已存在）+ `src/executor/select/` 相关文件 |
| **当前** | `distinct: bool` 字段在 request 中存在，但 executor 从不读取它 |
| **目标** | executor 在返回结果前去重（按 select 字段的值去重） |

**改法**：
```rust
// 在 select executor 返回结果前增加:
if request.distinct {
    let mut seen = HashSet::new();
    data.retain(|row| {
        let key = row.iter()
            .map(|(k, v)| format!("{}:{}", k, v))
            .collect::<Vec<_>>()
            .join(",");
        seen.insert(key)
    });
}
```

| **状态** | ⬜ 待改 |

### 11. watch push 模式双通道支持

| 项目 | 内容 |
|------|------|
| **文件** | `src/mcp/server/tools.rs`（watch action 路由）+ `src/mcp/http.rs`（SSE 路由） |
| **当前** | watch 只有 start/poll 两个 action |
| **目标** | 新增 push/stop action；push 在 stdio 模式用 MCP notification，HTTP 模式用 SSE |

**改法**：
- watch start 时检查 mode 参数，返回 `push_mode: "notification"` 或 `"sse"`
- stop 根据 subscription_id 取消订阅
- http.rs 新增路由 `GET /dsqp/events/{id}` → `text/event-stream`
- tools.rs push action 在 stdio 模式发送 MCP notification

| **复杂度** | 中（涉及 SSE 长连接 + notification 推送） |
| **状态** | ⬜ 待改 |

### 12. MCP capabilities 声明

| 项目 | 内容 |
|------|------|
| **文件** | `src/mcp/server/tools.rs` 或 `src/mcp/http.rs`（initialize 响应） |
| **当前** | capabilities 未声明 DSQP 特性 |
| **目标** | initialize 响应中声明： |

```json
{
  "capabilities": {
    "dsqp_version": "1.5",
    "dsqp_features": [
      "dry_run", "explain", "warnings", "type_safety",
      "watch_poll", "watch_notification_push", "watch_sse_push",
      "pipeline_serial", "pipeline_parallel",
      "saga", "memory_scoped"
    ]
  }
}
```

| **状态** | ⬜ 待改 |

---

## P2：增强性改动

### 13. dry_run 预校验实现

| 项目 | 内容 |
|------|------|
| **文件** | `src/executor/dispatch.rs`（入口路由） |
| **当前** | 无 dry_run 处理 |
| **目标** | `dry_run: true` 时校验表名/字段名/过滤条件格式/数据类型，返回 `{valid, errors, warnings}` 不执行 |
| **状态** | ⬜ 待改 |

### 14. explain 执行计划预览

| 项目 | 内容 |
|------|------|
| **文件** | `src/executor/dispatch.rs`（入口路由） |
| **当前** | 无 explain 处理 |
| **目标** | `explain: true` 时返回引擎选择、估算行数、索引使用情况，不执行 |
| **状态** | ⬜ 待改 |

### 15. trace_id 链路追踪

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/request.rs`（字段已有）+ executor 各处日志 |
| **当前** | 无 trace_id |
| **目标** | 请求传入的 trace_id 贯穿所有日志，响应中原样返回 |
| **状态** | ⬜ 待改 |

### 16. idempotency_key 幂等

| 项目 | 内容 |
|------|------|
| **文件** | 新增 `src/protocol/idempotency.rs` + executor 入口检查 |
| **当前** | 无幂等机制 |
| **目标** | 相同 idempotency_key 的请求在 TTL 内返回缓存结果 |
| **状态** | ⬜ 待改 |

### 17. 敏感字段自动掩码

| 项目 | 内容 |
|------|------|
| **文件** | `src/executor/select/` 相关文件 |
| **当前** | `sensitive` 字段列表存在于 request 但 executor 不读取 |
| **目标** | schema 中标记 sensitive 的字段，query 返回时自动掩码（`"***"`） |
| **状态** | ⬜ 待改 |

### 18. order_by 排序方向字段名对齐

| 项目 | 内容 |
|------|------|
| **文件** | `src/protocol/types.rs`（OrderBy 结构）+ `src/mcp/server/registry.rs` L46 |
| **当前** | registry 写 `{"field": "age", "desc": true}`，OrderBy 结构体可能是其他命名 |
| **目标** | 规范要求 `{"field": "age", "dir": "desc"}`（dir: asc/desc） |
| **改法** | 检查 OrderBy 结构体当前定义，对齐为 field + dir（dir: "asc"/"desc"） |
| **状态** | ⬜ 待改 |

---

## 执行顺序建议

```
第一批（MCP 对接前必须完成）:
  1. ✅ registry required bug
  2. ✅ registry description
  3. ⬜ response.rs 结构体重构（status/warnings/suggestion）
  4. ⬜ request.rs 新增 6 个协议字段
  5. ⬜ error_policy 枚举加 Abort

第二批（核心语义对齐）:
  6. ⬜ pipeline when 改为 JSON 结构化
  7. ⬜ pipeline steps 支持 Map 并行
  8. ⬜ 补 $contains 运算符
  9. ⬜ 激活 distinct

第三批（增强特性）:
  10. ⬜ watch push 双通道
  11. ⬜ capabilities 声明
  12. ⬜ dry_run / explain 实现

第四批（锦上添花）:
  13. ⬜ trace_id 日志贯穿
  14. ⬜ idempotency_key
  15. ⬜ 敏感字段掩码
  16. ⬜ order_by dir 对齐
```

---

## 每项改动的验证方式

每完成一项，执行：
```bash
cargo check --lib     # 编译通过
cargo test --lib      # 测试通过
```

全部完成后，额外验证：
```bash
# 启动 MCP Server，用 MCP 客户端测试 tools/list 和 tools/call
cargo run --bin pks-db
```
