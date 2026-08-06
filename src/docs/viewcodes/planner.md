# storage/planner 审核报告

审核日期: 2026-08-07
模块: `src/storage/planner/` (3 生产文件 + 4 测试文件，~630L)

## 模块概览

查询规划器：将 DSQP 请求编译为 `QueryPlan`（FastPath + JOIN + ZoneMap裁剪 + 索引字段）。
由 `executor/select.rs` 的 `build_query_plan()` 调用。

| 文件 | 行数 | 职责 |
|------|------|------|
| mod.rs | 26 | 模块声明 + 重导出 |
| types.rs | 40 | `QueryPlan` + `JoinStep` + `IndexLookupResult` |
| planner_core.rs | 427 | `QueryPlanner` 主逻辑 + 2 单元测试 |
| tests_basic.rs | ~140L | 7 基础场景测试 |
| tests_advanced.rs | ~180L | 5 高级场景测试 |
| tests_edge_cases.rs | ~210L | 6 边界测试 |
| tests_zone_cache.rs | ~160L | 5 ZoneMap裁剪测试 |

## 🔴 发现

无。

## 🟠 发现

### 🟠-1: `plan.candidate_regions` 计算后未被扫描路径消费

**文件**: `planner_core.rs` + `executor/select.rs`
**行号**: `planner_core.rs:49` (计算) / `select.rs:100` (仅日志) / `select.rs:184-207` (扫描路径)
**严重程度**: 🟠 Medium
**状态**: ⏭️ 未修复（架构限制，低风险）

**问题**:
`QueryPlanner::plan()` 计算 `candidate_regions`：

```rust
// planner_core.rs:49
let candidate_regions = self.prune_regions(req, region_mgr);
```

并在 `select.rs` 中记录日志：

```rust
// select.rs:100
candidate_regions = ?plan.candidate_regions,  // tracing::debug! 仅日志
```

但实际扫描路径 (`select.rs:184-207`) 完全不使用 `plan.candidate_regions`：

```rust
// select.rs:184 — projection pushdown
let rows = self.storage.scan_projected(&req.table, fields)?;

// select.rs:190 — fast_path
Ok((self.storage.scan_filtered(&req.table, filters)?, true))

// select.rs:196-207 — filter_optimizer 路径
match self.scan_filtered_optimized(req, filters) { ... }
```

`scan_filtered_optimized` (`select.rs:413-472`) 内部独立重新获取 Region 元数据并执行裁剪：

```rust
// select.rs:419 — 独立获取 Region
let sealed = self.storage.sealed_region_metas(&req.table)?;

// select.rs:426 — 独立构建过滤上下文
let ctx = build_region_filter_context(&sealed);

// select.rs:441-442 — 独立执行 FilterOptimizer
let mut optimizer = crate::storage::filter_optimizer::FilterOptimizer::new();
let (candidates, stats) = optimizer.filter(&group, &ctx);
```

**影响**:
- `QueryPlan.candidate_regions` 是死字段：计算 → 序列化 → 缓存 → 日志 → 丢弃
- 计划缓存存储了无用的裁剪结果，浪费内存和序列化开销
- 若未来有人基于 `candidate_regions` 实现剪枝，会误以为该字段已被消费

**为什么不修**:
- 完整修复需要将 `candidate_regions` 传入 `scan_filtered_in_regions`，
  但当前 `select.rs` 架构中 `plan()` 和 `scan_filtered_optimized()` 是独立的两步
- 低风险：存储层的独立裁剪结果与规划器裁剪结果一致（同源 `RegionMeta` + `ZoneMap`）
- 如需接线，应在 `select.rs` 中统一裁剪入口，而非单独修改 planner

**正确接线方向**（供参考）:
```rust
// select.rs 理想状态：
let plan = self.build_query_plan(req);
let candidate_ids = plan.candidate_regions; // 直接消费
let rows = self.storage.scan_filtered_in_regions(&req.table, filters, &candidate_ids)?;
```

## 🟡 发现

### 🟡-1: `extract_tables_from_sql` 用空格规范化可能误伤字符串字面量

**文件**: `planner_core.rs`
**行号**: 168-206
**严重程度**: 🟡 Low
**状态**: ⏭️ 未修复（边界场景，DSQP 用法通常不涉及 SQL 字符串）

**问题**:
```rust
fn extract_tables_from_sql(&self, sql: &str, tables: &mut Vec<String>) {
    let normalized = sql
        .replace(',', " , ")
        .replace('(', " ( ")
        .replace(')', " ) ")
        .replace(';', " ; ");
```

如果 SQL 字符串字面量包含逗号/括号（如 `WHERE name = 'a,b,c'`），
规范化会错误拆分字符串内容，可能将字符串内的片段误识别为表名。

**为什么不修**:
- DSQP 的 `query_text` 通常用于结构化查询，不涉及 SQL 字符串字面量
- 完整的 SQL 解析应使用 proper parser（如 `sqlparser-rs`），但当前是轻量实现

### 🟡-2: `is_sql_keyword` 过滤列表不完整

**文件**: `planner_core.rs`
**行号**: 208-213
**严重程度**: 🟡 Low
**状态**: ⏭️ 未修复（低风险）

**问题**:
```rust
fn is_sql_keyword(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "select" | "where" | "on" | "inner" | "left" | "right" | "full" | "outer" | "join"
    )
}
```

缺少常见 SQL 关键字：`using`, `natural`, `cross`, `update`, `into`, `from`（作为列别名时可能将后面的 token 误识别为表名）。

**为什么不修**:
- DSQP 的 `query_text` 通常是简化的 JOIN 子句
- `extract_tables_from_value` 作为 fallback 可以提取结构化 JSON 中的表名

## 确认无问题的设计

| 设计点 | 结论 |
|--------|------|
| `QueryPlan` 包含 `fast_path` + `join_hops` + `indexed_filter_fields` | ✅ 正确，消费方 `select.rs` 使用 `fast_path` 跳过滤器 |
| `plan_cache` 使用 `query_text` 作为缓存键后缀 | ✅ 正确，避免不同 SQL 共享错误计划 |
| `extract_zone_conditions` NaN/Infinity 过滤 | ✅ 正确，`as_f64().filter(|n| n.is_finite())` |
| `fingerprint` 使用 `operation.to_string()` 而非 `Debug` | ✅ 正确，与 `dispatch.rs` 结果缓存键一致 |
| `find_indexed_fields` 使用 `indexed_fields()` | ✅ 正确，EntitySchema 驱动 |

## 测试覆盖

| 测试文件 | 测试数 | 覆盖范围 |
|----------|--------|----------|
| planner_core.rs | 2 | fingerprint 序列化 + 缓存命中 |
| tests_basic.rs | 7 | 初始化/fast_path/extract_tables |
| tests_advanced.rs | 5 | 复杂JOIN/多表/缓存失效 |
| tests_edge_cases.rs | 6 | 空请求/非法表名/递归JSON |
| tests_zone_cache.rs | 5 | RegionManager + ZoneMap 裁剪 |

**测试缺口**:
- 无测试验证 `candidate_regions` 被扫描路径消费（因为实际未被消费）
- `extract_tables_from_sql` 无字符串字面量边界测试

## 修复总结

| 项目 | 数量 |
|------|------|
| 🔴 已修复 | 0 |
| 🟠 未修复 | 1 |
| 🟡 未修复 | 2 |

## 后续建议

1. `candidate_regions` 接线需要 `select.rs` 架构调整，建议作为独立任务跟进
2. `extract_tables_from_sql` 如需严格正确，应迁移到 `sqlparser-rs`
