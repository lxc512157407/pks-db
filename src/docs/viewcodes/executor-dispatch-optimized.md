# executor/dispatch_optimized.rs 审计报告

> 审核日期: 2026-08-07 | 审核人: AUDIT-SOP 逐模块复核
> 覆盖文件: src/executor/dispatch_optimized.rs (~9549L)
> 状态: **死代码** — `src/executor/mod.rs:32` 注释禁用：`// mod dispatch_optimized; // 🔴 暂时禁用：未完成的性能优化版本，有编译错误`

---

## 模块概览

| 文件 | 行数 | 职责 | 状态 |
|------|------|------|------|
| src/executor/dispatch_optimized.rs | ~9549 | 优化版请求分发（概念实现） | **死代码，未编译通过** |

---

## 审计发现

### 🔴-1: `rayon::join` 传 3 个闭包，类型不匹配

**文件**: `src/executor/dispatch_optimized.rs:158`
**严重度**: 🔴 中 (死代码，但若有人启用 mod 声明会编译失败)

**描述**:
rust
let (table_valid, sandbox_valid, crypto_valid) = rayon::join(
    || self.verify_entity_table(req),
    || self.check_sandbox_parallel(req),
    || self.crypto_pre_check_parallel(req),
);
`rayon::join` 只接受 2 个闭包，返回 2 元组。此处传 3 个闭包，期望 3 元组 → **编译错误**。

**建议**: 若未来启用此模块，需改用 `rayon::join` 嵌套或 `join!` 宏（需 `rayon` 1.0+）。

---

### 🔴-2: `println!` 在库代码中输出到 stdout

**文件**: `src/executor/dispatch_optimized.rs:30, 46-48, 59-63, 82-85, 140, 145`
**严重度**: 🔴 中 (死代码，但若有人启用会污染库输出)

**描述**:
多处 `println!` 输出 emoji 前缀的调试信息。作为库代码，stdout 输出是不可接受的——会破坏任何嵌入场景（MCP stdio、FFI 客户端、测试输出）。

**建议**: 若未来启用，全部改为 `tracing::debug!`。

---

### 🟠-1: `execute_optimized_concept` 直接调 `self.execute(req)`，无限委托风险

**文件**: `src/executor/dispatch_optimized.rs:28-34`
**严重度**: 🟠 低 (死代码)

**描述**:
rust
pub fn execute_optimized_concept(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    println!("🚀 Using optimized dispatch path for: {}", req.operation);
    self.execute(req)
}
函数名暗示"优化版执行"，但实际只是 `println!` + 调回原 `execute()`。若未来有人基于此扩展"优化路径"，可能误以为已有缓存/并行逻辑可用。

**建议**: 明确注释"概念验证，无实际优化"，或删除整个文件。

---

### 🟡-1: `CacheKeys` 结构体 + `compute_cache_keys_optimized` 等方法未定义

**文件**: `src/executor/dispatch_optimized.rs:91, 129`
**严重度**: 🟡 低 (死代码)

**描述**:
`optimize_cache_lookup_concept` 返回 `CacheKeys`，`try_fast_cache_path_concept` 调用 `self.compute_cache_keys_optimized(req)` 和 `self.check_idempotency_fast_concept`。这些类型/方法在当前作用域未定义 → **编译错误**。

**建议**: 若保留文件，补充 `CacheKeys` struct + 方法存根，或标记为 `// TODO`。

---

## 总结

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 must-fix | 2 | rayon::join 3参数 / println! 污染 |
| 🟠 should-fix | 1 | 无限委托 + 未实现方法 |
| 🟡 suggestion | 1 | 缺少类型/方法定义 |

**整体评价**: 死代码文件，mod.rs 已正确禁用。文件本身是"优化策略演示"（注释多次声明"概念性实现"），非真实生产代码。若项目决定删除死代码（AUDIT-SOP 类别 11 原则），此文件是候选；若决定保留作为参考实现，需补充缺失的类型/方法并移除 `println!`。
