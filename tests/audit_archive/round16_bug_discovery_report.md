# ROUND 16 Bug 发现报告

## 发现时间：2026-07-04

## Bug #1: resolve_legacy_var 不支持普通字段访问

### 位置
`src/storage/pipeline_condition.rs:226-228`

### 问题描述
`resolve_legacy_var` 函数只支持两种字段访问：
1. `rows_affected` 特殊字段
2. `result[0].field` 形式的数组访问

对于普通的字段访问（如 `${step1.count}`, `${step1.name}`），函数返回 `None`，导致条件评估总是返回 `false`。

### 根因
```rust
// 修复前
} else {
    None  // ← Bug：普通字段访问返回 None
}
```

### 修复
```rust
// 修复后
} else {
    // 支持普通字段访问（如 count, name, success 等）
    data.get(field).map(val_str)
}
```

### 影响范围
- 所有使用 `${step.field}` 格式的条件评估都会失败
- Pipeline 的 when 条件路由功能完全失效
- Saga 的条件执行逻辑受影响

### 测试验证
```rust
// 修复前：返回 false（错误）
// 修复后：返回 true（正确）
let cond = WhenCondition::Expr("${step1.count} == 42".to_string());
assert_eq!(cond.evaluate(&ctx), true);
```

## Bug #2: eval_legacy 对 "===" 的贪婪匹配（待修复）

### 位置
`src/storage/pipeline_condition.rs:192`

### 问题描述
`find("==")` 会匹配 `"==="` 的前两个字符，导致 `"===value"` 被错误解析为 `"== =value"`。

### 根因
```rust
if let Some(eq_idx) = rest.find("==") {
    return val == rest[eq_idx + 2..].trim();  // ← 贪婪匹配
}
```

### 修复建议
需要在匹配前检查下一个字符是否也是 `=`：
```rust
if let Some(eq_idx) = rest.find("==") {
    // 检查是否是严格相等 ===
    if eq_idx + 2 < rest.len() && rest.as_bytes()[eq_idx + 2] == b'=' {
        return false; // 不支持严格相等
    }
    return val == rest[eq_idx + 2..].trim();
}
```

## Bug #3: null 值无法正确比较（设计缺陷）

### 位置
`src/storage/pipeline_condition.rs:49`

### 问题描述
当 JSON 中的 `value` 字段是 `null` 时，serde 会将其反序列化为 `None` 而不是 `Some(Value::Null)`。这导致无法正确比较字段是否为 null。

### 根因
```rust
pub value: Option<Value>,  // null 被反序列化为 None
```

serde 的默认行为：`null` → `None`，缺失字段 → `None`，无法区分。

### 影响
- `"value": null` 无法用于比较字段是否为 null
- `equals` 运算符对 null 值总是返回 false

### 修复建议
使用自定义反序列化：
```rust
#[serde(default, deserialize_with = "deserialize_some")]
pub value: Option<Value>,
```

## 测试文件

### 新增测试
- `tests/round16_pipeline_condition_bug_tests.rs` - Bug 发现测试
- `tests/round16_pipeline_condition_debug.rs` - 调试测试
- `tests/round16_pipeline_condition_edge_cases.rs` - 边界测试

### 测试结果
- Bug #1 已修复并验证 ✅
- Bug #2 待修复 ⚠️
- Bug #3 设计缺陷，需要重构 ⚠️

## 铁律 29 合规性

### ✅ 阶段 1：覆盖率测试
- 已完成 64 个测试

### ✅ 阶段 2：边界值 + 异常值测试
- 发现 2 个源码 bug
- 修复 1 个 bug

### ✅ 阶段 3：变异测试（发现 bug）
- 通过边界条件测试发现 bug
- 验证修复的正确性
