# 审计报告 (续) — AUDIT_REPORT2

> 生成日期: 2026-06-15
> 关联文档: [AUDIT_REPORT.md](./AUDIT_REPORT.md) (A1-A92), [FIX_TASKS.md](./FIX_TASKS.md)
> 审查方法: 逐文件逐行审查 executor/、protocol/、entity/、bitcask engine/、crypto/、storage/vector/、storage/wal/、storage/pax_backend/、storage/bitcask/
> 修复状态: 初次标记 74✅ 真正修复 + 1⚠️ 部分修复；第二次源码交叉验证确认 40✅ 真正修复 + 5⚠️ 部分修复 + 23❌ 误标/未修复，新增第八批未纳入本次二验的条目需另行复核
> 验证: cargo check --lib 零错误，cargo test --lib 通过；第二次验证采用逐行读源码 + 两个独立验证者交叉复核
> 最后更新: 2026-06-15 — 增加“第二次验证”列，并补充争议项状态和原因
> 本次新增: B130-B134（HNSW optimize 排序反向、GraphVector LSH 逻辑错误、IVF² 分裂截断、PDX 维度不校验、LEANN rerank 矛盾）

---

## B1. call_http 假实现（不发送 HTTP 请求）

> **状态**: 未修复（功能缺失，需引入 HTTP 客户端依赖）

**严重度**: 高

**位置**: `src/executor/call.rs:81-87`

**现象**:
```rust
fn call_http(&self, url: &str, method: &str, params: &serde_json::Value) -> PksResult<serde_json::Value> {
    let valid = ["GET", "POST", "PUT", "DELETE", "PATCH"];
    if !valid.contains(&method.to_uppercase().as_str()) {
        return Err(PksError::ValidationError(format!("不支持的 HTTP 方法: {}", method)));
    }
    Ok(json!({"status": "called", "url": url, "method": method, "params": params}))
    // ← 不发送任何 HTTP 请求，直接返回假的 "called" 状态
}
```

**后果**:
用户以为可以远程调用外部服务（如 webhook、API），实际上什么都没发生。

---

## B2. call_internal stats 返回硬编码 0

> **状态**: 未修复（需查询存储引擎实际统计数据，涉及跨模块接口设计）

**严重度**: 中

**位置**: `src/executor/call.rs:98`

**现象**:
```rust
"stats" => json!({"tables": 0, "records": 0}),
```

返回固定的 `{tables: 0, records: 0}`，不查询实际统计数据。

---

## B3. execute_webhook 假实现（不发送 HTTP）

> **状态**: 未修复（功能缺失，需引入 HTTP 客户端依赖）

**严重度**: 高

**位置**: `src/executor/actuate.rs:80-85`

**现象**:
```rust
fn execute_webhook(&self, url: &str, payload: &serde_json::Value) -> PksResult<serde_json::Value> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(PksError::ValidationError("无效的 Webhook URL".into()));
    }
    Ok(json!({"status": "sent", "url": url, "payload_size": payload.to_string().len()}))
    // ← 不发送任何请求
}
```

与 B1 相同模式。四种 Actuate 动作（webhook/trigger/notify/script）全部是假实现。

---

## B4. KG add_triple 批量+单条双重添加

> **状态**: ✅ 已修复 — 单个三元组仅在未提供 entries 时添加
> **验证修正**: 审计原文说"added 计数会多 1"，实际 add_triple 去重时返回 false 不会计数。但无条件执行仍是冗余，已修复为 `!has_entries` 守卫。

**严重度**: 中

**位置**: `src/executor/kg_ops.rs:46-63`

**现象**:
```rust
// 3. 批量添加（如果包含 entries）
if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
    for entry in entries {
        // ... graph.add_triple(...)
        added += 1;
    }
}

// 4. 添加单个三元组（无条件！）
if graph.add_triple(Triple::new(subject, predicate, object)) {
    added += 1;
}
```

步骤 4 无条件执行——即使 `entries` 中已包含相同的三元组，步骤 4 仍然添加一次（add_triple 去重所以不会重复，但 `added` 计数会多 1）。

**后果**:
返回的 `added` 数比实际添加数多 1。

---

## B5. KG query 使用写锁做只读查询

> **状态**: ✅ 已修复 — 改用 `read()` + `query_immutable()`

**严重度**: 中

**位置**: `src/executor/kg_ops.rs:94-96`

**现象**:
```rust
let mut graphs = KG_GRAPHS
    .write()  // ← 写锁！
    .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;
```

KG 查询是只读操作，但获取了 `KG_GRAPHS.write()` 写锁。所有并发 KG 查询被串行化。

---

## B6. parse_filter 中 $or/$and 在 Value::Object 分支内为死代码

> **状态**: ✅ 已修复 — 移除 `value.as_array()` 死代码（Object 分支内永不触发），保留从 map 内部提取嵌套数组的逻辑

**严重度**: 中

**位置**: `src/protocol/filter.rs:91-149`

**现象**:
`parse_filter` 在 key == "$or" 时，如果 value 是 `Value::Object`（而非 `Value::Array`），会进入第 91 行的 `Value::Object` 分支，然后再次检查 `key == "$or"` 和 `value.as_array()`。但 `value` 此时是 `Value::Object`，`as_array()` 返回 `None`，随后检查 `map.get("$or").as_array()` 也可能返回 `None`。

最终回退到 `FilterOp::Eq(value.clone())`，将整个 `$or` 对象当作等值条件。

**后果**:
`$or` 传 `{}` 格式而非 `[]` 格式时，条件被当作普通等值匹配，返回错误结果。

---

## B7. parse_filter 数值运算符 unwrap_or(0.0)

> **状态**: ✅ 已修复 — 改为返回 `f64::NAN`（永不匹配任何值）+ tracing::warn 日志

**严重度**: 中

**位置**: `src/protocol/filter.rs:160-166`

**现象**:
```rust
if let Some(op) = map.get("$gt") {
    FilterOp::Gt(op.as_f64().unwrap_or(0.0))  // ← 解析失败变成 > 0.0
}
```

`$gt: "abc"` 或 `$gt: null` 会静默变成 `$gt: 0.0`，而非报错。

**后果**:
类型错误的过滤条件不会报错，而是产生与用户意图完全不同的查询结果。

---

## B8. Compound query $or 导致全表扫描（N+1 查询）

> **状态**: 未修复（需要索引优化，属于性能改进而非正确性 bug）

**严重度**: 中

**位置**: `src/executor/compound/single_table.rs:59-74`

**现象**:
```rust
if let Some(or_val) = compound_or {
    if let Some(items) = or_val.as_array() {
        let all_rows = self.storage.scan(&req.table)?;  // ← 完整全表扫描
        // ... 对每个 $or 条件组遍历 all_rows
    }
}
```

$or 查询会额外执行一次全表扫描。对于大表，这会让延迟翻倍。

---

## B9. Compound JOIN $or 为每个条件组重复执行 JOIN

> **状态**: ✅ 已修复 — 从 N 次 JOIN 降为 1 次 JOIN + 内存过滤

**严重度**: 高

**位置**: `src/executor/compound/join.rs:91-106`

**现象**:
```rust
for item in items {
    let conditions = Self::parse_compound_conditions_from_value(item);
    if let Ok(or_response) = self.execute_select_joined(&join_req, join_tables) {
        // ← 每个 $or 条件组都重新执行一次 JOIN！
        for row in or_response.data {
            // ... 检查是否匹配
        }
    }
}
```

如果 `$or` 有 N 个条件组，JOIN 被执行 N 次。

**后果**:
`$or: [{a: 1}, {b: 2}, {c: 3}]` 在 JOIN 场景下执行 3 次 JOIN（含 3 次全表扫描）。延迟 = N × JOIN 成本。

---

## B10. mask_str 用字节切片操作 UTF-8 字符串（panic 风险）

> **状态**: ✅ 已修复 — 邮箱分支改用 `chars().next()` 避免字节切片 panic
> **验证修正**: 手机号/身份证分支有 ASCII 检查保护，实际只有邮箱分支的 `&local[..1]` 会 panic

**严重度**: 高

**位置**: `src/executor/field_security.rs:31-32`

**现象**:
```rust
if s.len() == 11 && s.chars().all(|c| c.is_ascii_digit()) {
    return format!("{}****{}", &s[..3], &s[7..]);
}
// 身份证同理: &s[..6], &s[14..]
```

`s.len()` 是字节数，`&s[..3]` 是字节切片。如果字符串包含多字节 UTF-8 字符（虽然手机号/身份证不太可能），切片会在字符边界中间截断，导致 panic。

虽然手机号和身份证的检查条件要求全 ASCII 数字，但邮箱和通用掩码分支也使用了 `&local[..1]`，对于多字节字符会 panic。

**位置**: `src/executor/field_security.rs:44`
```rust
return format!("{}****{}", &local[..1], domain);
// ← 如果 local 以多字节字符开头，&local[..1] 截断 UTF-8 序列，panic!
```

---

## B11. Pipeline parallel: max_attempts=0 时触发 unreachable!() panic

> **状态**: ✅ 已修复 — 添加 `max_attempts.max(1)` 守卫（串行+并行两处）

**严重度**: 中

**位置**: `src/executor/pipeline/pipeline_parallel.rs:68-100`

**现象**:
```rust
let max_attempts = step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
for attempt in 0..max_attempts {
    match self.execute(&step_req) {
        Ok(resp) => { return ...; }
        Err(e) => {
            if attempt + 1 >= max_attempts { return ...; }
        }
    }
}
unreachable!()  // ← max_attempts=0 时循环不执行，直接到达这里
```

如果用户配置 `retry: {max_attempts: 0}`，循环 `0..0` 不执行，直接到达 `unreachable!()`，导致 panic。

---

## B12. Saga compensation 不自动捕获原始数据

> **状态**: 未修复（需要快照机制，属于架构增强）

**严重度**: 中

**位置**: `src/executor/pipeline/saga_ops.rs:113-142`

**现象**:
```rust
for comp_name in completed_names.iter().rev() {
    if let Some(comp) = req.compensations.get(comp_name) {
        let comp_req = DsqpRequest {
            // ← 使用用户提供的 comp.data，而非自动捕获的原始值
            data: serde_json::Value::Object(comp.data.clone().into_iter().collect()),
            ...
        };
    }
}
```

Saga 补偿操作依赖用户在请求中预定义的 `compensations` 映射。如果用户没有为某个步骤定义补偿操作，该步骤的修改不可回滚。

更严重的是：即使定义了补偿操作，补偿数据是用户预设的静态值，而非步骤执行前的原始数据。例如：update X from 5 to 10 → 补偿操作需要知道原始值 5 才能回滚，但系统不自动捕获。

---

## B13. parse_operation 未知操作默认变成 Select

> **状态**: ✅ 已修复 — 添加 `tracing::warn!` 日志暴露拼写错误

**严重度**: 中

**位置**: `src/executor/pipeline/saga_ops.rs:37`

**现象**:
```rust
pub(crate) fn parse_operation(op: &str) -> DsqpOperation {
    match op.to_lowercase().as_str() {
        "select" => DsqpOperation::Select,
        // ...
        _ => DsqpOperation::Select,  // ← 拼写错误静默变成 Select
    }
}
```

用户在 Saga/Pipeline 步骤中拼错操作名（如 `"updat"` 或 `"delet"`），不会报错，而是被当作 Select 执行。

**后果**:
Saga 事务中一个步骤的拼写错误导致该步骤变成只读查询，后续步骤依赖的写操作未执行，但 Saga 认为成功。

---

## B14. restore 不恢复 TextIndex 和 Entity 定义

> **状态**: 未修复（需要扩展备份格式版本，属于功能增强）

**严重度**: 中

**位置**: `src/executor/backup_ops.rs:118-178`

**现象**:
`execute_restore` 只恢复 `VECTOR_STORES`。全局搜索确认：
- `TEXT_INDEXES` 不在恢复范围内
- `ENTITY_GRAPH`（entity 定义）不在恢复范围内
- `GRAPH_INDEXES` 不在恢复范围内
- `KG_GRAPHS` 不在恢复范围内

**后果**:
恢复后，向量搜索可用但文本搜索、图查询、知识图谱查询全部不可用。entity 定义丢失后所有查询报 `TableNotFound`。

---

## B15. value_matches_filter_op Contains 只检查字符串不检查数组

> **状态**: ✅ 已修复 — 增加数组元素检查

**严重度**: 低

**位置**: `src/executor/compound/helpers.rs:108-109`

**现象**:
```rust
FilterOp::Contains(substr) => {
    val.as_str().is_some_and(|s| s.contains(substr.as_str()))
}
```

如果字段值是数组（如 `["red", "blue"]`），`as_str()` 返回 `None`，Contains 永远不匹配。

---

## B16. Compound query 排序时缺失字段默认 Equal（排序不稳定）

> **状态**: ✅ 已修复 — 缺失字段排在最后（非 desc 时），而非当作 Equal
> **验证修正**: Rust `sort_by` 实际是稳定排序，排序不确定性说法不准确。但缺失字段当 Equal 仍会导致语义问题，已修复。

**严重度**: 低

**位置**: `src/executor/compound/single_table.rs:96-98`

**现象**:
```rust
match (va, vb) {
    (Some(a_val), Some(b_val)) => { ... }
    _ => std::cmp::Ordering::Equal,  // ← null vs value 当作相等
}
```

当某些行缺少排序字段时，它们被视为"等于"任何值。Rust 的 sort_by 不是稳定排序（`sort_by` 是稳定的，但如果比较函数对所有缺失值返回 Equal，它们的相对顺序取决于原始位置）。这导致排序结果不确定。

---

## B17. Backup 不备份多向量字段（table::field 格式）

> **状态**: 未修复（需要扩展备份格式，属于功能增强）

**严重度**: 中

**位置**: `src/executor/backup_ops.rs:67-72`

**现象**:
```rust
for (table_name, store) in stores.iter() {
    let snapshot = store.snapshot();
    // ...
}
```

多向量字段的存储 key 是 `table::field`（如 `products::image_vector`）。Backup 遍历 `stores.iter()` 确实会包含这些 key，但 `write_table_section` 写入的 `dim` 来自 `store.dim()`，而恢复时用 `VectorStore::new_featured(dim)` 创建 store。

如果不同向量字段的 dim 不同，恢复时会用第一个遇到的 dim 创建 store，后续向量维度不匹配。

---

## B18. filter_by_table 先读 recent 再过滤（非环形遍历）

> **状态**: ✅ 已修复 — 改为扫描全部条目再过滤，最后 truncate(limit)

**严重度**: 低

**位置**: `src/protocol/audit_log.rs:85-89`

**现象**:
```rust
pub fn filter_by_table(&self, table: &str, limit: usize) -> Vec<AuditEntry> {
    self.recent(limit.min(self.len))  // ← 先取 recent(limit)
        .into_iter()
        .filter(|e| e.table == table)  // ← 再过滤表名
        .collect()
}
```

如果 `limit=100` 但 100 条中只有 3 条属于目标表，返回 3 条而非继续搜索更多条目。用户可能遗漏数据。

---

## B19. validate_request 不验证 data 大小

> **状态**: ✅ 已修复 — 添加 16MB data payload 大小限制

**严重度**: 中

**位置**: `src/protocol/validate.rs:7-33`

**现象**:
`validate_request` 检查 table 非空、pagination limit、filter 深度、aggregate spec，但**不检查 data payload 大小**。

用户可以发送一个包含数百万字段的 JSON 对象作为 insert/update data，导致内存耗尽。

---

## B20. Pipeline parallel: 条件检查使用空 context（条件永远失效）

> **状态**: 未修复（设计限制 — 代码注释已标注，并行模式不支持跨步骤条件依赖）

**严重度**: 中

**位置**: `src/executor/pipeline/pipeline_parallel.rs:42-56`

**现象**:
```rust
if let Some(ref cond) = step.when {
    let empty_ctx = HashMap::new();  // ← 空上下文
    if !PipelineExecutor::evaluate_condition(cond, &empty_ctx) {
        return PipelineStepResult { skipped: true, ... };
    }
}
```

并行 pipeline 中，条件检查使用空 context。如果条件引用了前序步骤的输出（如 `${steps.prev.output.field}`），在空 context 下永远不匹配，导致步骤被跳过。

**后果**:
所有带 `when` 条件的并行步骤被静默跳过。

---

## B21. Saga 步骤数上限 20 但 Pipeline 无上限

