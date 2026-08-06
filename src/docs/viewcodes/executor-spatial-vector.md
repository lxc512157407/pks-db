# executor/spatial_ops/ + executor/vector_ops/ 审计报告

**审计日期**: 2026-08-07  
**审计范围**: 7 文件（spatial_ops/mod.rs+ops.rs, vector_ops/mod.rs+search_ops.rs+index_ops.rs+text_hybrid_ops.rs+search_ops_helpers.rs）  
**总行数**: ~650 行  
**审计方法**: AUDIT-SOP §3 全量源码阅读 + grep 交叉引用

## 发现汇总

| 严重度 | 数量 | 类别 |
|---|---|---|
| 🔴 | 0 | — |
| 🟠 | 2 | 逻辑错误(2) |
| 🟡 | 4 | 输入验证(3) / 逻辑错误(1) |
| ⚪ | 2 | 逻辑错误(1) / 边界检查(1) |

---

## 🟠 发现

### 🟠-1 混合 Point/Rect 列导致 Rect 数据静默丢失

**文件**: `src/executor/spatial_ops/ops.rs:262-279`  
**Category**: Logic bug

`extract_spatial_column` 使用**共享的** `row_ids` 向量同时收集 Point 和 Rect 的 row_id：
```rust
for (i, val) in values.into_iter().enumerate() {
    match val {
        ColumnValue::Point(x, y) => {
            points.push([x, y]);
            row_ids.push(i as u64);      // ← points 和 rects 共享 row_ids
        }
        ColumnValue::Rect(...) => {
            rects.push([xmin, ymin, xmax, ymax]);
            row_ids.push(i as u64);      // ← 同一个 row_ids
        }
    }
}
```

当列同时包含 Point 和 Rect 时，`row_ids.len()` > `points.len()`。后续 `build_from_points`（仅用于 Point）对 `points` 和 `row_ids` 做 `zip`，**多余的行 ID（Rect 对应的）被静默截断**。Debug build 下 `build_str.rs:75-79` 的 `debug_assert_eq!` 会 panic；Release build 下 Rect 数据丢失且无任何提示。

**Fix**: 拆分 `row_ids` 为 `point_ids` 和 `rect_ids`，在混合列场景明确报错或构建两个独立索引。

---

### 🟠-2 `top_k = 0` 产生 NaN recall 毒化 RL 状态

**文件**: `src/executor/vector_ops/search_ops.rs:57, 176-183`  
**Category**: Logic bug

```rust
let k = req.top_k.unwrap_or(10);  // ← k 可为 0
// ...
let recall = (results.len() as f32 / k as f32).min(1.0);  // ← 0/0 = NaN
transql.feedback_params(intent, recall, ...);  // ← NaN 进入 RL 参数更新
```

`validate_request` 不约束 `top_k > 0`，项目自身边界测试（`protocol_boundary_bug_hunt_tests.rs:57-70`）断言 `top_k = 0` 合法。`0/0 = NaN` 经 `transql.feedback_params` 毒化 RL 的 UCB1 参数更新，后续搜索参数选择可能被破坏。

**Fix**: 入口处 `let k = req.top_k.unwrap_or(10).max(1);` 或在 `validate_request` 中拒绝 `top_k = 0`。

---

## 🟡 发现

### 🟡-1 查询向量未校验 NaN/Infinity

**文件**: `src/executor/vector_ops/search_ops.rs:31-35, 93`  
**Category**: Input validation

`req.vector_normalized` / `req.vector` 未检查 `f32::NAN` 或 `f32::INFINITY`。`query_norm`（L93）对 NaN 元素返回 NaN， propagated 到 `QueryFeatures` 和 `transql.classify_query`。MIPS 路径（`hnsw/search_mips.rs:63`）的 `query_norm < 1e-10` 对 NaN 为 false，搜索继续使用无效查询而非提前返回。

**Fix**: 提取 query 后立即校验：
```rust
if query.iter().any(|x| !x.is_finite()) {
    return Err(PksError::ValidationError("query vector contains NaN or Infinity".into()));
}
```

---

### 🟡-2 `top_k` / `rrf_k` 无上界（OOM 风险）

**文件**: `src/executor/vector_ops/search_ops.rs:57` + `text_hybrid_ops.rs:27, 91-92`  
**Category**: Unbounded allocations

`req.top_k` 和 `req.rrf_k` 被接受无上界。对比 `spatial_ops/ops.rs:190` 使用 `.min(1000)` 钳制。`top_k: Some(u64::MAX)` 产生 `k = usize::MAX`，下游 `idx.search(query, k * 3)`（`text_hybrid_ops.rs:138`）或 expansion 逻辑（`search_ops.rs:131`）尝试与 `k` 成正比的分配，导致 OOM。`rrf_k`（`text_hybrid_ops.rs:92`）同理。

**Fix**: 引入共享常量 `MAX_TOP_K = 1_000_000`（与 `protocol/validate.rs` 绝对分页上限一致），在向量/文本搜索入口钳制 `top_k` / `rrf_k`。

---

### 🟡-3 非 UTF-8 元数据被折叠为空字符串

**文件**: `src/executor/vector_ops/search_ops_helpers.rs:30`  
**Category**: Logic bug

```rust
let actual_str = std::str::from_utf8(actual).unwrap_or("");
```

二进制元数据包含非 UTF-8 字节时，`from_utf8` 失败并折叠为 `""`。用户过滤器 `{ "key": "" }` 会匹配任意非 UTF-8 值，产生假阳性命中。

**Fix**: 对 `filters` 中存在的 key，`from_utf8` 失败时返回 `false`（不匹配）。

---

## ⚪ 发现

### ⚪-1 `extract_spatial_column` 无法区分"列不存在"与"列为空"

**文件**: `src/executor/spatial_ops/ops.rs:250-255`  
**Category**: Inconsistent error handling

`scan_column` 对不存在和存在但为空均返回 `vec![]`。`extract_spatial_column` 两者统一返回 `ValidationError("列 {}.{} 为空或不存在")`，调用方无法区分列名拼写错误与空表。

**Fix**: 使用 `table_ref.has_column(col_name)` 区分两种情况。

---

### ⚪-2 空查询向量被接受

**文件**: `src/executor/vector_ops/search_ops.rs:39`  
**Category**: Missing bounds check

```rust
if query.len() > MAX_VECTOR_DIM { ... }  // 只检查上界，不检查下界
```

零长向量通过检查并传入 `execute_search_dispatch` → `store.search_cached(query, k)`。大多数 HNSW 实现对空查询返回空结果，但无明确契约。

**Fix**: 增加 `if query.is_empty() { return Err(...); }`。

---

## 接线验证

| 方法 | dispatch 接线 | 状态 |
|---|---|---|
| execute_spatial_build_index | dispatch.rs:309 | ✅ |
| execute_spatial_search | dispatch.rs:310 | ✅ |
| execute_spatial_knn | dispatch.rs:311 | ✅ |
| execute_vector_search | dispatch.rs:285 | ✅ |
| execute_text_search | dispatch.rs:288 | ✅ |
| execute_hybrid_search | dispatch.rs:292 | ✅ |
| execute_vector_compact | dispatch.rs:295 | ✅ |
| execute_vector_stats | dispatch.rs:298 | ✅ |
| index_vector_if_present | insert.rs:146, utils.rs:144 | ✅ |
| build_search_results_public | vector_search.rs:54 | ✅ |
