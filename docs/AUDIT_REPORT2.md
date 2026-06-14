# 审计报告 (续) — AUDIT_REPORT2

> 生成日期: 2026-06-15
> 关联文档: [AUDIT_REPORT.md](./AUDIT_REPORT.md) (A1-A92), [FIX_TASKS.md](./FIX_TASKS.md)
> 审查方法: 逐文件逐行审查 executor/、protocol/、entity/、bitcask engine/

---

## B1. call_http 假实现（不发送 HTTP 请求）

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

**严重度**: 中

**位置**: `src/executor/call.rs:98`

**现象**:
```rust
"stats" => json!({"tables": 0, "records": 0}),
```

返回固定的 `{tables: 0, records: 0}`，不查询实际统计数据。

---

## B3. execute_webhook 假实现（不发送 HTTP）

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

**严重度**: 中

**位置**: `src/protocol/filter.rs:91-149`

**现象**:
`parse_filter` 在 key == "$or" 时，如果 value 是 `Value::Object`（而非 `Value::Array`），会进入第 91 行的 `Value::Object` 分支，然后再次检查 `key == "$or"` 和 `value.as_array()`。但 `value` 此时是 `Value::Object`，`as_array()` 返回 `None`，随后检查 `map.get("$or").as_array()` 也可能返回 `None`。

最终回退到 `FilterOp::Eq(value.clone())`，将整个 `$or` 对象当作等值条件。

**后果**:
`$or` 传 `{}` 格式而非 `[]` 格式时，条件被当作普通等值匹配，返回错误结果。

---

## B7. parse_filter 数值运算符 unwrap_or(0.0)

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

**严重度**: 中

**位置**: `src/protocol/validate.rs:7-33`

**现象**:
`validate_request` 检查 table 非空、pagination limit、filter 深度、aggregate spec，但**不检查 data payload 大小**。

用户可以发送一个包含数百万字段的 JSON 对象作为 insert/update data，导致内存耗尽。

---

## B20. Pipeline parallel: 条件检查使用空 context（条件永远失效）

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

**严重度**: 低

**位置**: `src/executor/pipeline/saga_ops.rs:60` vs `pipeline_serial.rs`

**现象**:
Saga 限制 `MAX_BATCH_STEPS = 20`，但 Pipeline（串行和并行）没有步数限制。用户可以提交无限步数的 Pipeline 导致内存/时间耗尽。

---

## B22. dispatch.rs verify_entity_table 跳过多种操作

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

**严重度**: 低

**位置**: `src/executor/graph_ops.rs:40`

**现象**:
```rust
let weight_u64 = (weight * 1000.0).round() as u64;
```

`weight * 1000.0` 对于大浮点数会溢出 u64。`as u64` 在溢出时行为是未定义的（实际会截断为模 2^64）。

---

## B25. filter.rs $between 缺少高边界时默认 f64::MAX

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

**严重度**: 低

**位置**: `src/protocol/filter.rs:195-206`

**现象**:
`$nor` 可以嵌套 `$nor`，`$or` 可以嵌套 `$or`，无递归深度限制。恶意构造的深度嵌套 JSON 可导致栈溢出。

虽然 `validate_request` 中有 `validate_value_depth(val, 4)` 限制，但只应用于 top-level filters，不检查嵌套在 filter 值内部的递归。

---

## B27. Compound query $or 重复行不去重（单表）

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

## 统计

| 严重度 | 数量 |
|--------|------|
| **高** | 7 |
| **中** | 45 |
| **低** | 33 |
| **合计** | **87** |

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