> **状态**: ✅ 已修复 — Pipeline 串行/并行均添加 100 步上限

**严重度**: 低

**位置**: `src/executor/pipeline/saga_ops.rs:60` vs `pipeline_serial.rs`

**现象**:
Saga 限制 `MAX_BATCH_STEPS = 20`，但 Pipeline（串行和并行）没有步数限制。用户可以提交无限步数的 Pipeline 导致内存/时间耗尽。

---

## B22. dispatch.rs verify_entity_table 跳过多种操作

> **状态**: ✅ 已修复 — 向量操作不再跳过表存在性检查

**严重度**: 中

**位置**: `src/executor/dispatch.rs:130-145`

**现象**:
```rust
fn verify_entity_table(&self, req: &DsqpRequest) -> bool {
    if matches!(
        req.operation,
        DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
            | DsqpOperation::ColumnarCreate | ...
            | DsqpOperation::CreateView | DsqpOperation::DropView | DsqpOperation::QueryView
    ) {
        return true;  // ← 不检查表是否存在
    }
    ENTITY_GRAPH.get(&req.table).is_some()
}
```

以下操作跳过了表存在性检查：
- VectorCompact, VectorRangeSearch, DedupVector, BatchVectorSearch, VectorMerge

如果用户对这些操作指定了不存在的表名，不会报 `TableNotFound`，而是进入执行路径产生不确定行为。

---

## B23. Compound JOIN $or 去重用 HashMap 指纹（性能 + 正确性问题）

> **状态**: ✅ 已修复 — 指纹预计算一次性完成 + `seen_fps` 防止重复添加

**严重度**: 中

**位置**: `src/executor/compound/join.rs:81-106`

**现象**:
```rust
let existing_fps: HashSet<String> = response.data.iter().map(|row| {
    row.iter().map(|(k, v)| format!("{}:{:?}", k, v)).collect::<Vec<_>>().join("|")
}).collect();
```

每行的"指纹"是所有字段拼接的字符串。问题：
1. **性能**：O(rows × fields) 的字符串拼接，对大结果集是性能瓶颈
2. **正确性**：`{:?}` 的 Debug 格式化对于 `Value::Null` 和 `"null"` 字符串产生不同输出，但浮点数精度问题可能导致相同值产生不同指纹

---

## B24. GraphOps weight 转 u64 时 f64→u64 截断（精度丢失）

> **状态**: ✅ 已修复 — 添加溢出检查 + NaN/Infinity 防御

**严重度**: 低

**位置**: `src/executor/graph_ops.rs:40`

**现象**:
```rust
let weight_u64 = (weight * 1000.0).round() as u64;
```

`weight * 1000.0` 对于大浮点数会溢出 u64。`as u64` 在溢出时行为是未定义的（实际会截断为模 2^64）。

---

## B25. filter.rs $between 缺少高边界时默认 f64::MAX

> **状态**: ✅ 已修复 — 缺参数时回退为 Eq + warning，而非静默用 f64::MAX

**严重度**: 低

**位置**: `src/protocol/filter.rs:185`

**现象**:
```rust
let hi = arr.get(1).and_then(|v| v.as_f64()).unwrap_or(f64::MAX);
FilterOp::Between(lo, hi)
```

`$between: [10]`（只给低边界）变成 `Between(10, f64::MAX)`，相当于 `>= 10`。这可能是用户意图，但静默处理不如报错。

---

## B26. parse_filter 中 $nor 嵌套在 Object 内可递归但无深度限制

> **状态**: ✅ 已修复 — 添加 32 层递归深度限制 (MAX_FILTER_DEPTH)

**严重度**: 低

**位置**: `src/protocol/filter.rs:195-206`

**现象**:
`$nor` 可以嵌套 `$nor`，`$or` 可以嵌套 `$or`，无递归深度限制。恶意构造的深度嵌套 JSON 可导致栈溢出。

虽然 `validate_request` 中有 `validate_value_depth(val, 4)` 限制，但只应用于 top-level filters，不检查嵌套在 filter 值内部的递归。

---

## B27. Compound query $or 重复行不去重（单表）

> **状态**: ✅ 已修复 — 添加 `matched_keys` HashSet 防止不同 $or 条件组重复添加同一行

**严重度**: 中

**位置**: `src/executor/compound/single_table.rs:59-74`

**现象**:
```rust
let existing_keys: HashSet<i64> = rows.iter().map(|r| r.key).collect();
let mut or_matched = Vec::new();
for item in items {
    let conditions = Self::parse_compound_conditions(item, &req.table);
    for row in &all_rows {
        if !existing_keys.contains(&row.key)
            && Self::row_matches_conditions(row, &conditions)
        {
            or_matched.push(row.clone());
        }
    }
}
rows.extend(or_matched);
```

`or_matched` 不去重——如果两个 $or 条件组都匹配同一行，该行被加入两次。

**后果**:
`$or: [{name: "Alice"}, {age: 30}]` 中，如果 Alice 刚好 30 岁，Alice 的行出现两次。

---

## B28. entity schema 序列化用 JSON 而非 bincode（与 KV 格式不一致）

> **状态**: 未修复（设计选择 — JSON 便于调试和前向兼容，不影响正确性）

**严重度**: 低

**位置**: `src/entity/schema.rs:8-14`

**现象**:
```rust
pub fn serialize_entity(def: &EntityDef) -> PksResult<Vec<u8>> {
    Ok(serde_json::to_vec(def)?)
}
pub fn deserialize_entity(bytes: &[u8]) -> PksResult<EntityDef> {
    Ok(serde_json::from_slice(bytes)?)
}
```

项目铁律说"二进制优先"，但 entity schema 用 JSON 序列化。与 bitcask engine 内部的 bincode 格式不一致。

---

## B29. mask_str 邮箱掩码不验证 domain

> **状态**: ✅ 已修复 — domain 长度 <=1 时走通用掩码分支

**严重度**: 低

**位置**: `src/executor/field_security.rs:39-44`

**现象**:
```rust
if let Some(at) = s.find('@') {
    let (local, domain) = s.split_at(at);
    if local.len() <= 1 {
        return format!("*{}", domain);
    }
    return format!("{}****{}", &local[..1], domain);
}
```

`"@"` 被当作有效邮箱处理，返回 `"*"`。`"@@"` 被拆分为 local=`"@@"`, domain=`""`。

---

## B30. pipeline_serial Continue 模式下错误步骤不重试

> **状态**: ❌ 已过时 — A38 已修复。Continue 模式现在生成 `partial_success` 状态和 warnings，调用方可区分完全成功和部分失败。

**严重度**: 低

**位置**: `src/executor/pipeline/pipeline_serial.rs`（之前已识别 A38）

**补充发现**: Continue 模式下，失败的步骤被标记为 `success: false` 但整个 pipeline 返回 `success`。调用方无法区分完全成功和部分失败。

---

## B31. TextSearch 用写锁做只读搜索

**严重度**: 中

**位置**: `src/executor/vector_ops/text_hybrid_ops.rs:24-27`

**现象**:
```rust
let mut indexes = TEXT_INDEXES.write()  // ← 写锁
    .map_err(|e| PksError::Internal(format!("获取文本索引写锁失败: {}", e)))?;
let idx = match indexes.get_mut(&req.table) {
    Some(s) => s,
    ...
};
let results = idx.search(query, k);  // ← 只读操作
```

BM25 文本搜索是只读操作，但获取了 `TEXT_INDEXES.write()` 写锁。所有并发文本搜索被串行化。同样的问题出现在 HybridSearch 中（第 72 行和第 83 行）。

---

## B32. HybridSearch BM25 + Vector 都用写锁

**严重度**: 中

**位置**: `src/executor/vector_ops/text_hybrid_ops.rs:72-91`

**现象**:
```rust
// BM25 检索
let mut indexes = TEXT_INDEXES.write()...;  // ← 写锁
// HNSW 检索
let mut stores = VECTOR_STORES.write()...;  // ← 写锁
```

HybridSearch 同时持有 TEXT_INDEXES 和 VECTOR_STORES 的写锁做只读搜索。并发 HybridSearch 完全串行化。

---

## B33. GraphRAG insert 双重实体抽取（不一致风险）

**严重度**: 中

**位置**: `src/executor/graph_rag.rs:31-55`

**现象**:
```rust
// 1. GraphRagEngine.insert_doc (内部做实体抽取)
engine.insert_doc(doc_id, text);

// 2. 再次手动实体抽取，写入 KG_GRAPHS
let extractor = EntityExtractor::new(config);
let extracted = extractor.extract(text, Some(doc_id));
```

同一文本被实体抽取了两次：
- 第一次在 `GraphRagEngine::insert_doc` 内部（含向量化 + KG 构建）
- 第二次在外部用新的 `EntityExtractor` 实例

两次抽取可能产生不同结果（如果抽取器有随机性），导致 `GRAPH_RAG_ENGINES` 和 `KG_GRAPHS` 数据不一致。

---

## B34. GraphRAG search 用写锁做只读查询

**严重度**: 中

**位置**: `src/executor/graph_rag.rs:83-85`

**现象**:
```rust
let mut engines = GRAPH_RAG_ENGINES.write()...;  // ← 写锁
let engine = engines.get_mut(&req.table)...;
let results = engine.search(query, top_k);  // ← 只读操作
```

---

## B35. DiskANN search 用写锁做只读查询

**严重度**: 中

**位置**: `src/executor/diskann_ops.rs:38-53`

**现象**:
```rust
let mut indices = DISKANN_INDICES.write()...;  // ← 写锁
// ... 搜索
let results = index.search(query, top_k);  // ← 只读操作
```

同时，如果索引为空会触发 `build_diskann_from_vector_store`，这确实需要写锁，但搜索阶段不需要。

---

## B36. KG path_query / transitive_closure / forward_reason 全用写锁

**严重度**: 中

**位置**: `src/executor/kg_reasoning.rs:43, 78, 107`

**现象**:
```rust
let mut graphs = KG_GRAPHS.write()...;  // ← 所有操作都用写锁
```

path_query 和 transitive_closure 是只读操作，但使用 `KG_GRAPHS.write()`。只有 forward_reason 需要写锁（因为会 add_rule + forward_reason 产生新三元组）。

**后果**:
所有 KG 操作被完全串行化，并发查询严重退化。

---

## B37. execute_vector_merge 两次全表扫描

**严重度**: 中

**位置**: `src/executor/paper_ops.rs:247-255`

**现象**:
```rust
// 第一次：行级存储合并
let source_rows = self.storage.scan(source_table)?;
let merged_count = self.merge_source_rows(&source_rows, &req.table);

// 第二次：向量索引合并
let vec_merged = self.merge_vector_indices(source_table, &req.table, ...);
// 内部: store.snapshot() — 再次扫描全部向量
```

`merge_source_rows` 扫描源表所有行，`merge_vector_indices` 再次从 VECTOR_STORES 获取 snapshot。两次完整数据遍历。

---

## B38. columnar_filter 缺少 $neq 操作符（默认 false）

**严重度**: 低

**位置**: `src/executor/columnar_ops/columnar_read.rs:148-180`

**现象**:
filter_op 匹配 `$eq/$ne/$gt/$lt/$gte/$lte`，但没有 `$neq`。如果用户传 `$neq`，进入 `_ => false` 默认分支，所有行都不匹配。

---

## B39. columnar_insert 不验证列类型一致性

**严重度**: 中

**位置**: `src/executor/columnar_ops/columnar_write.rs:107-116`

**现象**:
```rust
for row_val in rows_data {
    if let Some(map) = row_val.as_object() {
        let mut row = HashMap::new();
        for (k, v) in map {
            let cv = Self::json_to_column_value(v);
            row.insert(k.clone(), cv);
        }
        table.insert_row(row);
    }
}
```

插入数据时不检查列类型是否与 Schema 匹配。如果 Schema 定义 `price: Float64`，但用户插入 `"price": "not a number"`，`json_to_column_value` 会将其转为 `ColumnValue::String("not a number")`，存入 Float64 列。

**后果**:
后续聚合查询（sum/avg）对该列时崩溃或返回错误结果。

---

## B40. dispatch.rs IDEMPOTENCY_CACHE 无过期清理（补充 A66）

> **状态**: ✅ 真正修复 — 已交叉验证，dispatch_post.rs 写入幂等缓存前执行 retain 清理过期项

**严重度**: 中

**位置**: `src/executor/dispatch.rs:51-57`

**现象**:
```rust
static IDEMPOTENCY_CACHE: Lazy<RwLock<HashMap<String, (Instant, DsqpResponse)>>> = ...;

// insert
cache.insert(idem_key.clone(), (Instant::now(), response.clone()));

// lookup
if let Some((ts, cached_resp)) = cache.read().unwrap().get(&idem_key) {
    if ts.elapsed() < TTL { return Ok(cached_resp.clone()); }
}
```

过期条目从不主动删除——只有在 lookup 时发现过期才跳过。HashMap 无限增长。

---

## B41. pipeline_parallel.rs 串行执行而非并行

**严重度**: 高

**位置**: `src/executor/pipeline/pipeline_parallel.rs:25-70`

**现象**:
注释说"并行 pipeline"，但实际代码：
```rust
// 按顺序执行每个步骤
for step in &req.steps {
    let step_req = ...;
    // 执行步骤
    let result = self.execute(&step_req)?;
    results.push(result);
}
```

所有步骤串行执行。虽然名为 `pipeline_parallel`，但没有使用任何并行机制（没有 rayon、没有 tokio::spawn、没有 thread）。

---

## B42. value_compress decompress 静默返回错误数据

**严重度**: 中

**位置**: `src/storage/value_compress.rs:62-73`

**现象**:
```rust
pub fn decompress(data: &[u8]) -> Vec<u8> {
    if data[0] == COMPRESS_MAGIC {
        let compressed = &data[1..];
        match decompress_size_prepended(compressed) {
            Ok(decompressed) => decompressed,
            Err(e) => {
                tracing::warn!("LZ4 解压失败: {}", e);
                data.to_vec()  // ← 返回包含 magic byte 的原始数据
            }
        }
    } else {
        data.to_vec()
    }
}
```

解压失败时返回原始数据（包含 `0xFF` magic byte + 压缩数据），而非报错。上层会把这个半成品当作正常 value 使用。

---

## B43. sm4_encrypt getrandom 无 Fallback（Linux FFI 失败时 panic）

**严重度**: 中

**位置**: `src/storage/sm4_encrypt.rs:109-130`

**现象**:
```rust
fn getrandom(buf: &mut [u8]) {
    #[cfg(target_os = "windows")]
    { ... BCryptGenRandom ... }

    // 非 Windows 没有 /dev/urandom 时...
    #[cfg(not(target_os = "windows"))]
    {
        // 如果 /dev/urandom 不存在或读取失败...
        // getrandom 返回全零 buf！
    }
}
```

与 `crypto::rng::fill_random` 不同（返回 `Result`），`sm4_encrypt::getrandom` 不返回错误。如果 `/dev/urandom` 不可用，nonce 为全零，导致 GCM 加密安全性完全丧失。

---

## B44. observer PUSH_QUEUES 无清理（内存泄漏）

**严重度**: 低

**位置**: `src/storage/observer.rs:136-159`

**现象**:
```rust
static PUSH_QUEUES: Lazy<RwLock<HashMap<u64, Vec<ChangeEvent>>>> = ...;

pub fn register_push_subscription(table: &str, ...) -> u64 {
    let id = ...;
    queues.insert(id, Vec::new());
    // 注册回调...
    id
}
```

`register_push_subscription` 创建队列但没有对应的 `unregister` 函数。PUSH_QUEUES 永不清理。

---

## B45. C ABI dsqp_execute 返回的指针在 Mutex 释放后可能无效

**严重度**: 低

**位置**: `src/lib.rs:76-83, 131-137`

**现象**:
```rust
pub unsafe extern "C" fn dsqp_execute(...) -> *const u8 {
    let response = ffi_execute_request(input);  // 内部 lock/unlock GLOBAL_DB
    store_result(response)  // 存入 thread_local
}
```

`ffi_execute_request` 内部获取 `GLOBAL_DB.lock()`，执行后释放锁。`store_result` 将结果存入 `RESULT_BUFFER`。这是安全的，但如果调用方在另一个线程上调用 `dsqp_execute`，之前的 `RESULT_BUFFER` 在那个线程上仍然是旧的。

文档注释说"同一线程内有效"，但如果 C 调用方不理解 thread_local 语义，可能跨线程使用指针。

