# ROUND 16 变异攻击测试报告

## 测试时间：2026-07-04

## 变异攻击测试结果

### ✅ Hash 函数变异测试（9个测试，全部通过）

| 测试 | 描述 | 状态 |
|------|------|------|
| mutation_avalanche_effect | 雪崩效应：改变1位输入，输出变化16-48位 | ✅ |
| mutation_empty_key_consistency | 空key一致性：总是返回相同非零值 | ✅ |
| mutation_similar_keys_different_hash | 相似key产生不同hash | ✅ |
| mutation_length_8_boundary | 8字节边界（处理边界） | ✅ |
| mutation_length_16_boundary | 16字节边界（另一个处理边界） | ✅ |
| mutation_all_zeros | 全零key返回非零hash | ✅ |
| mutation_all_ff | 全FF key返回非零hash | ✅ |
| mutation_single_byte | 256个单字节key分布均匀 | ✅ |
| mutation_distribution_uniformity | 10000个key分布均匀 | ✅ |

### ✅ 条件评估变异测试（10个测试，全部通过）

| 测试 | 描述 | 状态 |
|------|------|------|
| mutation_equals_type_sensitive | equals 类型敏感性 | ✅ |
| mutation_not_equals | notEquals 运算符 | ✅ |
| mutation_greater_than | greaterThan 运算符 | ✅ |
| mutation_less_than_or_equal | lessThanOrEqual 运算符 | ✅ |
| mutation_contains | contains 运算符 | ✅ |
| mutation_exists | exists 运算符 | ✅ |
| mutation_is_empty | isEmpty 运算符 | ✅ |
| mutation_unknown_operator | 未知运算符返回false | ✅ |
| mutation_missing_field | 缺失字段返回false | ✅ |
| mutation_and_or_not | AND/OR/NOT 组合 | ✅ |

### ✅ Pipeline 变异测试（10个测试，全部通过）

| 测试 | 描述 | 状态 |
|------|------|------|
| mutation_retry_zero_attempts | max_attempts=0钳位为1 | ✅ |
| mutation_retry_one_attempt | max_attempts=1执行1次 | ✅ |
| mutation_retry_on_failure | 失败重试3次 | ✅ |
| mutation_failfast_policy | FailFast策略 | ✅ |
| mutation_continue_policy | Continue策略 | ✅ |
| mutation_abort_policy | Abort策略回滚 | ✅ |
| mutation_when_condition_skip | when条件跳过 | ✅ |
| mutation_empty_pipeline | 空pipeline返回错误 | ✅ |
| mutation_too_many_steps | 超过20步返回错误 | ✅ |
| mutation_parallel_rejects_when | 并行模式拒绝when | ✅ |

### ✅ Saga 变异测试（5个测试，全部通过）

| 测试 | 描述 | 状态 |
|------|------|------|
| mutation_saga_failure_triggers_compensation | 失败触发补偿 | ✅ |
| mutation_saga_all_success | 全部成功 | ✅ |
| mutation_saga_empty_steps | 空步骤返回错误 | ✅ |
| mutation_saga_too_many_steps | 超过20步返回错误 | ✅ |
| mutation_saga_step_order | 步骤顺序执行 | ✅ |

### ⚠️ 条件边界测试（7个测试，6通过/1失败）

| 测试 | 描述 | 状态 |
|------|------|------|
| test_isempty_nan_handling | NaN被序列化为null | ✅ |
| bug_isempty_negative_number | 负数不是空 | ✅ |
| bug_isempty_float_zero | 0.0是空 | ✅ |
| bug_contains_array_not_supported | 数组contains不支持 | ✅ |
| bug_not_equals_null_handling | 不存在字段notEquals | ✅ |
| bug_equals_null_value | null等于null | ❌ Bug #3 |
| bug_resolve_field_nested | 嵌套字段不支持 | ✅ |

## 发现的 Bug 总结

### ✅ Bug #1: resolve_legacy_var 不支持普通字段访问
- **位置**：`src/storage/pipeline_condition.rs:226-228`
- **状态**：已修复
- **描述**：`${step1.count}` 等普通字段访问返回 None
- **修复**：添加 `data.get(field).map(val_str)`

### ⚠️ Bug #2: eval_legacy 对 "===" 的贪婪匹配
- **位置**：`src/storage/pipeline_condition.rs:192`
- **状态**：待修复
- **描述**：`find("==")` 匹配 `===` 的前两个字符

### ⚠️ Bug #3: null 值无法正确比较
- **位置**：`src/storage/pipeline_condition.rs:49`
- **状态**：设计缺陷
- **描述**：serde 将 `null` 反序列化为 `None`

## 新增测试文件

| 文件 | 测试数 | 描述 |
|------|--------|------|
| round16_mutation_hash_tests.rs | 9 | Hash函数变异攻击 |
| round16_mutation_condition_tests.rs | 10 | 条件评估变异攻击 |
| round16_mutation_pipeline_tests.rs | 10 | Pipeline变异攻击 |
| round16_mutation_saga_tests.rs | 5 | Saga变异攻击 |
| round16_pipeline_condition_edge_cases.rs | 7 | 条件边界测试 |

## 总结

- **变异攻击测试总数**：41个
- **通过率**：40/41 = 97.6%
- **发现的bug**：3个（1个已修复，2个待修复）
- **测试深度**：雪崩效应、边界值、类型敏感性、异常处理、组合逻辑
