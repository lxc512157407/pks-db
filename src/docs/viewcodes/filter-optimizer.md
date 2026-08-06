# filter_optimizer 审核报告

审核日期: 2026-08-07
模块: `src/storage/filter_optimizer/` (7 files, ~900 lines)

## 模块概览

四级自适应过滤管线：L1 Aeris(范围预测) → L2 ZoneMap(min/max) → L3 Bloom(等值) → L4 Scalar(精确)。
由 `region_bridge.rs` 将 `RegionMeta` 转换为 `TableFilterContext`，供 `FilterOptimizer` 裁剪候选块。

| 文件 | 行数 | 职责 |
|------|------|------|
| conditions.rs | 176 | FilterCondition 枚举 + FilterGroup |
| context.rs | 171 | BlockFilterMeta + TableFilterContext |
| optimizer.rs | 263 | 四级过滤管线核心逻辑 |
| region_bridge.rs | 155 | RegionMeta → TableFilterContext 适配 |
| scalar.rs | 71 | L4 逐行标量过滤 |
| stats.rs | 179 | FilterStats + 自适应策略选择 |
| mod.rs | 44 | 模块声明 + 重导出 |

## 🔴 发现

### 🔴-1: pass_zone_map / pass_bloom 越界处理不一致

**文件**: `optimizer.rs`
**行号**: 162 (pass_zone_map) / 228 (pass_bloom)
**严重程度**: 🔴 High
**状态**: ✅ 已修复

**问题**:
`pass_zone_map` 和 `pass_bloom` 对 `block_idx` 越界有相反的处理：

```rust
// pass_zone_map (line 162)
None => return false, // 索引越界，安全降级

// pass_bloom (line 228, 修复前)
None => return true, // 索引越界，安全降级放行
```

**影响**:
在 `FullCascade` 策略下，越界块会被 `pass_zone_map` 排除（false），不会进入 `pass_bloom`，因此表现为安全。
但在 `EqualityOnly` 策略下，`pass_zone_map` 被跳过，越界块进入 `pass_bloom` 后被放行（true），导致不存在的幻影块进入候选集。

正常运行时（`region_bridge.rs`）`block_metas.len() == sealed.len()`，候选集 `(0..total)` 不会越界。
但越界检查作为防御性代码，其语义必须一致。

**修复**:
将 `pass_bloom` 的越界返回值改为 `false`，与 `pass_zone_map` 一致。

```rust
// 修复后
None => return false, // 索引越界，安全降级排除
```

## 🟠 发现

### 🟠-1: set_block_zone_map / set_block_bloom 静默忽略越界

**文件**: `context.rs`
**行号**: 59 (set_block_zone_map) / 68 (set_block_bloom)
**严重程度**: 🟠 Medium
**状态**: ⏭️ 未修复（低风险）

**问题**:
```rust
pub fn set_block_zone_map(&mut self, block_idx: usize, field: impl Into<String>, zm: ZoneMap) {
    if block_idx < self.block_metas.len() {
        self.block_metas[block_idx].zone_maps.insert(field.into(), zm);
    }
    // 越界时静默忽略，不 panic 也不 log
}
```

**影响**:
调用方传入错误 `block_idx` 时不会得到任何反馈，可能导致该块的 ZoneMap/Bloom 缺失，过滤精度下降。

**为什么不修**:
- `region_bridge.rs` 的 `build_filter_context` 使用正确的 `enumerate()` 索引，不会越界
- 这是防御性设计，允许部分初始化场景
- 如需诊断，可在 debug 断言中检查

**建议**（可选）:
```rust
debug_assert!(block_idx < self.block_metas.len(), "block_idx {} OOB (len={})", block_idx, self.block_metas.len());
```

## 🟡 发现

### 🟡-1: EqualityOnly 策略 + 局部 Bloom = 无索引块透传

**文件**: `optimizer.rs` + `stats.rs`
**行号**: `stats.rs:100-107` (策略选择) / `optimizer.rs:99-112` (Bloom 管线)
**严重程度**: 🟡 Low
**状态**: ⏭️ 未修复（设计限制）