---

## B46. AerisFilter 查询返回的候选块可能遗漏（train 逻辑只用 block_mins）

**严重度**: 中

**位置**: `src/storage/aeris_filter.rs:83-114`

**现象**:
```rust
fn train(&mut self) {
    // 贪心分段只用 block_mins（块的最小值）
    let ks = self.block_mins[seg_start] as f64;
    let ke = self.block_mins[i] as f64;
    // ...
    for j in seg_start..=i {
        let predicted = k * self.block_mins[j] as f64 + b;
        let err = (predicted - j as f64).abs();
    }
}
```

训练只用 `block_mins`，但查询时可能搜一个 key 在 `[block_mins[i], block_maxs[i]]` 范围内。如果 key 大于 block_mins[i] 但模型预测的块索引偏差超过 max_error，该块被跳过。

---

## B47. GraphAltIndex build 不验证 entries 数量上限

**严重度**: 低

**位置**: `src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs:108-118`

**现象**:
```rust
if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
    for entry in entries {
        // 逐个插入，无上限
        idx.insert(k, v as usize);
    }
}
```

用户可以一次性插入百万条 entry，阻塞主线程。

---

## B48. dedup_check insert 始终写入（即使检测到重复也加入索引）

> **状态**: ✅ 真正修复 — TextDedupIndex::insert 检测到重复时返回已有 doc_id，不再写入新 sketch，并补充 len 不增长测试

**严重度**: 中

**位置**: `src/executor/dedup_graph_altindex_camal/dedup_ops.rs:37`

**现象**:
```rust
let (doc_id, is_duplicate, duplicate_of) = index.insert(text);
```

`index.insert(text)` 即使检测到近重复（`is_duplicate=true`），仍然将文本加入索引。这意味着同一文本的多个副本都被存储，索引无限增长。

---

## B49. SM9 tate_pairing 恒返回单位元（安全降级为零）

**严重度**: 高（安全关键）

**位置**: `src/crypto/sm9/pairing.rs:99-101`

**现象**:
```rust
pub fn tate_pairing(_p: &EcPoint, _q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    Fp12::one(curve.p)
}
```

Tate 配对是 SM9 标识签名的基础。当前实现**始终返回 Fp12 单位元**（1）。代码注释承认这是"G1-only 退化模式"——标准 SM9 需要 G1×G2 跨群配对，当前实现将两个输入都放在 G1 上，导致配对退化为 1。

**后果**:
- SM9 签名方案的安全性完全丧失——任何人都能伪造签名
- `hash_to_scalar` 对 `w=1` 的哈希是确定性的，攻击者知道 w 就能伪造 h
- 签名验证仅靠哈希的一致性检查，不提供密码学安全保证

---

## B50. U512 div_rem carry_r 回绕（除法算法错误）

**严重度**: 中（死代码，不影响运行）

**位置**: `src/crypto/big_int/u512_div.rs:33-35`

**现象**:
```rust
let carry_r = remainder[7] >> 63;  // 取最高位
// ... 左移 remainder ...
if carry_r != 0 {
    remainder[0] |= 1;  // ← 回绕到最低位！
}
```

标准长除法中，溢出的高位应被丢弃（已被处理）。当前代码将溢出位回绕到最低位，导致 remainder 被旋转而非左移。256 次迭代后高低位互换，除法结果错误。

**注意**：此函数从未被生产代码调用（`mod_reduce` 有独立实现），所以不影响运行。但如果未来有人调用 `div_rem`，会得到错误结果。

---

## B51. div_rem_1024 同样有 carry 回绕 + 溢出截断

**严重度**: 中（死代码）

**位置**: `src/crypto/big_int/u512_div.rs:115`

**现象**: 同 B50，`_top_bit` 被忽略而非回绕（此处更隐蔽——直接丢弃了最高位，没有回绕也没有处理）。此外商 768 位被截断为 512 位返回。

---

## B52. zone_map compare_values 非数值用 unwrap_or(0.0)

**严重度**: 中

**位置**: `src/storage/region/zone_map.rs:60-61`

**现象**:
```rust
let af = an.as_f64().unwrap_or(0.0);
let bf = bn.as_f64().unwrap_or(0.0);
```

如果 ZoneMap 的 min/max 是非数值类型（如 Bool 或 Null），`as_f64()` 返回 None，静默变成 0.0。ZoneMap 裁剪可能错误地包含或排除 region。

---

## B53. TieredStore touch_hot O(n) 线性扫描

**严重度**: 低

**位置**: `src/storage/tiered_store/store/core.rs:56-59`

**现象**:
```rust
pub fn touch_hot(&mut self, block_idx: usize) {
    if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
        self.hot_lru.remove(pos);
        self.hot_lru.push_back(block_idx);
    }
}
```

LRU 用 VecDeque 实现，`position()` 是 O(n) 线性扫描。对于大量 Hot 块，每次 touch 都是 O(n)。

---

## B54. WAL flush_batch 文件大小估算不准

**严重度**: 低

**位置**: `src/storage/wal/group_commit_batch.rs:148-151`

**现象**:
```rust
for req in batch.iter() {
    let tb = req.entry.table.as_bytes();
    *file_size += 4 + 8 + 1 + 2 + tb.len() as u64 + 8 + 4 + req.entry.data.len() as u64 + 4;
}
```

`file_size` 是估算值（硬编码记录格式大小），不包含 BufWriter 内部缓冲区未 flush 的数据。可能导致轮转时机不准——提前或延后轮转。

---

## B55. Fp12 mul 中 Fp6 乘 v 映射可能不正确

**严重度**: 中（需要验证）

**位置**: `src/crypto/field/fp12.rs:52-56`

**现象**:
```rust
// bd * w² = bd * v → Fp6(a,b,c) * v = Fp6(c·i, a, b)
let bd_v = Fp6 {
    a: Fp2::new(bd.c.b.neg(), bd.c.a),
    b: bd.a,
    c: bd.b,
};
```

Fp12 = Fp6[w]/(w²-v)，其中 v 是 Fp6 的乘法生成元。乘以 v 的映射 `Fp6(a,b,c) * v = Fp6(c·i, a, b)` 依赖于 Fp6 的具体塔结构定义。如果 Fp6 的定义是 `Fp6 = Fp2[t]/(t³-i)`（即 v=t），那么映射应为 `Fp6(a,b,c) * t = Fp6(c·i, a, b)`。

这需要与 Fp6 的定义交叉验证。如果 Fp6 的不可约多项式不是 t³-i 而是其他，则此映射错误。

---

## B56. SM9 batch_verify 实际不使用预计算的 pairings

**严重度**: 低

**位置**: `src/crypto/sm9/sign.rs:128-138`

**现象**:
```rust
// GPU 批量预计算配对（加速 Miller Loop 核心运算）
let pairings = super::pairing::gpu_batch_tate_pairing(&points_p, &points_q, &curve);

// 配对结果数量应与签名数量一致
if pairings.len() != signatures.len() {
    return vec![false; signatures.len()];
}

// 逐个验证签名（G1×G1 退化模式下由 tate_pairing 完成验证逻辑）
super::pairing::gpu_batch_verify(master_public, ids, messages, signatures)
```

预计算的 `pairings` 只用于检查长度，然后调用 `gpu_batch_verify` 重新计算所有验证。预计算结果被完全浪费。

---

## B57. HNSW search_filtered 不是真正的"搜索时过滤"

**严重度**: 中

**位置**: `src/storage/vector/hnsw/search.rs:132-171`

**现象**:
```rust
pub fn search_filtered<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
where F: Fn(VectorId) -> bool,
{
    // ... 正常 ef_search 搜索 ...
    let candidates = self.search_layer(query, curr_ep, ef, 0);
    // 过滤 + 精确距离
    let mut result: Vec<(VectorId, f32)> = candidates.iter()
        .filter_map(|dn| {
            if filter(node.id) { Some(...) } else { None }
        })
        .collect();
}
```

注释声称"搜索过程中实时剪枝"，但实际实现是**先搜后滤**（over-fetch + filter）。`search_layer` 使用正常 ef，返回 ef 个候选后才过滤。这与 A33（先搜后滤）是同一模式。

如果过滤后的结果不足 k 个，函数不会增加 ef 重试，直接返回不足 k 个结果。

---

## B58. HNSW compute_ada_ef 只采样前 50 个节点（采样偏差）

**严重度**: 中

**位置**: `src/storage/vector/hnsw/search.rs:22-34`

**现象**:
```rust
let sample_size = 50.min(self.nodes.len());
let mut idx = 0usize;
for node_opt in &self.nodes {
    if idx >= sample_size { break; }
    if let Some(node) = node_opt {
        let dist = distance(query, &node.vector, self.config.metric);
        distances.push(dist);
        idx += 1;
    }
}
```

采样总是取 `nodes[0..50]`——这些是最早插入的节点，不代表全局分布。如果数据有时间局部性（早期数据与近期数据分布不同），Ada-ef 的 ef 推荐会系统性偏差。

---

## B59. HNSW search_filtered 不使用 Ada-ef

**严重度**: 低

**位置**: `src/storage/vector/hnsw/search.rs:154`

**现象**:
```rust
let ef = self.config.ef_search.max(k);  // ← 固定 ef
```

`search` 使用 `compute_ada_ef` 动态计算 ef，但 `search_filtered` 使用固定 `config.ef_search`。过滤搜索无法享受自适应 ef 的延迟优化。

---

## B60. HNSW remove 不清理 compressed_neighbor_cache

**严重度**: 中

**位置**: `src/storage/vector/hnsw/insert.rs:94-121`

**现象**:
```rust
pub fn remove(&mut self, id: VectorId) -> bool {
    let nid = self.id_map.remove(&id)?;
    if let Some(node_opt) = self.nodes.get_mut(nid as usize) {
        if let Some(node) = node_opt.take() {
            // 清理原始 neighbors
            if !node.neighbors.is_empty() { ... }
        }
    }
    // ← 不清理 compressed_neighbor_cache!
}
```

如果邻居列表已被压缩（`neighbors_compressed=true`），`node.neighbors` 为空，跳过邻居清理。但 `compressed_neighbor_cache` 中被删节点的缓存条目也不被清理。

更严重的是：被删节点的**邻居的压缩缓存**仍然包含对被删节点的引用。搜索时可能访问已删除的节点。

---

## B61. IVF-PQ search 总是 rerank k*4（不够时无回退）

**严重度**: 低

**位置**: `src/storage/vector/ivf_pq/search.rs:39`

**现象**:
```rust
let rerank_count = (k * 4).min(candidates.len());
```

如果过滤后候选不足 k 个，rerank_count = candidates.len()，直接返回所有候选。但如果 nprobe 太小导致候选极少，搜索结果可能严重不足，且无回退机制（不增加 nprobe 重试）。

---

## B62. IVF-PQ remove O(n) 线性扫描倒排列表

> **状态**: ✅ 交叉验证已修复 — 当前源码找到目标列表后立即 return true，不再继续扫描剩余列表

**严重度**: 中

**位置**: `src/storage/vector/ivf_pq/core.rs:102-113`

**现象**:
```rust
pub fn remove(&mut self, id: VectorId) -> bool {
    if self.vectors.remove(&id).is_some() {
        for list in &mut self.inverted_lists {
            if let Some(pos) = list.iter().position(|(vid, _)| *vid == id) {
                list.remove(pos);
                // ...
            }
        }
    }
}
```

删除向量需要遍历所有倒排列表找它所在的列表。对于 nlist=256，每次删除扫描 256 个列表。大量删除时性能退化。

此外，找到目标列表后不 `break`——继续扫描剩余列表。虽然向量只会存在于一个列表中，但代码不利用这个事实。

---

## B63. IVF-PQ search_tribase 对 candidates 全量 clone+sort 做阈值

> **状态**: ✅ 真正修复 — search_tribase 改为维护大小为 k 的距离阈值集合，不再每个候选都 clone+全量排序

**严重度**: 中

**位置**: `src/storage/vector/ivf_pq/search.rs:88-95`

**现象**:
```rust
if candidates.len() >= k {
    let mut sorted = candidates.clone();  // ← 全量 clone
    sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    sorted[k - 1].1 * 1.1  // threshold
}
```

每个候选向量都触发一次 `candidates.clone()` + 全量排序。对于 N 个候选，总排序成本 = O(N * N log N)。应该用 `select_nth_unstable` 或维护一个大小为 k 的堆。

---

## B64. VectorStore search 用 Bloom Filter 预筛可能漏掉合法结果

> **状态**: ✅ 真正修复 — Bloom Filter 未命中不再直接返回空结果，仅记录 trace 后继续执行 HNSW 搜索，避免假阴性漏召回

**严重度**: 中

**位置**: `src/storage/vector/store/search.rs:75-93`

**现象**:
```rust
if let Some(ref bf) = self.bloom_filter {
    let query_features: Vec<f32> = vec![
        0.0,
        dim as f32,
        query.iter().sum::<f32>() / dim.max(1) as f32,
        query.iter().map(|x| x * x).sum::<f32>().sqrt(),
    ];
    if !bf.contains(&query_features) {
        return vec![];  // ← 布隆过滤器说不包含，直接返回空
    }
}
```

Bloom Filter 假阳性率非零但假阴性率为零——这是正确的。但这里的查询特征 `[0.0, dim, mean, norm]` 过于粗糙。两个不同的查询向量可能有相同的 `(dim, mean, norm)`，导致 BF 误判。

更严重的是：BF 的训练特征（A23 中提到的第一维不一致问题）与查询特征的第一维不同（insert 用 `1.0`，search 用 `0.0`），可能导致 BF 永远返回 false。

---

## B65. persist load_store 不恢复 PQ codebooks

**严重度**: 中

**位置**: `src/storage/vector/persist.rs:75-100`

**现象**:
`load_store` 只恢复向量数据和元数据，不恢复：
- PQ codebooks（量化码本）
- HNSW 图结构（邻居列表）
- IVF 聚类中心

加载后 VectorStore 的 HNSW 索引为空，需要重新 insert 所有向量重建索引。对于百万级向量，重建时间可能数分钟。

---

## B66. IVF2 insert 不验证聚类是否已训练

**严重度**: 低

**位置**: `src/storage/vector/ivf2.rs:99-100`

**现象**:
```rust
pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, attrs: HashMap<String, AttrValue>) {
```

IVF2 的 insert 不检查 `centroids` 是否为空。如果未训练就插入，`vector_cluster` 分配逻辑可能 panic（访问空 `centroids` 的索引）。

---

## B67. scan_impl unsafe ptr::write 越界风险

> **状态**: ✅ 真正修复 — scan_impl direct 路径移除 unsafe ptr::write/set_len，改用安全 Vec::push，避免容量预估错误导致数据丢失/UB

**严重度**: 中

**位置**: `src/storage/bitcask_backend/scan/basic_scan.rs:29-53`

**现象**:
```rust
let ptr = rows.as_mut_ptr();
let mut count = 0usize;
let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
    if count >= capacity { return; }
    let row = ...;
    if let Some(row) = row {
        unsafe { std::ptr::write(ptr.add(count), row); }
        count += 1;
    }
});
if result.is_ok() {
    unsafe { rows.set_len(count); }
```

`capacity` 从 `engine.count(table)` 获取，但 `scan_direct_foreach` 可能返回比 `count` 更多的记录（并发插入）。虽然 `count >= capacity` 检查理论上防止越界，但如果 `count` 超过 `capacity`，后续记录被静默丢弃——**数据丢失**。

此外 `rows` 的初始分配基于 `capacity`，如果 `scan_direct_foreach` 的回调在其他线程并发执行（不安全），`ptr::write` 会引发 UB。

---

## B68. scan_filtered_impl index_lookup 结果不使用

> **状态**: ✅ 真正修复 — FieldIndex 命中后按候选 key 读取并精确过滤，避免丢弃候选集后全表扫描

**严重度**: 中

**位置**: `src/storage/bitcask_backend/scan/filtered_scan.rs:33-36`

**现象**:
```rust
// A56: 尝试用 FieldIndex 加速等值过滤
if let Some(candidates) = self.index_lookup(table, filters) {
    tracing::debug!(candidates = candidates.len(), "FieldIndex 命中");
}
// candidates 被丢弃！后续仍然全表扫描
```

`index_lookup` 返回的候选集只用于日志输出，然后被丢弃。这与 A56 的发现一致，但此处确认了查询路径确实获取了候选集却完全不使用。

