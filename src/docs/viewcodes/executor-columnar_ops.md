# executor/columnar_ops/ 审计报告

**审计日期**: 2026-08-07  
**审计范围**: 4 文件（mod.rs, columnar_read.rs, columnar_write.rs, columnar_join.rs）  
**总行数**: ~530 行  
**审计方法**: AUDIT-SOP §3 全量源码阅读 + grep 交叉引用

## 发现汇总

| 严重度 | 数量 | 类别 |
|---|---|---|
| 🔴 | 0 | — |
| 🟠 | 2 | 逻辑错误(2) |
| 🟡 | 5 | 逻辑错误(1) / 错误处理(1) / 类型混淆(1) / 静默失败(2) |
| ⚪ | 2 | 死代码(1) / 逻辑错误(1) |

---

## 🟠 发现

### 🟠-1 非空列被省略的 JSON 字段静默变为 NULL（columnar_write.rs:117-152）

**Category**: Logic bug / Type confusion

`execute_columnar_insert` 只遍历 JSON row 中存在的 key（`for (k, v) in map`）。schema 中定义但 JSON 中省略的列不会进入类型检查。随后 `insert_row`（table.rs:100-109）对所有缺失列执行 `row.get(&col.name).cloned().unwrap_or(ColumnValue::Null)`，**忽略 `nullable: false` 约束**。非空列仅因插入 payload 未包含该字段即被静默设为 NULL，违反 schema 约束。

**Fix**: 在 `for (k, v) in map` 后，对 schema 中所有列做完整性检查：缺失且 `!nullable` 的列返回错误。

---

### 🟠-2 空列名被接受（columnar_write.rs:34-38）

**Category**: Logic bug

`execute_columnar_create` 对 `"name"` 字段使用 `unwrap_or("")`。缺失或非字符串 name 变为空字符串并推入 `ColumnDef`，无进一步校验。空名列在 `ColumnarTable::new` 的 HashMap 中可产生混淆的重复名行为（多个空名 ColumnDef 坍缩为同一列向量）。

**Fix**: 校验 name 非空且不包含控制字符。

---

## 🟡 发现

### 🟡-1 类型不匹配返回 Ok 而非 Err（columnar_write.rs:137-148）

**Category**: Inconsistent error handling / Error swallowing

类型不匹配时返回 `Ok(DsqpResponse { status: "error", error: Some(...), ... })` 而非 `Err(...)`。调用方（dispatch.rs）使用 `?` + `r.error.is_none()` 判断成功/失败，metrics 层会记录失败，但错误未通过正常 `Result` 错误路径传播，控制流含糊。

**Fix**: 统一为 `Err(PksError::ValidationError(...))`，让调用方决定响应格式。

---

### 🟡-2 类型检查 catch-all `_ => true`（columnar_write.rs:124-134）

**Category**: Type confusion

类型匹配 arm 覆盖 Null/I64/F64/Str/Bool 后 `_ => true`。当前 `json_to_column_value` 只产生这 5 种变体，catch-all 不可达。但如果未来扩展 `json_to_column_value` 产生 `I32`/`Decimal128`/`Bytes` 等新变体，catch-all 将绕过类型检查接受任意值。

**Fix**: 将 catch-all 改为 `_ => false`（防御性默认拒绝）。

---

### 🟡-3 未知列扫描静默返回空（columnar_read.rs:23-38, 64-101, 120-157）

**Category**: Silent failure

`execute_columnar_scan` / `aggregate` / `filter` 均未校验 `col_name` 是否存在于 schema。存储层对未知列返回空结果，executor 包装为 `{status:"success", data:[], total:0}`。调用方无法区分"列不存在"与"表为空"。

**Fix**: 扫描前校验 `schema.has_column(col_name)`，不存在时返回 `TableNotFound` 错误。

---

### 🟡-4 过滤值类型不支持时静默为 NULL（columnar_read.rs:142-155）

**Category**: Logic bug

`filter_value` 转 `ColumnValue` 时，非 Number/String/Bool 的 JSON Value（Array/Object）落入 `ColumnValue::Null`。比较时 NULL 匹配任何值，用户得到 `matched_count: 0` 且无错误提示，掩盖了输入类型错误。

**Fix**: 对 Array/Object 类型返回 `Err(PksError::ValidationError(...))`。

---

## ⚪ 发现

### ⚪-1 死代码：3 个 columnar_hash_join 函数（columnar_join.rs:19, 39, 57）

**Category**: Dead code

`columnar_hash_join_i64` / `columnar_hash_join_str` / `columnar_left_hash_join_i64` 三个 `pub fn` 全仓库无生产代码调用（grep 确认仅 tests/ 引用）。`mod.rs` 注释称 `pub mod` 供集成测试导入，但函数未加 `#[allow(dead_code)]`。

**Fix**: 加 `#[allow(dead_code)]` 或降级为 `pub(crate)` 供测试使用。

---

### ⚪-2 usize::MAX 作为 NULL 标记潜在 panic（columnar_join.rs:73）

**Category**: Logic bug

`columnar_left_hash_join_i64` 对未匹配左行返回 `(l_idx, usize::MAX)` 作为 right_idx 哨兵。若消费方未检查直接用作 vector index 会 panic。当前为死代码仅测试引用，但是潜在风险。

**Fix**: 使用 `Option<usize>` 替代哨兵值，或在使用处加 `if right_idx == usize::MAX { continue; }`。

---

## 接线验证

| 方法 | dispatch 接线 | 状态 |
|---|---|---|
| execute_columnar_create | dispatch.rs:352 | ✅ |
| execute_columnar_insert | dispatch.rs:353 | ✅ |
| execute_columnar_scan | dispatch.rs:354 | ✅ |
| execute_columnar_aggregate | dispatch.rs:355 | ✅ |
| execute_columnar_filter | dispatch.rs:356 | ✅ |
