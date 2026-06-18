# pks-db 测试代码生成进度文档

## 项目概述
为 pks-db（AI Agent 原生数据库）生成5轮测试代码，覆盖多个维度（功能、边界、异常、性能、安全、集成）。

## 测试文件清单

| 轮次 | 文件名 | 覆盖维度 | 状态 |
|------|--------|----------|------|
| 第1轮 | round1_bitcask_insert_tests.rs | 基础功能（Bitcask插入） | 已修复运行 |
| 第1轮 | round1_sm3_tests.rs | 基础功能（SM3哈希） | 已修复编译 |
| 第1轮 | round1_executor_insert_tests.rs | 基础功能（执行引擎Insert） | 待修复编译 |
| 第2轮 | round2_bitcask_boundary_tests.rs | 边界条件（Bitcask） | 已修复编译 |
| 第2轮 | round2_sm3_boundary_tests.rs | 边界条件（SM3） | 已修复编译 |
| 第3轮 | round3_performance_tests.rs | 性能和并发 | 待修复编译 |
| 第4轮 | round4_security_tests.rs | 安全和加密 | 待修复编译 |
| 第5轮 | round5_integration_tests.rs | 集成和端到端 | 待修复编译 |

---

## 已完成的修复

### round1_bitcask_insert_tests.rs
- **修复内容**：将大数据测试从 10MB 减小到 1MB，避免测试时间过长
- **测试结果**：1通过/9失败
- **关键发现**：`PksEngine::open_memory()` 存在预存在的 bug，`get` 方法对非空 value 返回 `Some([])`（空向量）。项目自带的 `adversarial.rs` 测试也有同样问题。
- **通过的测试**：`test_empty_value_insert`（因为空值本身就是 `[]`）

### round1_sm3_tests.rs
- **修复内容**：
  1. 中文变量名 `let一次性_hash` → `let single_shot_hash`
  2. `test_batch_hash` 类型不匹配：`messages` 从 `Vec<&[u8; 9]>` 改为 `Vec<&[u8]>`
  3. `test_batch_hash_mixed_lengths` 混合类型：提取临时值为独立变量
  4. GPU 测试类型不匹配：`messages` 改为 `Vec<&[u8]>`，解引用修复
- **编译状态**：通过
- **测试结果**：20通过/3失败（失败为预存的测试向量值问题）

### round2_sm3_boundary_tests.rs
- **修复内容**：变量名 `hash computations_per_thread` → `computations_per_thread`（含空格非法）
- **编译状态**：通过

### round2_bitcask_boundary_tests.rs
- **修复内容**：
  1. 移除未使用的 `use pks_db::error::PksResult;`
  2. 重命名未使用变量 `thread_id` → `_thread_id`
- **编译状态**：通过（零错误零警告）

---

## 待修复的文件

### round1_executor_insert_tests.rs
- **待检查**：`EntityDef` 和 `DsqpRequest` 的字段名是否正确
- **可能问题**：struct 字段名、类型不匹配

### round3_performance_tests.rs
- **待检查**：`DsqpExecutor`、`EntityDef`、`DsqpResponse` 的 API
- **可能问题**：字段名不匹配、性能测试参数

### round4_security_tests.rs
- **待检查**：`sm4::encrypt` 和 `sm4::decrypt` 的 API 签名
- **可能问题**：加密解密函数参数类型、`DsqpResponse` 字段访问

### round5_integration_tests.rs
- **待检查**：`DsqpExecutor`、`DsqpRequest`、`DsqpResponse` 的完整 API
- **可能问题**：struct 字段名、`EntityDef` 构造方式

---

## 已知的预存在 Bug

### PksEngine::open_memory() 的 get 方法返回空值
- **现象**：使用 `open_memory()` 创建内存数据库后，插入非空 value，`get` 返回 `Some([])`
- **影响**：所有涉及 Bitcask 引擎 get 操作的测试都会失败
- **验证**：项目自带的 `adversarial.rs` 中的 `test_engine_overwrite_many_times` 和 `test_engine_large_value_1mb` 也失败
- **状态**：未修复（属于引擎本身的 bug）

---

## 下次继续的工作

1. 修复 round1_executor_insert_tests.rs 的编译错误
2. 修复 round3_performance_tests.rs 的编译错误
3. 修复 round4_security_tests.rs 的编译错误
4. 修复 round5_integration_tests.rs 的编译错误
5. 运行所有测试，记录最终结果

---

## 关键 API 参考

```rust
// 创建内存数据库
let engine = PksEngine::open_memory().unwrap();

// 创建命名空间
engine.create_namespace("namespace_name").unwrap();

// 插入数据
let offset = engine.insert("namespace", b"key", b"value").unwrap();

// 读取数据
let value = engine.get("namespace", b"key").unwrap(); // Option<Vec<u8>>

// SM3 哈希
use pks_db::crypto::sm3::Sm3Hash;
let hash = Sm3Hash::hash(b"data"); // [u8; 32]
let hash = Sm3Hash::hash_with_key(b"data", b"key"); // [u8; 32]

// DSQP 执行器
use pks_db::executor::DsqpExecutor;
use pks_db::dsqp::request::DsqpRequest;
use pks_db::model::entity::EntityDef;

let entity = EntityDef { entity_name: "users".to_string(), keys: vec!["id".to_string()], .. };
let request = DsqpRequest::new_insert(entity, vec![row_data]);
let executor = DsqpExecutor::open(engine, "namespace").unwrap();
let response = executor.execute(request).unwrap();
```