---

## B69. scan_filtered_hashmap_impl find_range_sorted 空候选集时回退全扫描

**严重度**: 低

**位置**: `src/storage/bitcask_backend/scan/filtered_scan.rs:109-116`

**现象**:
```rust
if let Some((field, low, high)) = extract_range_condition(filters) {
    let candidate_ptrs = self.engine.find_range_sorted(&field, low, high);
    if !candidate_ptrs.is_empty() {
        return self.scan_candidates_filtered(...);
    }
}
// 空候选集 → 继续全表扫描
```

如果 `find_range_sorted` 返回空 Vec，代码回退到全表扫描。但如果范围确实没有匹配的记录（不是"没有索引"），应该返回空结果而非全表扫描。这是性能问题——每次不匹配的范围查询都做全扫描。

---

## B70. deserialize_row_json key 硬编码为 0

**严重度**: 中

**位置**: `src/storage/bitcask_backend/serialize/row_codec.rs:48-49`

**现象**:
```rust
pub(crate) fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
    let map: HashMap<String, Value> = serde_json::from_slice(bytes).ok()?;
    // ...
    Some(Row {
        key: 0,  // ← 硬编码！
```

当数据以 JSON 格式存储（旧格式或遗留数据），反序列化后 key 恒为 0。如果上游代码依赖 key 做去重、排序或索引查找，所有 JSON 格式行的 key 都是 0，导致：
- 多行 key 碰撞
- 排序后所有 JSON 行排在最前
- record_cache 以 key=0 缓存，覆盖所有 JSON 行

---

## B71. migrate_to_overflow unwrap_or_default 吞掉错误

> **状态**: ✅ 真正修复 — key_verifier 返回 None 时不再插入空 key 到 overflow，改为直接覆盖当前 slot 为新 key

**严重度**: 中

**位置**: `src/storage/bitcask_backend/serialize/../../../bitcask/index/hash_index_write.rs:193`

**现象**:
```rust
fn migrate_to_overflow(...) -> ReplaceResult {
    let existing = (key_verifier(snap_offset).unwrap_or_default(), snap_offset);
```

`key_verifier` 返回 None 时（记录已失效），`unwrap_or_default()` 返回空 Vec<u8>。空 key 被插入 overflow 表。后续查找时，空 key 不会匹配任何真实 key，导致 overflow 表永久包含一个无效条目（内存泄漏 + 查找时需要跳过）。

---

## B72. VLogSegment append 不 fsync

**严重度**: 中

**位置**: `src/storage/bitcask/vlog/segment.rs:58-66`

**现象**:
```rust
pub(super) fn append(&mut self, value: &[u8]) -> std::io::Result<u64> {
    let offset = self.write_pos;
    // ...
    self.file.write_all(&buf)?;
    self.write_pos += buf.len() as u64;
    Ok(offset)
}
```

文件以 `append(true)` 模式打开（第 33 行），`write_all` 后不调用 `sync_data`/`flush`。如果进程崩溃，已确认写入的 VLog 数据可能丢失。而 Journal 的 `append_writethrough` 路径（第 94 行）有 `sync_data()`——两个模块的持久化语义不一致。

VLog 数据丢失会导致：Bitcask 索引指向的 offset 读取到旧数据或全零。

---

## B73. VLogSegment ensure_mmap 竞态条件

**严重度**: 中

**位置**: `src/storage/bitcask/vlog/segment.rs:69-77`

**现象**:
```rust
pub(super) fn ensure_mmap(&self, needed_end: usize) -> std::io::Result<()> {
    let mmap = self.mmap_state.load();
    if mmap.len() >= needed_end { return Ok(()); }
    // 多个线程可能同时到达这里
    let new_mmap = unsafe { Mmap::map(&self.file)? };
    self.mmap_state.store(Arc::new(new_mmap));
    Ok(())
}
```

`ensure_mmap` 不是原子的：两个线程可能同时通过 `len < needed_end` 检查，然后都执行 `Mmap::map` 和 `store`。虽然 ArcSwap 保证最终一致性，但如果线程 A 的 mmap 比 B 的小（A 先读 metadata），A 的 store 可能覆盖 B 的更大的 mmap。

此外 `self.file` 是 `File`（非 `&File`），多个线程同时 mmap 同一个 File 需要确保 File 的 metadata 已更新（append 后 metadata 可能缓存）。

---

## B74. journal append 返回的 offset 包含 batch_buf 未 flush 数据

**严重度**: 中

**位置**: `src/storage/bitcask/journal/core.rs:67-81`

**现象**:
```rust
let payload_offset = writer.write_pos + writer.batch_buf.len() as u64
    + format::FRAME_HEADER_SIZE as u64;
format::encode_frame(&mut writer.batch_buf, payload);
writer.batch_count += 1;
// 检查是否需要自动 flush...
```

`payload_offset` 是相对于 `write_pos`（已 flush 的文件位置）加上 `batch_buf`（未 flush 的缓冲区）。如果此后进程崩溃且 `batch_buf` 未 flush，`payload_offset` 指向的位置在文件中不存在。调用方拿到这个 offset 去做 mmap 读取时会失败或读到错误数据。

---

## B75. KG path_query 用 write 锁（只读操作）

**严重度**: 低

**位置**: `src/executor/kg_reasoning.rs:43-46`

**现象**:
```rust
let mut graphs = KG_GRAPHS.write()...;
if let Some(graph) = graphs.get_mut(&req.table) {
    let targets = graph.path_query(subject, &predicates);
```

`path_query` 是只读操作，但使用 `write()` 锁和 `get_mut`。与 B36 相同的模式——KG 的所有操作（包括只读查询）都用写锁，完全阻塞并发读取。

---

## B76. PAX scan_projected 不用并行扫描

**严重度**: 低

**位置**: `src/storage/pax_backend/pax_table_scan.rs:37-71`

**现象**:
```rust
pub fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
    // ...
    for block in &self.blocks {
        rows.extend(block.scan_rows_projected(&col_indices, fields));
    }
```

`scan_all` 和 `scan_filtered` 都使用 `adaptive_threshold` + `parallel_scan_blocks`，但 `scan_projected` 总是串行扫描所有块。对于大量块的投影查询，性能不如 `scan_all`。

---

## B77. Codec String 长度用 u16（截断 > 65535 字节）

**严重度**: 中

**位置**: `src/storage/pax_compress/codec.rs:33`

**现象**:
```rust
ColumnValue::String(s) => {
    buf.push(0x03);
    let len = sb.len() as u16;  // ← 截断！
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(sb);
}
```

如果字符串超过 65535 字节，`as u16` 会静默截断高位。例如 65536 字节的字符串，`len` 变成 0，但实际写入了 65536 字节数据。反序列化时读到 `len=0`，跳过该字段，但后续解析会从错误位置开始——**整个列数据损坏**。

---

## B78. AuditLogBuffer filter_by_table 先取再过滤（效率低）

> **状态**: ✅ 交叉验证已修复 — 当前源码已扫描全部 recent(self.len) 后过滤并 truncate(limit)，不会先取 limit 再过滤导致遗漏

**严重度**: 低

**位置**: `src/protocol/audit_log.rs:85-89`

**现象**:
```rust
pub fn filter_by_table(&self, table: &str, limit: usize) -> Vec<AuditEntry> {
    self.recent(limit.min(self.len))
        .into_iter()
        .filter(|e| e.table == table)
        .collect()
}
```

先取 `limit` 条然后过滤。如果目标表的审计记录稀疏（例如每 1000 条中有 1 条），取 `limit=100` 可能只过滤到 0 条。应该先过滤再取 limit。

---

## B79. extract_field_from_json 手写 JSON 解析器脆弱

> **状态**: ✅ 真正修复 — 改用 serde_json 解析对象并只读取顶层字段，避免嵌套字段、字符串内容和空格格式误匹配

**严重度**: 中

**位置**: `src/storage/bitcask_backend/utils.rs:56-111`

**现象**:
```rust
pub(crate) fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    let search = format!("\"{}\":", field);
    // 手写字节匹配 JSON 字段
    while pos + search_bytes.len() <= json_bytes.len() {
        if &json_bytes[pos..pos + search_bytes.len()] == search_bytes {
```

这个手写 JSON 解析器通过字节匹配 `"field":` 来定位字段值。问题：

1. **嵌套字段误匹配**：如果 JSON 中有 `{"inner": {"field": 1}, "field": 2}`，搜索 `"field":` 会先匹配到内层的 `field`，返回 1 而非顶层的 2
2. **字符串内误匹配**：如果值中包含 `"field":` 文本（如 `{"desc": "use \"field\": to set"}`），会误匹配到字符串内部
3. **空格敏感**：`"field" :` （冒号前有空格）不会被匹配

---

## B80. zone_map compute_zone_map 混合类型跳过更新

**严重度**: 中

**位置**: `src/storage/pax_backend/utils/zone_map.rs:65-68`

**现象**:
```rust
(prev_min, prev_max, _) => {
    min = prev_min;
    max = prev_max;
}
```

如果列中第一个值是 Int64，后续值是 String（混合类型），String 值走 fallthrough 分支，min/max 不更新。ZoneMap 只反映第一个类型的范围，后续不同类型的值不在 min/max 范围内。

对于 `block_may_match` 裁剪：如果第一个值是 Int64(5)，后续有 String("hello")，ZoneMap 的 min=5, max=5。查询 String("hello") 时，`may_contain` 检查 "hello" 是否在 [5,5] 范围内——永远 false，**整个块被错误跳过**。

---

## B81. BM25 remove_doc 不更新 total_doc_len

**严重度**: 中

**位置**: `src/storage/bm25/index/index_ops.rs:35-45`

**现象**:
```rust
pub fn remove_doc(&mut self, doc_id: u64) {
    if self.data.docs.remove(&doc_id).is_none() { return; }
    // ... 清理 postings ...
    self.data.total_docs = self.data.total_docs.saturating_sub(1);
    self.data.avg_doc_len = if self.data.total_docs > 0 {
        self.data.total_doc_len as f64 / self.data.total_docs as f64
    } else { 0.0 };
}
```

删除文档时 `total_docs` 减 1，但 `total_doc_len` **不减少**。`avg_doc_len` = total_doc_len / total_docs。删除文档后 avg_doc_len 被人为抬高（分子不变，分母减小），导致 BM25 评分中 `b * (dl / avgdl)` 偏低，**搜索结果排序偏差**。

---

## B82. BM25 insert_doc_fields 先 insert 后设置 tf

**严重度**: 低

**位置**: `src/storage/bm25/index/index_ops.rs:57`

**现象**:
```rust
self.data.docs.entry(doc_id).or_insert(DocStats { len: 0, doc_id }).len += tokens.len() as u32;
```

在多字段循环中，每次迭代都 `entry().or_insert()`。如果同一个 doc_id 被处理两次（不应该但防御性编程），len 会被累加两次。不过当前实现只按 fields HashMap 迭代一次，所以实际不会触发。

---

## B83. DirtyBitmap 64 列上限

**严重度**: 中

**位置**: `src/storage/pax_double_buffer.rs:42-44`

**现象**:
```rust
pub fn mark_dirty(&self, col_idx: usize) {
    if col_idx < 64 {
        self.bits.fetch_or(1u64 << col_idx, Ordering::Relaxed);
    }
    self.write_count.fetch_add(1, Ordering::Relaxed);
}
```

`bits` 是 `AtomicU64`，只能表示 64 列。如果表有超过 64 列（在大宽表中常见），第 65 列及之后的修改不会被标记为 dirty。Checkpoint 时这些列不会被刷盘——**数据丢失**。

`is_dirty` 和 `dirty_columns` 也有同样的 64 列限制。

---

## B84. TTL cleanup_expired 不自动调用

**严重度**: 中

**位置**: `src/storage/ttl.rs:93-98`

**现象**:
```rust
pub fn cleanup_expired() {
    let now = Instant::now();
    if let Some(mut map) = write_map() {
        map.retain(|_, expiry| now < *expiry);
    }
}
```

`cleanup_expired` 函数存在但**从不被任何后台线程或定时器调用**。过期条目永远留在 HashMap 中，持续增长。

搜索代码发现 `cleanup_expired` 仅在 `flush()` 时被调用（如果有），但 BitcaskBackend 的 flush 不调用 TTL 清理。

---

## B85. PAX flush_buffer_compact Aeris add_block 用 first/last 而非 min/max

> **状态**: ✅ 真正修复 — Aeris block 范围改用 block.keys 全量 min/max，不再依赖插入顺序 first/last

**严重度**: 低

**位置**: `src/storage/pax_backend/pax_table_write.rs:51-53`

**现象**:
```rust
if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
    self.aeris.add_block(min_key.min(max_key), min_key.max(max_key));
}
```

`keys.first()` 和 `keys.last()` 是插入顺序的第一个和最后一个，不是最小和最大值。如果插入顺序不是有序的（例如 key=[5, 3, 8, 1]），first=5, last=1，Aeris range 变成 [1, 5]，但实际范围是 [1, 8]。Key=8 的查询不会命中这个块。

虽然代码用了 `min_key.min(max_key)` 和 `min_key.max(max_key)` 来确保 low <= high，但这只是交换 first 和 last 的大小关系，不等于全局 min/max。

---

## B86. PaxBackend WAL replay 闭包不返回错误

**严重度**: 中

**位置**: `src/storage/pax_backend/backend_impl.rs:57-68`

**现象**:
```rust
self.wal.wal_replay(|table, key, op| {
    let Ok(mut tables) = write_tables(tables_ref) else { return; };
    if let Some(t) = tables.get_mut(table) {
        match op {
            PaxWalOp::Insert(values) => { t.insert_row(key, values.clone()); }
            PaxWalOp::Update(updates) => { let _ = t.update_row(key, updates); }
            PaxWalOp::Delete => { t.delete_row(key); }
        }
    }
}).map_err(|e| PksError::DatabaseError(format!("WAL 重放失败: {}", e)))?;
```

注释承认闭包签名为 `Fn() -> ()`，无法返回错误。WAL 重放中的任何失败（锁中毒、表不存在、插入冲突）都被静默忽略。如果重放过程中 100 条 WAL 记录中有 5 条失败，数据库会处于不一致状态——**部分事务丢失但返回成功**。

---

## B87. route_insert subject 优先级导致歧义

> **状态**: ✅ 真正修复 — KG 三元组路由改为需要显式 `kg: true` 或 `_type: "triple"`，普通表的 `subject` 字段不再误路由

**严重度**: 低

**位置**: `src/mcp/server/tools_route.rs:28-29`

**现象**:
```rust
pub(crate) fn route_insert(args: &Value) -> Result<DsqpOperation, String> {
    if args.get("subject").is_some() {
        return Ok(DsqpOperation::KgAddTriple);
    }
```

如果用户向普通表插入数据时恰好有一个字段叫 `subject`（例如论文管理系统的论文表），路由器会误认为这是 KG 三元组插入，而非普通 Insert。应该用更明确的标记（如 `"kg": true` 或 `"_type": "triple"`）。

---

## B88. encode.rs debug_assert 在 release 构建中静默截断 key/value 长度

**严重度**: 高（数据损坏）

**位置**: `src/storage/bitcask/format/encode.rs:12-18`

**现象**:
```rust
debug_assert!(key.len() <= u16::MAX as usize, "key too long: {} bytes", key.len());
buf.extend_from_slice(&(key.len() as u16).to_le_bytes());  // release 中截断！

debug_assert!(value.len() <= u32::MAX as usize);
buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
```

`debug_assert!` 在 release 构建中被完全移除。如果 key 超过 65535 字节，`key.len() as u16` 静默截断高位（如 65536 变成 0）。编码写入 `len=0` 但实际跟随的是完整 key 数据。解码时读取 0 字节 key，后续所有字段错位——**整个帧数据损坏**。

value 同理，超过 4GB 时 `as u32` 截断。

**修复建议**: 改为 `if key.len() > u16::MAX as usize { return Err(...); }`。

---

## B89. sorted_index find_range 用写锁做只读查询

**严重度**: 中

**位置**: `src/storage/bitcask/region/types/sorted_index.rs:68-80`

**现象**:
```rust
pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
    // ...
    let (pred_start, used_learned) = hire.write().unwrap().lookup(low, &keys_vec);
    let (pred_end, _) = hire.write().unwrap().lookup(high, &keys_vec);
```