**问题**:
`select_strategy` 只要发现「任意块有 Bloom」就返回 `EqualityOnly`，该策略完全跳过 ZoneMap：
```rust
// stats.rs:100
(false, true, _) => FilterStrategy::EqualityOnly,
```

`EqualityOnly` 管线只跑 Bloom：
```rust
// optimizer.rs:99-112
if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::EqualityOnly) {
    candidates.retain(|&block_idx| self.pass_bloom(...));
}
// ZoneMap 被跳过
```

`pass_bloom` 对无 Bloom 的块放行（true）：
```rust
let bloom = match &meta.bloom {
    Some(b) => b,
    None => return true, // 无 Bloom → 放行
};
```

**影响**:
如果有 100 个块但只有 10 个块有 Bloom，`EqualityOnly` 会让 90 个无索引块全部通过，ZoneMap 被白白跳过。

**为什么不修**:
- 生产路径 `region_bridge.rs` 从不设置 Bloom（`RegionMeta` 无 Bloom 字段），`has_bloom` 恒为 false
- 该问题只在使用 Bloom 的实验性路径下触发
- 完整修复需要「部分覆盖检测」，复杂度较高，建议作为后续优化

### 🟡-2: evaluate_condition 数值宽松比较可能引入误匹配

**文件**: `scalar.rs`
**行号**: 15-27
**严重程度**: 🟡 Low
**状态**: ⚠️ 已知设计权衡

**问题**:
BugHunt-R3 修复将 `Eq` 的数值比较改为 `as_f64()` 宽松比较：
```rust
FilterCondition::Eq { .. } => match (value.as_f64(), target.as_f64()) {
    (Some(v), Some(t)) => v == t,  // Int64(5) == Float64(5.0) → true
    _ => value == target,
}
```

**影响**:
- `Int64(5) = Float64(5.0)` 返回 true，严格类型下可能返回 false
- 好处：Gt/Gte/Lt/Lte 与 Eq 语义一致（不会出现 `x = 5 漏行但 x >= 5 命中`）
- 代价：类型不同的精确数值比较可能产生意外匹配

**为什么不修**:
- 修复解决了更严重的语义不一致问题（同一查询的不同比较符行为矛盾）
- DSQP 协议层面通常保证类型一致
- 如需严格比较，可在 FilterCondition 增加类型约束

## 确认无问题的设计

| 设计点 | 结论 |
|--------|------|
| `numeric_range()` H63 修复（i64 优先 + f64 fallback） | ✅ 正确，ZoneMap 只需近似范围 |
| `order_by_selectivity` H62 修复（first → find_map） | ✅ 正确，遍历所有块 |
| `select_strategy` H62 修复（first → any） | ✅ 正确，检测任意块索引 |
| `pass_zone_map` BUG-18 修复（get 替代直接索引） | ✅ 正确，OOB 安全降级 |
| `region_bridge.rs` end-to-end 测试 | ✅ 正确，双 region 裁剪断言完整 |
| `scalar.rs` evaluate_condition BugHunt-R3 | ✅ 正确，跨类型宽松比较已注释说明原因 |

## 测试覆盖

| 测试文件 | 测试数 | 覆盖范围 |
|----------|--------|----------|
| context.rs (context_tests) | 11 | TableFilterContext 创建/设置/不变量 |
| region_bridge.rs (tests) | 4 | build_context + end-to-end 裁剪 |

**建议补充**: OOB 一致性测试（pass_zone_map vs pass_bloom 对同一 OOB index 返回相同值）。

## 修复总结

| 项目 | 数量 |
|------|------|
| 🔴 已修复 | 1 |
| 🟠 未修复 | 1 |
| 🟡 未修复 | 2 |
| 新增测试 | 0 |

## 后续建议

1. `pass_bloom` 修复后，建议补充单元测试验证 OOB 一致性
2. `EqualityOnly` + 局部 Bloom 的覆盖问题，可在引入 Bloom 实验性路径时一并修复
3. `evaluate_condition` 的宽松比较可在 DSQP 类型系统增强后收紧