`find_range` 是只读范围查询，但通过 `hire.write()` 获取**写锁**。HireIndex 使用 `RwLock`，写锁会阻塞所有并发读操作。多个范围查询无法并行执行，在高并发场景下查询吞吐量大幅降低。

`find_exact` 签名为 `&mut self`（因为学习索引需要 mutable access），但 `find_range` 是 `&self`——两者用不同的锁策略获取同一个 HireIndex，语义不一致。

---

## B90. TurboQuant generate_rotation 不生成正交矩阵

**严重度**: 高（向量搜索精度严重退化）

**位置**: `src/storage/vector/turbo_quant/quantizer.rs:145-155`

**现象**:
```rust
fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
    let scale = (1.0 / dim as f32).sqrt();
    (0..dim).map(|i| {
        (0..dim).map(|j| {
            if i == j { scale }
            else { scale * 0.1 * ((i * 31 + j * 37) % 100) as f32 / 100.0 }
        }).collect()
    }).collect()
}
```

TurboQuant（ICLR 2026）的核心理论基于 Johnson-Lindenstrauss 引理，要求旋转矩阵是**正交矩阵**（保持向量范数不变）。当前实现：
1. 对角线元素是 `1/sqrt(dim)`，非对角线元素是非零伪随机值
2. 矩阵的行/列不是正交的（内积不为零）
3. 旋转后向量范数改变，3-bit 量化的分布假设（旋转后各维度方差均匀）不成立

**后果**: 量化后的距离计算与真实距离严重偏差，ANN 搜索召回率大幅下降。

**修复建议**: 使用 Gram-Schmidt 正交化或 Householder 变换生成真正的正交矩阵。

---

## B91. GNN-RAG run_gnn 双重循环导致消息传递次数翻倍

**严重度**: 中

**位置**: `src/storage/vector/graph_gnn_rag/retriever.rs:72-78`

**现象**:
```rust
pub fn run_gnn(&mut self) {
    for _ in 0..self.num_layers {       // num_layers 次外循环
        for layer in &self.layers {     // 再遍历所有层
            layer.forward(&mut self.node_embeddings, &self.edges);
        }
    }
}
```

标准 GNN 的消息传递次数 = `num_layers`（每层 forward 一次）。当前实现实际执行 `num_layers * layers.len()` 次 forward。

如果 `num_layers=2` 且 `layers` 有 2 个 GCL（Graph Convolution Layer），实际执行 4 次消息传递而非 2 次。这导致：
1. 过度平滑（over-smoothing）：节点嵌入趋于一致，区分度下降
2. 计算开销翻倍
3. 检索精度下降（GNN 输出退化）

---

## B92. DIGRA rebuild_for_range 是空操作 stub

**严重度**: 高（SIGMOD 2025 核心功能缺失）

**位置**: `src/storage/vector/graph_gnn_rag/digra.rs:58-62`

**现象**:
```rust
pub fn rebuild_for_range(&mut self, _low: f64, _high: f64) {
    self.needs_rebuild = false;
    self.insert_count = 0;
    // 没有任何图重构逻辑！
}
```

DIGRA（Dynamic Index for Graph-based Retrieval, SIGMOD 2025）的核心特性是**查询驱动的动态图重构**——当查询范围变化时，重建图的局部结构以优化该范围的检索效率。

当前实现只重置标志位，不执行任何图重构。查询范围的动态适应完全不工作。`_low` 和 `_high` 参数被忽略。

---

## B93. rl_rag rand_epsilon 使用 static mut + unsafe（线程不安全）

**严重度**: 中

**位置**: `src/storage/vector/semantic_cache/rl_rag.rs:8-15`

**现象**:
```rust
pub(crate) fn rand_epsilon(epsilon: f32) -> bool {
    static mut SEED: u64 = 12345;
    unsafe {
        SEED = SEED.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let r = ((SEED >> 33) as f64) / (1u64 << 31) as f64;
        r < epsilon as f64
    }
}
```

`static mut SEED` 在多线程环境下是**数据竞争**（Rust 的 unsafe 允许但这是 UB）。如果两个线程同时调用 `rand_epsilon`：
1. `SEED` 的读写没有同步，可能丢失更新
2. 两个线程可能得到相同的随机数

此外，`>> 33` 后取高 31 位，然后除以 `1u64 << 31`（即 2^31），随机数范围是 `[0, 2)` 而非 `[0, 1)`。epsilon 的比较可能始终为 true（r 几乎总是 >= epsilon）。

**修复建议**: 使用 `thread_local!` 或 `rand` crate 的线程安全 RNG。

---

## B94. CompressedIdIter next() 差分解码 off-by-one（第二个元素恒等于 base）

**严重度**: 高（ID 解压错误）

**位置**: `src/storage/vector/id_compression/compressor.rs:108-122`

**现象**:
```rust
fn next(&mut self) -> Option<Self::Item> {
    if self.pos >= self.list.len as usize { return None; }
    let val = self.current;
    if self.list.bits_per_id > 0 && self.pos > 0 {  // pos=0 时跳过
        let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
        self.current += delta;
    }
    self.pos += 1;
    Some(val)
}
```

差分编码的解码逻辑：
- `pos=0`: 返回 `base`（正确），不计算 delta，`current` 保持 `base`
- `pos=1`: 返回 `current`（仍然是 `base`！），然后读取 `delta[1]` 加到 current
- `pos=2`: 返回 `base + delta[1]`，然后读取 `delta[2]`

**问题**：`delta[0]`（第一个差分值，即第二个 ID 与 base 的差）从未被读取。第二个元素返回的值等于 base（与第一个元素相同）。从第三个元素开始，使用的是 `delta[1]` 而非 `delta[0]`——所有后续 ID 偏移了一个位置。

**后果**: 解压后的 ID 列表完全错误。例如原始 ID = [100, 105, 110, 120]，压缩后 delta = [5, 5, 10]，解压得到 [100, 100, 105, 115] 而非 [100, 105, 110, 120]。

**修复建议**: 应在返回 `val` **之前**计算 delta，且 `pos > 0` 时读取 `delta[pos - 1]`。

---

## B95. LEANN rerank 从 BinaryHeap 取候选时顺序不确定

**严重度**: 中

**位置**: `src/storage/vector/hnsw/search_leann.rs:85-88`

**现象**:
```rust
let rerank_candidates: Vec<(NodeId, f32)> = result.iter()
    .take(rerank_k)
    .map(|dn| (dn.node_id, dn.dist))
    .collect();
```

`result` 是 `BinaryHeap<DistNode>`（最大堆）。`BinaryHeap::iter()` 返回的元素顺序是**任意的**（不是排序的）。`.take(rerank_k)` 取的是堆中任意 `rerank_k` 个元素，而非距离最小的 K*2 个。

LEANN 的 rerank 阶段应该对 **PQ 距离最小的** top-K*2 候选做精确 rerank，但当前可能漏掉最优候选，包含较差的候选。

---

## B96. search_mips 结果堆驱逐 O(n²) + 每邻居 O(n) 扫描

**严重度**: 中

**位置**: `src/storage/vector/hnsw/search_mips.rs:142-153`

**现象**:
```rust
// 每次邻居 push 时如果 result 已满：
while result.len() > ef {
    let min_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);  // O(n)
    if let Some(pos) = result.iter().position(|n| n.ip == min_ip) {     // O(n)
        result = result.into_iter().enumerate()                         // O(n) rebuild
            .filter(|(i, _)| *i != pos)
            .map(|(_, n)| n)
            .collect();
    }
}
```

`BinaryHeap<IpNode>` 是最大堆（peek 返回最大 ip），但驱逐最小 ip 需要全量扫描。每次驱逐 O(n)，重建堆 O(n)。对于 ef=200，每个邻居 push 可能触发多次驱逐，总复杂度 O(n²)。

此外，行 121、136 也有 `result.iter().map(|n| n.ip).fold(f32::MAX, f32::min)` 的 O(n) 扫描，在邻居循环内执行，使总复杂度达到 O(ef * neighbors * ef)。

---

## B97. DABS filtered search 先搜后滤（非搜索时过滤）

**严重度**: 中

**位置**: `src/storage/vector/hnsw/search_adaptive.rs:226-234`

**现象**:
```rust
let mut result_vec: Vec<(VectorId, f32)> = result.iter()
    .filter_map(|dn| {
        let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
        if filter(node.id) { Some((node.id, dn.dist)) } else { None }
    })
    .collect();
```

`search_dabs_filtered` 的自适应 ef 逻辑在**无过滤**的结果集上运行，过滤在搜索完成后才执行。如果过滤选择率很低（如 1%），收集了 ef 个候选但过滤后可能不足 k 个。自适应 ef 无法感知过滤选择率，不会自动扩大搜索范围。

---

## B98. optimize_fasthnsw 保留最远邻居而非最近

**严重度**: 高（图质量严重退化）

**位置**: `src/storage/vector/hnsw/optimize.rs:45-46`

**现象**:
```rust
scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
let pruned: Vec<NodeId> = scored.into_iter().take(m).map(|(nb, _)| nb).collect();
```

排序使用 `b.1.partial_cmp(&a.1)` 即**降序**排列（距离最大的在前），然后 `take(m)` 保留 m 个**距离最远**的邻居。

HNSW 邻居剪枝应保留距离最近的邻居（保证导航效率）。当前实现保留最远的邻居，导致：
1. 图的导航质量严重下降
2. 搜索延迟大幅增加
3. 召回率降低

注释声称"优先保留双向连接的邻居"，但代码完全没有检查双向连接。

---

## B99. optimize_fasthnsw 只对最后一层应用剪枝

> **状态**: ✅ 真正修复 — 剪枝结果携带 layer_idx 并逐层应用，不再只修改最后一层

**严重度**: 中

**位置**: `src/storage/vector/hnsw/optimize.rs:53-60`

**现象**:
```rust
for (nid, new_neighbors) in pruning {
    if let Some(Some(node)) = self.nodes.get_mut(nid) {
        if let Some(last) = node.neighbors.last_mut() {  // ← 只修改最后一层
            if last.len() > m {
                *last = new_neighbors;
            }
        }
    }
}
```

`pruning` 收集了所有层的剪枝决策（行 34: `for layer in &node.neighbors`），但应用时只修改 `node.neighbors.last_mut()`。第 0 层到倒数第二层的剪枝决策被丢弃。

---

## B100. optimize_revisiting_pg 对所有层应用同一层的剪枝结果

> **状态**: ✅ 真正修复 — all_pruning 携带 layer_idx，每层应用自己的剪枝结果

**严重度**: 中

**位置**: `src/storage/vector/hnsw/optimize.rs:81-84, 149-157`

**现象**:

收集阶段对每个节点的每一层独立计算剪枝：
```rust
for (layer_idx, layer) in node.neighbors.iter().enumerate() {
    // ... 独立计算 retained_ids ...
    all_pruning.push((nid, retained_ids));  // 同一 nid 多次 push
}
```

应用阶段对同一 `nid` 的多次 push，最后一次覆盖前几次：
```rust
for (nid, new_neighbors) in all_pruning {
    for layer in &mut node.neighbors {  // ← 应用到所有层！
        if layer.len() > m {
            *layer = new_neighbors.clone();  // ← 用最后一层的剪枝结果
        }
    }
}
```

最高层的剪枝结果被应用到所有层，中间层和底层的独立剪枝决策被丢弃。

---

## B101. graph_vector hybrid_search 用 Vec::pop（DFS）而非 BFS

**严重度**: 中

**位置**: `src/storage/vector/graph_vector.rs:122-124`

**现象**:
```rust
let mut queue = vec![(start, 0usize, vec![start])];
while let Some((node_id, depth, path)) = queue.pop() {
```

`Vec::pop()` 从末尾移除（LIFO = DFS）。文档和注释声称"BFS"，但实际是 DFS。DFS 不保证第一次访问节点时走的是最短路径。

图距离 `depth` 被用于融合分数计算（行 179: `graph_score = 1.0 / (1.0 + graph_dist / max_graph_dist)`）。如果 DFS 先经较长路径到达某节点，该节点的 graph_score 被低估。

应使用 `VecDeque` + `pop_front()` 实现真正的 BFS。

---

## B102. IVF2 insert 聚类分裂阈值整数除法截断

> **状态**: ✅ 真正修复 — 聚类分裂阈值改为 `(vectors.len() * 2).div_ceil(centroids.len())`，避免整数除法先截断导致过早分裂

**严重度**: 低

**位置**: `src/storage/vector/ivf2.rs:129`

**现象**:
```rust
if self.centroids.len() < self.config.nlist
    && self.clusters[nearest].len() > self.vectors.len() / self.centroids.len().max(1) * 2
```

`self.vectors.len() / self.centroids.len().max(1)` 是整数除法，截断小数部分。例如 vectors.len()=5, centroids.len()=3：`5/3 = 1`，`1*2 = 2`。实际期望 `5/3*2 ≈ 3.3`。分裂阈值偏低，导致过早分裂聚类。

---

## B103. RBAC Permission 枚举判别值顺序反转（安全漏洞）

**严重度**: 高（安全关键）

**位置**: `src/storage/vector/rbac.rs:14-23, 146-147`

**现象**:
```rust
pub enum Permission {
    Admin,    // 判别值 = 0
    Read,     // 判别值 = 1
    Search,   // 判别值 = 2
    None,     // 判别值 = 3
}
```

权限检查使用 `p as u8 >= required as u8`：
```rust
if p as u8 >= required as u8 { return true; }
```

判别值顺序：Admin(0) < Read(1) < Search(2) < None(3)。

- Admin(0) >= Search(2) → `0 >= 2` → **false** → Admin 用户无权搜索！
- None(3) >= Admin(0) → `3 >= 0` → **true** → 无权限用户拥有 Admin 权限！

权限层次完全反转。`None` 权限的用户可以通过所有权限检查，而 `Admin` 被拒绝所有操作。

**修复建议**: 反转枚举顺序为 `None(0), Search(1), Read(2), Admin(3)`，或改用显式权限比较逻辑。

---

## B104. 水印 verify 用值大小判断交换状态（不可靠）

**严重度**: 中

**位置**: `src/storage/vector/watermark.rs:177-179`

**现象**:
```rust
let is_swapped = bottom_layer.len() >= 2 &&
    bottom_layer[bottom_layer.len() - 1] > bottom_layer[bottom_layer.len() - 2];
let extracted_bit = if is_swapped { (hash % 2) ^ 1 } else { hash % 2 };
```

embed 通过 `swap(len-1, len-2)` 交换最后两个邻居来编码 bit。verify 通过比较 `last > second_last` 来判断是否被交换过。

但邻居列表的原始顺序不确定——如果原始顺序恰好 `last > second_last`，verify 会误判为"已交换"。交换检测依赖于值的大小关系而非排列奇偶性，不可靠。

正确做法：embed 前记录原始排列的奇偶性作为基准，verify 时比较当前排列奇偶性与基准的差异。

---

## B105. GPTuner history.remove(0) 每次 O(n) 移动

> **状态**: ✅ 真正修复 — history 改为 VecDeque，淘汰旧推荐使用 pop_front，不再每次 remove(0) 搬移整段 Vec

**严重度**: 低

**位置**: `src/storage/vector/gptuner.rs:183-185`

**现象**:
```rust
const MAX_HISTORY: usize = 1000;
if self.history.len() >= MAX_HISTORY {
    self.history.remove(0);  // O(n) 移动 999 个元素
}
self.history.push(rec.clone());
```

`Vec::remove(0)` 移除第一个元素后需要将后续所有元素前移。对于 MAX_HISTORY=1000，每次推荐调用都移动 999 个元素。应使用 `VecDeque` 或环形缓冲区。

---

## B106. AerisFilter query_range 负数预测值导致 usize 溢出

**严重度**: 中

**位置**: `src/storage/aeris_filter.rs:153-161`

**现象**:
```rust
let pred_low = (seg.k * low as f64 + seg.b) as i64;
let pred_high = (seg.k * high as f64 + seg.b) as i64;

let scan_start = (pred_low.max(0) as usize)
    .saturating_sub(self.max_error)
    .max(seg.block_start);
let scan_end = ((pred_high + 1) as usize + self.max_error)  // ← pred_high 可能为负
    .min(seg.block_end + 1)
    .min(self.num_blocks);
```

当线性模型参数 `k` 为负或 `b` 很小时，`pred_high` 可能为负数。`(pred_high + 1) as usize` 在 Rust 中会将负 `i64` 回绕为极大的 `usize`（接近 `usize::MAX`），加上 `self.max_error` 后在 debug 构建中 panic（溢出），在 release 构建中回绕后虽被 `.min()` 截断但行为不可预测。

**修复建议**: 在转换前先 `pred_high.max(0)`。

---

## B107. QuotientFilter delete 不做后移填补，破坏 shifted 元素查找

**严重度**: 高

**位置**: `src/storage/quotient_filter.rs:185-206`

**现象**:
```rust
pub fn delete(&mut self, data: &[u8]) -> bool {
    // ...
    if self.slots[target].remainder == remainder && self.slots[target].occupied {
        self.slots[target].occupied = false;  // ← 直接标记为空
        self.slots[target].run_ended = false;
        self.slots[target].is_shifted = false;
        self.count -= 1;
        return true;
    }
    // ...
}
```

Quotient Filter 的删除操作需要将集群中被删除槽位之后的 shifted 元素前移填补空位（类似开放寻址哈希表的删除）。当前实现直接将槽位标记为 unoccupied，不做任何后移。这导致后续 `contains()` 查找时，线性探测到空槽就返回 `false`，即使目标元素被 shift 到了更后面的槽位。

**后果**: 删除任意元素后，被 shift 到该槽位之后的元素将无法被 `contains()` 找到，产生假阴性。

---

## B108. DirtyBitmap 静默忽略 >= 64 列，checkpoint 跳过脏列

**严重度**: 高

**位置**: `src/storage/pax_double_buffer.rs:41-44`

**现象**:
```rust
pub fn mark_dirty(&self, col_idx: usize) {
    if col_idx < 64 {  // ← 超过 64 列的列永远不被标记
        self.bits.fetch_or(1u64 << col_idx, Ordering::Relaxed);
    }
    self.write_count.fetch_add(1, Ordering::Relaxed);
}
```

`DirtyBitmap` 使用单个 `AtomicU64` 存储脏标记，最多支持 64 列。当表列数超过 64 时（生产环境常见），第 64 列及之后的所有列修改永远不会被标记为 dirty。checkpoint 时这些列的修改不会被刷盘，导致数据丢失。

同理，`is_dirty()` 和 `dirty_columns()` 对 `col_idx >= 64` 也返回 false/不包含。

**修复建议**: 使用 `Vec<AtomicU64>` 支持任意列数，或使用 `HashSet<usize>`。

---

## B109. 物化视图聚合忽略 Update 事件，结果变陈旧

**严重度**: 中

**位置**: `src/storage/materialized_view.rs:150-166`

**现象**:
```rust
(ViewData::Aggregate { count, sum }, ViewType::Aggregate { field, function }) => {
    match event.event_type {
        ChangeEventType::Insert => {
            *count += 1;
            if let Some(v) = event.data.get(field).and_then(|v| v.as_f64()) {
                *sum += v;
            }
        }
        ChangeEventType::Delete => {
            *count = count.saturating_sub(1);
            if let Some(v) = event.data.get(field).and_then(|v| v.as_f64()) {
                *sum -= v;
            }
        }
        _ => {}  // ← Update 事件被忽略！
    }
}
```

当源表执行 `update` 操作修改了被聚合字段的值时，物化视图不会更新 `sum` 和 `count`。例如：初始 sum=100（一条记录值为100），update 改为 200，视图仍然显示 sum=100。由于 `ChangeEvent` 只携带新数据（不含旧值），正确的增量更新需要先减旧值再加新值，但当前实现完全没有处理 Update。

**后果**: 任何 Update 操作后，聚合视图（COUNT/SUM/AVG）结果不正确。

---

## B110. DiskANN compute_access_depths 使用 HashMap 迭代顺序（随机）而非 BFS 深度

**严重度**: 中

**位置**: `src/storage/diskann/index.rs:207-215`

**现象**:
```rust
fn compute_access_depths(&self) -> HashMap<u64, usize> {
    let mut depths = HashMap::new();
    for (i, (id, _)) in self.vectors.iter().enumerate() {  // ← HashMap 迭代顺序不确定
        depths.insert(*id, i / 4);
    }
    depths
}
```

AlayaLaser SSD 布局优化需要按 BFS 搜索深度排序节点（越早被访问的节点应放在 SSD 前部）。但 `compute_access_depths` 使用 `HashMap::iter()` 的枚举顺序，该顺序取决于 HashMap 内部哈希分布，每次运行可能不同。深度赋值 `i / 4` 与实际图拓扑结构无关，使得"布局优化"完全无效。

---

## B111. DiskANN reorder_by_access_pattern 是空操作 stub

**严重度**: 中

**位置**: `src/storage/diskann/index.rs:218-222`

**现象**:
```rust
fn reorder_by_access_pattern(&mut self, _depths: &HashMap<u64, usize>) -> usize {
    // 实际实现中这里会重排 vectors HashMap 和 graph 的邻居列表
    // 使其按深度排序。简化版本中返回向量数量
    self.vectors.len()  // ← 不做任何重排
}
```

`optimize_layout_alaya` 调用 `reorder_by_access_pattern` 后报告 `nodes_reordered = self.vectors.len()`（非零），声称延迟改善 35%。但该函数实际上不做任何重排操作。调用者收到的统计信息是虚假的。

---

## B112. Saga failure_with_compensation 丢弃补偿结果

**严重度**: 中

**位置**: `src/storage/saga/executor.rs:29-47`

**现象**:
```rust
pub fn failure_with_compensation(
    step_results: Vec<SagaStepResult>,
    failed_name: String,
    error: String,
    compensation_results: Vec<SagaStepResult>,
) -> super::types::SagaResult {
    let all_results = step_results;
    // ...
    super::types::SagaResult {
        total_steps: all_results.len() + compensation_results.len(),  // ← 包含补偿步骤
        step_results: all_results,  // ← 但不包含补偿结果！
    }
}
```

`compensation_results` 参数被接收后只用于计算 `total_steps` 和 `compensated` 标志，实际结果数据被丢弃。`step_results` 只包含原始步骤，不包含补偿步骤的执行结果。调用者无法通过 `SagaResult` 了解补偿操作是否成功执行。

**后果**: `total_steps` 与 `step_results.len()` 不一致，补偿步骤的成败信息丢失。

---

## B113. Result Cache TABLE_FP_MAPPING 无去重，无限增长

**严重度**: 低

**位置**: `src/cache/result_cache.rs:83-89`

**现象**:
```rust
pub fn record_table_fp(table: &str, fp: &str) {
    let mut mapping = TABLE_FP_MAPPING.write().unwrap();
    mapping
        .entry(table.to_string())
        .or_default()
        .push(fp.to_string());  // ← 每次 put 都追加，不去重
}
```

同一个查询的指纹在缓存失效后重新缓存时会再次被追加到映射列表中。随着时间推移，`TABLE_FP_MAPPING[table]` 会包含大量已过期的重复指纹条目。`invalidate_table` 遍历整个列表逐个失效，效率随列表增长线性下降。

**修复建议**: 使用 `HashSet<String>` 或在 push 前检查是否已存在。

---

## B114. IncrementalCheckpoint 读取 packed 结构体使用裸指针解引用（UB 风险）

**严重度**: 中

**位置**: `src/storage/pax_incremental/incremental_checkpoint.rs:221, 247`

**现象**:
```rust
let header = unsafe { *(data.as_ptr() as *const DeltaFileHeader) };  // ← 行 221
// ...
let bh = unsafe { *(data[pos..].as_ptr() as *const DeltaBlockHeader) };  // ← 行 247
```

`DeltaFileHeader` 和 `DeltaBlockHeader` 标记为 `#[repr(C, packed)]`，包含 `u32` 字段。通过裸指针解引用读取 packed 结构体在 Rust 中是未定义行为（UB），因为编译器可能假设指针对齐。正确做法是使用 `ptr::read_unaligned` 或 `from_le_bytes` 逐字段读取。

虽然 `#[repr(C, packed)]` 将对齐降为 1，但 Rust 参考手册明确指出：通过 `&` 或 `*` 解引用 packed 结构体的字段是 UB。这里虽然读取的是整个结构体而非字段，但严格的解释器仍可能标记为 UB。

---

## B115. SM4 encrypt_with_random_nonce 声称 GCM 但无认证标签

**严重度**: 中

**位置**: `src/crypto/sm4.rs:222-238`

**现象**:
```rust
pub fn encrypt_with_random_nonce(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
    // ...
    let (ciphertext, _counter) = self.encrypt_ctr(&iv, plaintext);  // ← 仅 CTR，无 GHASH/Tag
    // 简化 GCM：返回 nonce + ciphertext（不含 tag，tag 由上层按需计算）
    let mut result = Vec::with_capacity(12 + ciphertext.len());
    result.extend_from_slice(&nonce);
    result.extend_from_slice(&ciphertext);
    Ok(result)
}
```

函数注释声称"GCM IV = nonce || 0x00000001"，但实际只执行 CTR 模式加密，完全没有 GCM 认证标签（GHASH + Tag）的计算。GCM 的核心安全保证是认证加密（Confidentiality + Integrity），省略 Tag 后密文可被篡改而无法检测。

如果上层调用方依赖此函数提供 GCM 级别的防篡改保护（例如存储层透明加密），则攻击者可以修改密文而不被发现。

---

## B116. Index::iter_entries 始终返回空 Vec

> **状态**: 未修复

**严重度**: 中

**位置**: `src/storage/bitcask/index/hash_index.rs:167-185`

**现象**:
```rust
pub fn iter_entries(&self) -> Vec<(Vec<u8>, u64)> {
    let mut entries = Vec::new();
    for shard in &self.shards {
        let inner = shard.inner.read();
        for slot in inner.slots.iter() {
            if let Some(snap) = slot.read() {
                if snap.state == STATE_OCCUPIED {
                    entries.push((snap.hash, snap.offset));  // ← 收集到 entries
                }
            }
        }
        // ...overflow 也收集到 entries...
    }
    Vec::new()  // ← 但返回空 Vec，entries 被丢弃！
}
```

**后果**:

`iter_entries` 方法遍历所有分片收集条目到 `entries` 变量，但最终返回 `Vec::new()` 而非 `entries`。所有调用方将永远收到空向量，导致依赖此方法的扫描/迭代功能无法返回任何数据。

---

## B117. scan_raw_direct 仅加载首个 Region 的 mmap

> **状态**: 未修复

**严重度**: 高

**位置**: `src/storage/bitcask/engine/direct_scan_raw.rs:21-37`

**现象**:
```rust
let first_region = super::super::region::RegionManager::region_id_of(sorted_offsets[0]);
let journal = self.regions.get_journal(first_region)...;
// 仅加载首个 region 的 mmap
journal.ensure_mmap(max_needed).ok();
let mmap_state = journal.load_mmap();
// 后续循环中：if start >= mmap_len { continue; }  ← 其他 region 的记录被静默跳过
```

**后果**:

`scan_raw_direct` 仅加载 `sorted_offsets[0]` 所在的第一个 region 的 mmap。当 DirectIndex 包含跨多个 region 的记录时（region 轮转后），其他 region 的偏移会超出首个 mmap 范围，被 `if start >= mmap_len { continue; }` 静默跳过，导致返回不完整的结果集。

这与 `direct_scan.rs` 中 A89 已修复的 bug 属于同一类问题，但 `direct_scan_raw.rs` 中的 `scan_raw_direct` 方法未被同步修复。

---

## B118. DirectIndex 启用后 get() 对越界键返回 None 而不回退哈希索引

> **状态**: 未修复

**严重度**: 高

**位置**: `src/storage/bitcask/engine/get.rs:9-17`

**现象**:
```rust
if key.len() == 8 {
    let di_guard = ns.direct_index.read();
    if let Some(ref di) = *di_guard {
        let k = i64::from_le_bytes(key.try_into().unwrap());
        if let Some(off) = di.get(k) {
            return self.read_value_at(off, ns.id);
        }
        return Ok(None);  // ← 直接返回 None，不回退到哈希索引！
    }
}
```

**后果**:

当 DirectIndex 已启用且查询的 8 字节键不在 DirectIndex 中时（键为负数、键 ≥ DirectIndex 容量 65536、或 `enable_direct_index` 之后新插入但 `di.set()` 因越界被静默跳过的键），`get()` 直接返回 `Ok(None)` 而不回退到哈希索引查找。这导致大量已存在的记录变得不可见。

`enable_direct_index` 在 `ensure_namespace` 中被自动调用（容量 65536），因此任何 i64 主键 ≥ 65536 的记录都无法通过 `get()` 读取。

---

## B119. Namespace ID 回绕后可能与现有 ID 碰撞

> **状态**: 未修复

**严重度**: 中

**位置**: `src/storage/bitcask/engine/namespace_mgmt.rs:18-25, 49-55`

**现象**:
```rust
let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
let ns_id = if ns_id > u16::MAX as u64 {
    (ns_id % (u16::MAX as u64 - 1) + 1) as u16  // ← 回绕但不检查碰撞
} else {
    ns_id as u16
};
// ...
self.namespaces.write().insert(ns_id, rt);  // ← 覆盖同 ID 的现有命名空间
```

**后果**:

当 `next_ns_id` 超过 `u16::MAX`（65535）后，ID 通过取模回绕到 1..65535 范围。但代码不检查回绕后的 ID 是否已被现有命名空间占用，直接执行 `namespaces.insert(ns_id, rt)`，这会静默覆盖同 ID 的现有命名空间，导致原命名空间的索引和数据丢失。

---

## B120. VLogManager::clear_all 仅删除当前 segment，遗留已封存 segment 文件

> **状态**: 未修复

**严重度**: 中

**位置**: `src/storage/bitcask/vlog/manager.rs:174-193`

**现象**:
```rust
pub fn clear_all(&self) -> std::io::Result<()> {
    let mut segment = self.active_segment.lock();
    // ...创建新 segment...
    if !self.memory {
        let _ = fs::remove_file(vlog_segment_path(&self.base_path, segment.id));  // ← 仅删除当前 segment
    }
    *segment = new_segment;
    self.sealed_mmaps.lock().clear();  // ← 清空内存缓存但不删磁盘文件
    self.hot_cache.invalidate_all();
    Ok(())
}
```

**后果**:

`clear_all` 仅删除当前活跃 segment 的磁盘文件，但不删除之前已封存的 segment 文件。`sealed_mmaps` 缓存被清空，但对应的 `.vlog` 文件仍留在磁盘上。随着时间推移，这些孤儿文件会不断积累，浪费磁盘空间。

---

## B121. FieldIndexManager::remove_record 不处理 bincode 格式（仅 JSON）

> **状态**: 未修复

**严重度**: 高

**位置**: `src/storage/bitcask/field_index/manager.rs:95-113`

**现象**:
```rust
pub fn remove_record(&mut self, value_json: &[u8], record_ptr: u64) {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(value_json) else {
        return;  // ← bincode 格式直接返回，不执行任何移除！
    };
    // ...仅处理 JSON 格式...
}
```

而 `insert_record` 在同一文件中正确检查格式标识并分发：
```rust
pub fn insert_record(&mut self, value_json: &[u8], record_ptr: u64) {
    if value_json[0] == 1 {
        self.insert_record_bincode(value_json, record_ptr);  // bincode 路径
    } else {
        self.insert_record_json(value_json, record_ptr);     // JSON 路径
    }
}
```

**后果**:

当数据以 bincode 格式（ FORMAT_BINCODE 标识字节 `0x01`）存储时，`remove_record` 调用 `serde_json::from_slice` 必定失败（因为 `0x01` 不是合法 JSON），函数静默返回，不从索引中移除任何条目。这导致字段索引中累积已删除记录的陈旧条目（ghost entries），等值查询会返回已删除的记录指针。

---

## B122. clear_table_impl 是空操作（no-op），静默成功但不清除任何数据

> **状态**: 未修复

**严重度**: 高

**位置**: `src/storage/bitcask_backend/scan/range_scan.rs:43-45`

**现象**:
```rust
pub(crate) fn clear_table_impl(&self, _table: &str) -> PksResult<()> {
    Ok(())  // ← 直接返回成功，不做任何操作！
}
```

**后果**:

调用 `clear_table` 操作后，API 返回成功状态，但表中数据完好无损。调用方（如 `TRUNCATE` 或 `DROP TABLE` 语义的操作）误以为表已清空，继续执行后续逻辑。这会导致数据不一致和难以排查的逻辑错误。

---

## B123. mask_str 对非 ASCII 字符串在特定字节长度下 panic

> **状态**: ✅ 真正修复 — 手机号/身份证掩码改用 char 向量索引，不再按字节切片 UTF-8 字符串

**严重度**: 高

**位置**: `src/executor/field_security.rs:31-36`

**现象**:
```rust
fn mask_str(s: &str) -> String {
    // 手机号：11 位纯数字
    if s.len() == 11 && s.chars().all(|c| c.is_ascii_digit()) {
        return format!("{}****{}", &s[..3], &s[7..]);
    }
    // 身份证：18 位
    if s.len() == 18 && s[..17].chars().all(|c| c.is_ascii_digit()) {
        //                ^^^^^^^^ 字节切片，非字符边界时 panic！
        return format!("{}****{}", &s[..6], &s[14..]);
    }
```

**后果**:

当输入字符串 `s.len()` 恰好等于 11 或 18 字节但包含多字节 UTF-8 字符时（如 6 个中文字符 = 18 字节），`s[..17]` 或 `s[..3]` 等字节切片操作会在非字符边界处 panic。例如：`mask_str("你好世界你好世界你好世界")` （6×3=18 字节）会在 `s[..17]` 处触发 `byte index 17 is not a char boundary` panic，导致整个请求处理线程崩溃。

---

## B124. read_cv_from_slice / read_column_block_from_slice 对空/截断数据 panic

> **状态**: 未修复

**严重度**: 中

**位置**: `src/storage/pax_backend/utils/pax_io_column.rs:112-115, 239-240`

**现象**:
```rust
pub fn read_column_block_from_slice(data: &[u8]) -> io::Result<(ColumnBlock, usize)> {
    let data_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    //                                                                ^^^^^^^^ 无长度检查！

pub fn read_cv_from_slice(data: &[u8]) -> io::Result<(ColumnValue, usize)> {
    match data[0] {  // ← 空切片时 panic！
```

**后果**:

当 PAX 文件损坏或截断时，这些读取函数直接 panic 而非返回 `io::Error`。`read_cv_from_slice` 对空切片访问 `data[0]`，`read_column_block_from_slice` 对不足 4 字节的切片构造数组时越界。`parse_zone_map_from_slice` 在 `data[*pos]` 处同样缺乏边界检查。这些 panic 会导致数据库进程在加载损坏的 PAX 文件时意外终止。

---

## B125. WalReader 内部读取方法对损坏的 WAL 记录 panic

> **状态**: 未修复

**严重度**: 中

**位置**: `src/storage/wal/reader.rs:100-140`

**现象**:
```rust
fn read_u64(&mut self) -> u64 {
    let val = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
    //                                                              ^^^^^^ 无长度检查！
    self.pos += 8;
    val
}

fn read_table_string(&mut self) -> String {
    let table_len = u16::from_le_bytes(
        self.data[self.pos..self.pos + 2].try_into().unwrap(),
    ) as usize;
    self.pos += 2;
    let table = String::from_utf8_lossy(&self.data[self.pos..self.pos + table_len]).to_string();
    //                                        ^^^^^^^ table_len 可能被篡改，导致越界 panic
```

**后果**:

虽然 `read_record_len` 检查了记录整体长度，但记录内部的字段长度（`table_len`、`data_len`）可能被篡改，指向记录边界之外。当 `table_len` 或 `data_len` 超出剩余数据时，`self.data[self.pos..self.pos + table_len]` 切片操作会 panic。在 WAL 恢复场景下，磁盘损坏导致这种 panic 会使数据库无法启动。

---

## B126. WAL maybe_rotate_file 静默覆盖已存在的 .wal.old 文件

> **状态**: 未修复

**严重度**: 中

**位置**: `src/storage/wal/group_commit_batch.rs:161-177`

**现象**:
```rust
fn maybe_rotate_file(...) {
    // ...
    let old_path = wal_path.with_extension("wal.old");
    let _ = std::fs::rename(wal_path, &old_path);  // ← 覆盖已有 .wal.old！
    if let Ok(new_file) = OpenOptions::new().create(true).append(true).open(wal_path) {
        *writer = BufWriter::with_capacity(64 * 1024, new_file);
        *file_size = 0;
    }
}
```

**后果**:

WAL 轮转使用固定文件名 `.wal.old`。如果上一次轮转的 `.wal.old` 尚未被消费（如恢复进程未执行），`rename` 操作会静默覆盖旧文件，导致上一个 WAL 段的数据永久丢失。快速连续轮转时尤其危险。

---

## B127. sm2_decrypt 拒绝空明文密文（最小长度检查过严）

> **状态**: 未修复

**严重度**: 低

**位置**: `src/crypto/sm2/encrypt.rs:60`

**现象**:
```rust
pub fn sm2_decrypt(keypair: &Sm2KeyPair, ciphertext: &[u8]) -> Option<Vec<u8>> {
    if ciphertext.len() < 65 + 32 + 1 { return None; }
    //                        ^^^ 要求至少 1 字节 C2，但空明文时 C2 长度为 0
```

而 `sm2_encrypt` 对空明文生成的密文为 65 + 32 + 0 = 97 字节。

**后果**:

空明文加密产生的密文（97 字节）无法被解密，因为最小长度检查要求 98 字节。虽然空明文加密在实际中少见，但这是一个往返（round-trip）一致性缺陷。

---

## B128. compute_za 的 ENTL 计算对超长 ID 溢出 u16

> **状态**: 未修复

**严重度**: 低

**位置**: `src/crypto/sm2/key.rs:66`

**现象**:
```rust
let entl = ((id.len() * 8) as u16).to_be_bytes();
//          ^^^^^^^^^^^^^^^^^^^^^^ 当 id.len() > 8191 时，id.len() * 8 > 65535，
//                                 as u16 截断高位，ENTL 值错误
```

**后果**:

当用户 ID 超过 8191 字节时，ENTL（ID 的比特长度）的 u16 转换溢出，产生错误的 ZA 哈希值。虽然标准 SM2 ID 通常为 16 字节，但 API 允许任意长度输入，超长 ID 会导致签名/验签使用错误的 ZA，产生不可预测的安全后果。

---

## B129. parse_filter 对非数字 $gt/$gte/$lt/$lte 产生 NaN 过滤器（警告消息误导）

> **状态**: 未修复

**严重度**: 低

**位置**: `src/protocol/filter.rs:146-164`

**现象**:
```rust
if let Some(op) = map.get("$gt") {
    FilterOp::Gt(op.as_f64().unwrap_or_else(|| {
        tracing::warn!("$gt 值不是有效数字，回退为 Eq");  // ← 警告说"回退为 Eq"
        f64::NAN                                          // ← 实际产生 Gt(NaN)！
    }))
}
```

**后果**:

当 `$gt` 等比较运算符的值不是数字（如字符串 `"abc"`）时，警告消息声称"回退为 Eq"，但实际生成的是 `FilterOp::Gt(f64::NAN)`。NaN 与任何值比较都返回 false，因此该过滤器永远不匹配任何行。用户看到"回退为 Eq"的日志后，会期望等值匹配行为，但实际结果是所有行都被过滤掉。

---

## B130. optimize_fasthnsw 邻居选择排序方向错误（保留最远邻居）

> **状态**: ✅ 真正修复 — 已由 B98/B99 同一源码修复覆盖：距离升序保留最近邻，并逐层应用剪枝

**严重度**: 高

**位置**: `src/storage/vector/hnsw/optimize.rs:45-46`

**现象**:
```rust
scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
//                      ^^^^^^^^^^^^^^^^^^^^ 降序排列（远→近）
let pruned: Vec<NodeId> = scored.into_iter().take(m).map(|(nb, _)| nb).collect();
//                                          ^^^^^^^ take(m) 取前 m 个 = 距离最大的 m 个！
```

**后果**:

`optimize_fasthnsw` 对邻居按距离**降序**排列后取前 m 个，结果保留了**距离最远**的 m 个邻居，而非距离最近的。这与 HNSW 邻居选择的基本原则（保留最近邻以提高搜索效率）完全相反。调用此优化方法后，图的搜索质量会严重下降，召回率大幅降低。

此外，应用剪枝时（第53-60行）只修改 `node.neighbors.last_mut()`（最后一层），而非所有超过 m 的层：
```rust
if let Some(last) = node.neighbors.last_mut() {
    if last.len() > m {
        *last = new_neighbors;  // ← 只改最后一层，其他层不变
    }
}
```

---

## B131. GraphVectorIndex LSH 邻近桶搜索逻辑错误（遗漏原始桶+单 bit 翻转）

> **状态**: ✅ 真正修复 — LSH 候选收集包含原始桶，并枚举 Hamming 距离 1/2/3 的组合桶

**严重度**: 中

**位置**: `src/storage/vector/graph_vector.rs:291-299`

**现象**:
```rust
// 注释: 收集同桶和邻近桶的节点（Hamming 距离 ≤ 3 的桶）
for bit_flip in 0..=self.num_hashes.min(3) {
    let neighbor_hash = query_hash ^ (1u64 << bit_flip);
    //                                      ^^^^^^^^^^^^ 只翻转单个 bit
    if let Some(bucket) = self.hash_buckets.get(&neighbor_hash) {
        for &id in bucket {
            candidate_ids.insert(id);
        }
    }
}
```

**后果**:

三个问题：
1. **遗漏原始桶**：循环中没有查询 `query_hash` 本身（同桶节点），大量最近邻被漏掉。
2. **非真正 Hamming ≤3**：只翻转第 0/1/2/3 位（4 种单 bit 翻转），而非 C(8,1)+C(8,2)+C(8,3)=92 种 Hamming 距离 ≤3 的组合。
3. **候选集过小**：实际只检查 4 个桶，远少于注释声称的范围，导致召回率严重不足。

当候选集 `< k*10` 时代码回退到全量扫描（第302-314行），因此不会返回空结果，但 LSH 加速完全失效。

---

## B132. IVF² 分裂阈值整数除法截断（向量数少于聚类数时过度分裂）

> **状态**: ✅ 真正修复 — 已由 B102 同一源码修复覆盖：分裂阈值使用 div_ceil 避免先截断

**严重度**: 低

**位置**: `src/storage/vector/ivf2.rs:128-129`

**现象**:
```rust
if self.centroids.len() < self.config.nlist
    && self.clusters[nearest].len() > self.vectors.len() / self.centroids.len().max(1) * 2
    //                                ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
    //                                整数除法截断
```

**后果**:

当 `vectors.len()` < `centroids.len()` 时，整数除法结果为 0，`0 * 2 = 0`，导致 `clusters[nearest].len() > 0` 恒为真。每次插入新向量都会触发分裂，最终每个向量独占一个聚类，聚类数远超 `nlist` 配置。

例如：`vectors.len()=5, centroids.len()=3` → `5/3*2 = 1*2 = 2`，clusters 长度 >2 即分裂，在数据量小时也偏激进。

---

## B133. PdxBlock::from_vectors 不验证向量维度一致性

> **状态**: 未修复

**严重度**: 低

**位置**: `src/storage/vector/pdx_layout/layout.rs:39-49`

**现象**:
```rust
let d = vectors[0].1.len();  // ← 只取第一个向量的维度
let mut block = Self::new(n, d);
// ...
for (v_idx, (_, vec)) in vectors.iter().enumerate() {
    for (d_idx, &val) in vec.iter().enumerate() {
        block.data[d_idx * n + v_idx] = val;
        //              ^^^^^^^^^^^^ 如果 vec 比 d 长，d_idx 可超出声明的 dimensions
    }
}
```

**后果**:

如果后续向量维度与第一个不一致（长或短），不会报错也不会 panic，但会导致：
- `block.dimensions` 声明为 `d`，但实际数据中有维度 >d 的向量写入
- 列式布局错位：`dimension_slice(d)` 返回的切片中混入了其他维度的数据
- 距离计算结果完全错误（静默数据损坏）

---

## B134. LEANN 搜索声称不存储原始向量，但 rerank 阶段直接使用 node.vector

> **状态**: 未修复

**严重度**: 低

**位置**: `src/storage/vector/hnsw/search_leann.rs:83-101`

**现象**:
```rust
// 注释: 索引大小减少 50x（只存 PQ code + 邻居列表，不存原始向量）
// ...
// 用原始向量精确 rerank
let mut final_results: Vec<(VectorId, f32)> = rerank_candidates.iter()
    .filter_map(|(nid, _)| {
        let node = self.nodes.get(*nid as usize)?.as_ref()?;
        let exact_dist = super::super::distance::distance(query, &node.vector, self.config.metric);
        //                                                            ^^^^^^^^^^^ 直接访问原始向量
        Some((node.id, exact_dist))
    })
    .collect();
```

**后果**:

LEANN 论文的核心设计是"不存储原始向量"以减少索引大小 50x。但当前实现中 `HnswNode` 始终持有 `vector: Vec<f32>` 字段，rerank 阶段直接使用 `node.vector`。因此：
- 声称的"索引大小减少 50x"未实现——原始向量仍常驻内存
- 如果未来真正移除了原始向量（如设为 None 或从外部加载），此 rerank 代码会静默返回空结果（`filter_map` 跳过 None）
- 注释与实现不一致，误导维护者

---

## 统计

| 严重度 | 数量 |
|--------|------|
| **高** | 24 |
| **中** | 66 |
| **低** | 45 |
| **合计** | **135** |

### 修复进度

| 状态 | 初次标记数量 | 初次编号 | 第二次验证 | 第二次验证状态和原因 |
|------|--------------|----------|------------|------------------------|
| **✅ 真正修复** | 74 | B1, B3-B7, B9-B11, B13, B15-B16, B18-B19, B21-B27, B29, B38-B42, B47-B48, B52, B58-B60, B62-B64, B67-B68, B70-B72, B77-B79, B81, B85, B87-B88, B90-B95, B98-B103, B105-B108, B112-B113, B116, B118, B121-B123, B127, B130-B132 | **40 项确认真正修复** | 第二次逐行源码复核后，仅行为真实变化且调用链成立的条目保留为真正修复：B4-B7, B9-B11, B15-B16, B18-B19, B21-B22, B24-B27, B29, B40-B41, B52, B58-B60, B63-B64, B68, B71-B72, B78-B79, B85, B87, B95, B98-B102, B105 |
| **⚠️ 部分修复** | 1 | B129（仅修正误导性警告消息，代码行为未变） | **5 项部分修复** | B13/B23/B42/B62/B121 有改善但根因未完全消除，详见“第二次验证明细” |
| **❌ 误标/未修复** | 0 | 初次未单独列出 | **23 项误标为已修复** | B1/B3/B38/B39/B47/B48/B67/B70/B77/B81/B88/B90-B94/B103/B106-B108/B116/B118/B122 仍可在源码中复现原问题，不得计入真正修复 |
| **❌ 已过时** | 1 | B30 (A38 已修复) | **1 项已过时** | B30 仍按 A38 已修复处理 |
| **✅ 交叉验证完成** | 134 | B1-B134（全部与源码对照验证） | **第二次验证覆盖争议项** | 第二次验证重点覆盖初次标记为已修复但存在疑点的条目，并由两个独立验证者复核 |
| **未修复** | 58 | B2, B8, B12, B14, B17, B20, B28, B31-B37, B43-B46, B49-B51, B53-B57, B61, B65-B66, B69, B73-B76, B80, B82-B84, B86, B89, B96-B97, B104, B109-B111, B114-B115, B117, B119-B120, B124-B126, B128, B133-B134 | **维持未修复 + 追加误标项** | 初次未修复列表保持；第二次验证发现的误标项不得再计入真正修复 |

> **验证方法**: cargo check --lib 零错误，cargo test --lib 通过
>
> **第二次验证说明**: 第二次验证不替代编译/测试结果，而是针对“是否可以标记为真正修复”做源码行为级复核。判定标准按铁律八/九执行：仅日志、注释、模拟返回、仍保留原错误路径、仅局部绕开风险，均不得计入真正修复。

### 第二次验证明细（2026-06-15）

| 编号 | 初次状态 | 第二次验证 | 原因 |
|------|----------|------------|------|
| B1 | ✅ 真正修复 | ❌ 未修复 | `call_http` 仍只返回 `status: called`，没有真实 HTTP 请求。 |
| B3 | ✅ 真正修复 | ❌ 未修复 | webhook/trigger/notify/script 仍为模拟模式，未执行真实外部动作。 |
| B13 | ✅ 真正修复 | ⚠️ 部分修复 | 未知 operation 只新增 warning，仍映射为 `Select`。 |
| B23 | ✅ 真正修复 | ⚠️ 部分修复 | 已减少重复 JOIN，但仍用字符串指纹去重，性能/正确性隐患未根除。 |
| B38 | ✅ 真正修复 | ❌ 未修复 | columnar filter 仍无 `$neq`，未知操作符落入 `_ => false`。 |
| B39 | ✅ 真正修复 | ❌ 未修复 | columnar insert 仍未按 `ColumnarSchema` 校验类型。 |
| B42 | ✅ 真正修复 | ⚠️ 部分修复 | 解压失败已记录 warning，但仍返回原始字节，调用方无法识别失败。 |
| B47 | ✅ 真正修复 | ❌ 未修复 | ALT-Index build 仍无 entries 数量上限。 |
| B48 | ✅ 真正修复 | ❌ 未修复 | TextDedupIndex 检测重复后仍插入新 sketch。 |
| B52 | ✅ 真正修复 | ✅ 保留真修复/问题描述已不适用 | 当前非数值类型返回 `Equal` 保守不裁剪；原“Bool/Null unwrap_or(0.0)”描述与源码不符。 |
| B62 | ✅ 真正修复 | ⚠️ 部分修复 | 找到目标后已 `return true`，但删除仍需线性扫描倒排列表直到命中。 |
| B67 | ✅ 真正修复 | ❌ 未修复 | direct scan 仍使用 `ptr::write` 和 `set_len`。 |
| B70 | ✅ 真正修复 | ❌ 未修复 | JSON fallback 反序列化仍硬编码 `key: 0`。 |
| B77 | ✅ 真正修复 | ❌ 未修复 | PAX string 长度仍 `as u16`，超长会截断。 |
| B81 | ✅ 真正修复 | ❌ 未修复 | BM25 删除文档仍未扣减 `total_doc_len`。 |
| B88 | ✅ 真正修复 | ❌ 未修复 | bitcask encode 仍依赖 `debug_assert!`，release 下长度会截断。 |
| B90 | ✅ 真正修复 | ❌ 未修复 | TurboQuant rotation 仍未生成正交矩阵。 |
| B91 | ✅ 真正修复 | ❌ 未修复 | GNN `run_gnn` 仍为 `num_layers * layers.len()` 次消息传递。 |
| B92 | ✅ 真正修复 | ❌ 未修复 | DIGRA `rebuild_for_range` 仍只清标志，无图重构逻辑。 |
| B93 | ✅ 真正修复 | ❌ 未修复 | RL-RAG RNG 仍使用 `static mut` + `unsafe`，线程不安全。 |
| B94 | ✅ 真正修复 | ❌ 未修复 | CompressedIdIter 仍先返回 current 再读取 delta，off-by-one 未修。 |
| B103 | ✅ 真正修复 | ❌ 未修复 | Permission 枚举顺序仍反转，权限比较仍 `as u8 >= required as u8`。 |
| B106 | ✅ 真正修复 | ❌ 未修复 | Aeris `pred_high` 转 `usize` 前仍未 clamp，负值回绕风险仍在。 |
| B107 | ✅ 真正修复 | ❌ 未修复 | QuotientFilter delete 仍直接清槽，不后移 shifted 元素。 |
| B108 | ✅ 真正修复 | ❌ 未修复 | DirtyBitmap 仍为单个 `AtomicU64`，64 列后仍失效。 |
| B116 | ✅ 真正修复 | ❌ 未修复 | `iter_entries` 收集 entries 后仍返回 `Vec::new()`。 |
| B118 | ✅ 真正修复 | ❌ 未修复 | DirectIndex 未命中仍直接 `Ok(None)`，不回退 hash index。 |
| B121 | ✅ 真正修复 | ⚠️ 部分修复 | `remove_record` 本身仍不处理 bincode；部分主路径可通过 `remove_by_ptr` 绕开风险。 |
| B122 | ✅ 真正修复 | ❌ 未修复 | `clear_table_impl` 仍是 no-op，直接 `Ok(())`。 |

> **第二次验证范围限制**: 本表覆盖本次二验实际复核的争议项。第八批新增的 B112/B113/B123/B127/B130/B131/B132 尚未在本轮二验中逐项展开，不应仅凭初次标记自动视为已二次确认。

### 第四批已修复项汇总（2026-06-15）

> 严格遵守铁律八/九：仅行为真实变化且测试通过的项标为真正修复

| 编号 | 严重度 | 文件 | 修复内容 | 修复程度 |
|------|--------|------|----------|----------|
| B39 | 中 | executor/columnar_ops/columnar_write.rs | columnar_insert 按 ColumnarSchema 校验类型，类型不匹配返回 ValidationError | ✅ 真正修复 |
| B40 | 中 | executor/dispatch_post.rs | 交叉验证幂等缓存写入前已有 retain 清理过期项 | ✅ 真正修复 |
| B47 | 低 | executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs | ALT-Index build 增加 entries 数量上限，超限返回 CapacityExceeded | ✅ 真正修复 |
| B48 | 中 | storage/text_dedup.rs | 重复文本不再写入新 sketch，并补充 len 不增长测试 | ✅ 真正修复 |
| B67 | 中 | storage/bitcask_backend/scan/basic_scan.rs | scan_impl direct 路径移除 unsafe ptr::write/set_len，改用安全 Vec::push | ✅ 真正修复 |

### 第八批已修复项汇总（2026-06-15）

> B128 未计入：简单截断 ENTL 不符合 SM2 标准，已避免假修复

| 编号 | 严重度 | 文件 | 修复内容 | 修复程度 |
|------|--------|------|----------|----------|
| B112 | 中 | storage/saga/executor.rs | SagaResult.step_results 合并补偿步骤结果，total_steps 与结果长度一致 | ✅ 真正修复 |
| B113 | 低 | cache/result_cache.rs | TABLE_FP_MAPPING 写入前去重，避免重复指纹无限增长 | ✅ 真正修复 |
| B123 | 高 | executor/field_security.rs | 手机号/身份证掩码改用 char 索引，避免 UTF-8 字节切片 panic | ✅ 真正修复 |
| B127 | 低 | crypto/sm2/encrypt.rs | SM2 解密最小长度允许空 C2，支持空明文 round-trip | ✅ 真正修复 |
| B130 | 高 | storage/vector/hnsw/optimize.rs | 由 B98/B99 同源修复覆盖：保留最近邻并逐层应用剪枝 | ✅ 真正修复 |
| B131 | 中 | storage/vector/graph_vector.rs | LSH 候选收集加入原始桶，并枚举 Hamming 距离 1/2/3 桶 | ✅ 真正修复 |
| B132 | 低 | storage/vector/ivf2.rs | 由 B102 同源修复覆盖：分裂阈值使用 div_ceil | ✅ 真正修复 |

### 第七批已修复项汇总（2026-06-15）

> 仅记录通过 `cargo check --lib` 与 `cargo test --lib` 验证的行为级修复；B98-B100 为纠正文档已标修复但源码半落地的问题

| 编号 | 严重度 | 文件 | 修复内容 | 修复程度 |
|------|--------|------|----------|----------|
| B87 | 低 | mcp/server/tools_route.rs | KG 三元组路由改为需要显式 `kg: true` 或 `_type: "triple"`，普通 `subject` 字段不再误路由 | ✅ 真正修复 |
| B95 | 中 | storage/vector/hnsw/search_leann.rs | rerank 候选按 PQ 距离升序排序后截断 top-K*2 | ✅ 真正修复 |
| B98 | 高 | storage/vector/hnsw/optimize.rs | FastHNSW 剪枝改为保留最近邻居 | ✅ 真正修复 |
| B99 | 中 | storage/vector/hnsw/optimize.rs | FastHNSW 剪枝结果携带 layer_idx 并逐层应用 | ✅ 真正修复 |
| B100 | 中 | storage/vector/hnsw/optimize.rs | Revisiting PG 每层应用自己的剪枝结果 | ✅ 真正修复 |
| B101 | 中 | storage/vector/graph_vector.rs | 图遍历改为 VecDeque BFS | ✅ 真正修复 |
| B102 | 低 | storage/vector/ivf2.rs | IVF² 分裂阈值改为 div_ceil，避免整数除法先截断 | ✅ 真正修复 |
| B105 | 低 | storage/vector/gptuner.rs | history 改为 VecDeque，淘汰旧记录使用 pop_front | ✅ 真正修复 |
| - | 编译修复 | storage/vector/store/core.rs, storage/bitcask_backend/secure.rs | 补齐 new_featured 实际启用优化组件的方法，修复 secure provider trait object 转换 | ✅ 真正修复 |

### 第六批已修复项汇总（2026-06-15）

> 旧 `src/executor/paper_ops.rs` 已按项目规则重命名为 `src/executor/paper_ops_legacy_backup.rs`，新增 `src/executor/paper_ops/` 目录作为正式模块

| 编号 | 严重度 | 文件 | 修复内容 | 修复程度 |
|------|--------|------|----------|----------|
| B71 | 中 | storage/bitcask/index/hash_index_write.rs | key_verifier 返回 None 时不再向 overflow 插入空 key，改为覆盖当前 slot | ✅ 真正修复 |
| B72 | 中 | storage/bitcask/vlog/segment.rs | VLogSegment::append 写入后 sync_data，保证返回 offset 前落盘 | ✅ 真正修复 |
| B78 | 低 | protocol/audit_log.rs | 交叉验证当前已先全量扫描再过滤并 truncate，不会遗漏稀疏表记录 | ✅ 交叉验证已修复 |
| B79 | 中 | storage/bitcask_backend/utils.rs | extract_field_from_json 改用 serde_json 顶层字段解析 | ✅ 真正修复 |
| B85 | 低 | storage/pax_backend/pax_table_write.rs | Aeris block 范围改用 keys 全量 min/max | ✅ 真正修复 |

### 第五批已修复项汇总（2026-06-15）

> 仅记录行为真实变化项；B62 为源码交叉验证已满足修复条件

| 编号 | 严重度 | 文件 | 修复内容 | 修复程度 |
|------|--------|------|----------|----------|
| B58 | 中 | storage/vector/hnsw/search.rs | Ada-ef 从前 50 节点采样改为按存活节点均匀抽样 | ✅ 真正修复 |
| B59 | 低 | storage/vector/hnsw/search.rs | search_filtered 使用 Ada-ef，过滤命中不足时扩大 ef 重试 | ✅ 真正修复 |
| B60 | 中 | storage/vector/hnsw/insert.rs | 删除节点时清理 compressed_neighbor_cache 自身条目与反向引用 | ✅ 真正修复 |
| B62 | 中 | storage/vector/ivf_pq/core.rs | 交叉验证当前 remove 找到目标列表后立即 return，不再继续扫描 | ✅ 交叉验证已修复 |
| B63 | 中 | storage/vector/ivf_pq/search.rs | Tribase 阈值改为维护 k 大小距离集合，避免候选全量 clone+sort | ✅ 真正修复 |
| B64 | 中 | storage/vector/store/search.rs | Bloom Filter 未命中不再直接返回空结果，继续 HNSW 搜索避免漏召回 | ✅ 真正修复 |
| B68 | 中 | storage/bitcask_backend/scan/filtered_scan.rs | FieldIndex 命中后按候选 key 读取并精确过滤，不再丢弃候选集 | ✅ 真正修复 |

### 已修复项汇总（2026-06-15）

| 编号 | 严重度 | 文件 | 修复内容 |
|------|--------|------|----------|
| B4 | 中 | executor/kg_ops.rs | 单个三元组仅在无 entries 时添加 |
| B5 | 中 | executor/kg_ops.rs | query 改用 read() + query_immutable() |
| B6 | 中 | protocol/filter.rs | 移除 Object 分支内 as_array() 死代码 |
| B7 | 中 | protocol/filter.rs | 数值运算符解析失败返回 NaN + warning |
| B9 | 高 | executor/compound/join.rs | $or JOIN 从 N 次降为 1 次 |
| B10 | 高 | executor/field_security.rs | 邮箱分支改用 chars().next() 避免 panic |
| B11 | 中 | executor/pipeline/parallel.rs + serial.rs | max_attempts.max(1) 防御 |
| B13 | 中 | executor/pipeline/saga_ops.rs | 未知操作记录 tracing::warn |
| B15 | 低 | executor/compound/helpers.rs | Contains 增加数组元素检查 |
| B16 | 低 | executor/compound/single_table.rs + join.rs | 缺失字段排在最后 |
| B18 | 低 | protocol/audit_log.rs | 扫描全部条目再过滤 |
| B19 | 中 | protocol/validate.rs | 添加 16MB data 大小限制 |
| B21 | 低 | executor/pipeline/serial.rs + parallel.rs | 添加 100 步上限 |
| B22 | 中 | executor/dispatch.rs | 向量操作不再跳过表校验 |
| B23 | 中 | executor/compound/join.rs | 指纹预计算 + seen_fps 去重 |
| B24 | 低 | executor/graph_ops.rs | weight 溢出检查 |
| B25 | 低 | protocol/filter.rs | $between 缺参数回退为 Eq |
| B26 | 低 | protocol/filter.rs | 32 层递归深度限制 |
| B27 | 中 | executor/compound/single_table.rs | $or matched_keys 去重 |
| B29 | 低 | executor/field_security.rs | domain 长度检查 |

### 按模块分组

| 模块 | 问题 | 说明 |
|------|------|------|
| **executor/call.rs** | B1, B2 | Call 操作全是假实现 |
| **executor/actuate.rs** | B3 | Webhook/Notify/Script 全假 |
| **executor/kg_ops.rs** | B4, B5 | 双重计数 + 写锁读用 |
| **executor/kg_reasoning.rs** | B36 | 所有 KG 操作用写锁 |
| **executor/field_security.rs** | B10, B29 | UTF-8 panic + 邮箱掩码问题 |
| **executor/compound/** | B8, B9, B15, B16, B23, B27 | $or N+1 查询 + JOIN 重复 + 去重缺失 |
| **executor/pipeline/** | B11, B12, B13, B20, B21, **B41** | panic + 条件失效 + 补偿断裂 + 假并行 |
| **executor/backup_ops.rs** | B14, B17 | 恢复不完整 |
| **executor/dispatch.rs** | B22, B40 | 表校验跳过 + 缓存泄漏 |
| **executor/paper_ops.rs** | B37 | 向量合并双扫描 |
| **executor/graph_rag.rs** | B33, B34 | 双重抽取 + 写锁 |
| **executor/diskann_ops.rs** | B35 | 写锁搜索 |
| **executor/vector_ops/text_hybrid_ops.rs** | B31, B32 | 写锁搜索 |
| **executor/columnar_ops/** | B38, B39 | 缺失操作符 + 类型不检查 |
| **executor/dedup_*/dedup_ops.rs** | B48 | 重复文本不入索引 |
| **executor/dedup_*/graph_altindex*.rs** | B47 | 无上限 |
| **protocol/filter.rs** | B6, B7, B25, B26 | 解析死代码 + 默认值 + 无限递归 |
| **protocol/validate.rs** | B19 | 不验证 data 大小 |
| **protocol/audit_log.rs** | B18 | 过滤逻辑不完整 |
| **entity/schema.rs** | B28 | JSON vs bincode |
| **executor/graph_ops.rs** | B24 | 浮点截断 |
| **storage/value_compress.rs** | B42 | 解压失败静默 |
| **storage/sm4_encrypt.rs** | B43 | 随机源无 Fallback |
| **storage/observer.rs** | B44 | 队列泄漏 |
| **storage/aeris_filter.rs** | B46 | 候选块遗漏 |
| **storage/region/zone_map.rs** | B52 | 非数值 unwrap_or(0.0) |
| **storage/tiered_store/** | B53 | LRU O(n) |
| **storage/wal/** | B54 | 文件大小估算不准 |
| **crypto/sm9/pairing.rs** | B49 | tate_pairing 恒返回 1 |
| **crypto/sm9/sign.rs** | B56 | batch_verify 预计算浪费 |
| **crypto/big_int/u512_div.rs** | B50, B51 | div_rem carry 回绕（死代码） |
| **crypto/field/fp12.rs** | B55 | Fp6*v 映射待验证 |
| **protocol/audit_log.rs** | B18 | 过滤逻辑不完整 |
| **entity/schema.rs** | B28 | JSON vs bincode |
| **executor/graph_ops.rs** | B24 | 浮点截断 |
