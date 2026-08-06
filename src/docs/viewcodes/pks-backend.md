# `storage/pks_backend/` 审计报告

**日期**: 2026-08-07  
**模块**: `src/storage/pks_backend/` (12 files, ~1900 lines)  
**审计人**: ZCode + user  

---

## 1. 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 521 | `StorageBackend` trait + `SealedRegionMeta` |
| `types.rs` | 280 | `SmallStr` + `CompactValue` + `Row` |
| `compact_value_impl.rs` | 198 | `PartialEq` + `From` + `Display` + `Row` 方法 |
| `serialize.rs` | 96 | Row JSON/二进制序列化 |
| `timestamp.rs` | 147 | `TimestampOracle` (MVCC 时间戳) |
| `transaction.rs` | 30 | `TransactionStatus` + `Transaction` |
| `utils/filter.rs` | 519 | 正则缓存 + `eval_filter_op` + `filter_rows` + 空间谓词 |
| `utils/project.rs` | 168 | `values_to_compact` + `project_fields` |
| `utils/update.rs` | 107 | `apply_update_operation_to_value` + `parse_snapshot_key` |
| **合计** | **~2066** | — |

**设计定位**: BitcaskBackend/PaxBackend 等具体后端的 trait 定义层。后端无关的 `CompactValue`/`Row` 类型 + JSON↔二进制转换 + 过滤/投影/更新工具函数。

---

## 2. 接入状态验证

| API | 调用点 | 状态 |
|-----|--------|------|
| `StorageBackend` trait | `BitcaskBackend` / `PaxBackend` / `MemoryBackend` 实现 | 活 |
| `SmallStr` | `CompactValue::String` → `SmallStr::new` 自动转换 | 活 |
| `CompactValue` | 全仓库 Row 值表示 | 活 |
| `Row` | executor 所有 DML/查询路径 | 活 |
| `eval_filter_op` | `filter_rows` + compound helpers | 活 |
| `filter_rows` | BitcaskBackend scan_filtered | 活 |
| `project_fields` | executor SELECT 投影 | 活 |
| `apply_update_operation_to_value` | executor UPDATE | 活 |
| `TimestampOracle` | PaxBackend MVCC | 活 |
| `Transaction` | 2PC coordinator | 活 |
| `deserialize_row_from_bytes` | **零调用方** | **死代码** |

> **结论**: 除 `deserialize_row_from_bytes` 外，所有 API 均接入生产路径。

---

## 3. 发现清单

### 🔴 必须修复

| # | 文件 | 行 | 问题 | 影响 |
|---|------|-----|------|------|
| 1 | `serialize.rs` | 78-95 | `deserialize_row_from_bytes` 死代码 + bug：`field_names` 恒为空 Vec，`values` 仅当二进制恰好是 `Json(Array)` 才填充 | 零调用方，不影响生产，但 pub API 语义错误 |

### 🟠 建议修复

| # | 文件 | 行 | 问题 | 影响 |
|---|------|-----|------|------|
| 1 | `mod.rs` | 47-520 | `StorageBackend` trait 是 god trait（~40 个方法，521 行），大量默认空实现 | 维护困难，但当前拆分会破坏后端实现 |
| 2 | `types.rs` | 14 | `SmallStr` `#[repr(C)]` 但文档警告 mmap 反序列化必须用 `from_bytes()` | 潜在 footgun，若未来 mmap 路径出错会 UB |
| 3 | `utils/filter.rs` | 350-401 | `wildcard_match_impl` 递归深度限制 64，但 `%` 的指数组合仍可能栈溢出 | 正常 pattern 安全，恶意 pattern（`%%%...`）仍可 DoS |
| 4 | `utils/filter.rs` | 251-342 | `filter_rows` 对每个 `filters.values()` 调用 `parse_filter` 构造 `FilterOp`，再对每行每条件重复 `parse_filter(key, val)` | 应预解析一次，避免重复分配 |

### 🟡 轻微 / 设计

| # | 文件 | 行 | 问题 | 说明 |
|---|-----|------|------|------|
| 1 | `types.rs` | 270-275 | `Row` 用 `SmallVec<[CompactValue; 8]>` 内联 8 个值 | 表结构 >8 字段时 fallback 堆分配，合理 |
| 2 | `compact_value_impl.rs` | 126-138 | `into_hashmap` 用 `Arc::try_unwrap` 失败时 clone Arc | 正确但 clone 全量 field_names |
| 3 | `timestamp.rs` | 18 | `TimestampOracle` 用 `std::sync::RwLock` 而非 `parking_lot::RwLock` | 全仓库 99% 用 parking_lot，不一致但不影响功能 |
| 4 | `utils/update.rs` | 97-106 | `parse_snapshot_key` `"".split(':')` 对 `":123"` 返回 `("", 123)` | 边界情况合理（空 table 名） |

---

## 4. 并发安全

| 结构体 | 线程安全 | 约束 |
|--------|----------|------|
| `SmallStr` | 线程安全 | `#[repr(C)]` 值类型 |
| `CompactValue` | 线程安全 | 值类型 |
| `Row` | 线程安全 | `Arc<Vec<String>>` 共享 |
| `TimestampOracle` | 线程安全 | `AtomicU64` + `std::sync::RwLock` |
| `RegexCache` | 线程安全 | `once_cell::Lazy<Mutex>` |
| `Transaction` | 非线程安全 | 事务上下文，单线程使用 |

> **注意**: `TimestampOracle` 用 `std::sync::RwLock` 而非 `parking_lot::RwLock`，与仓库其他模块不一致。功能上等价，但性能特征不同（parking_lot 在无竞争时更轻量）。

---

## 5. 边界条件

| 场景 | 处理 | 状态 |
|------|------|------|
| `SmallStr::new` >22 字节 | `None` | ✅ |
| `SmallStr::from_bytes` 非法 UTF-8 | `None` | ✅ |
| `CompactValue::from_json_value` Number 无法解析 | `Null` | ✅ |
| `eval_filter_op` `Regex` 编译失败 | `false`（不匹配） | ✅ |
| `get_or_compile_regex` 超长 pattern | `None` | ✅ |
| `get_or_compile_regex` 缓存满 | LRU 淘汰 25% | ✅ |
| `numeric_update` 除零 | `ValidationError` | ✅ |
| `float_to_i64_saturating` 边界 | `>= i64::MAX as f64` 拒绝 | ✅ |
| `project_fields` 空字段列表 | 返回原行 | ✅ |
| `wildcard_match_impl` 深度 >64 | `false` | ✅ |

---

## 6. 历史修复记录

| 时间 | 修复 | 文件 | 行 |
|------|------|------|-----|
| 历史 | `SmallStr` 删除 panic `From<&str>` 实现（A-69） | `types.rs` | 81-84 |
| 历史 | `CompactValue::as_i64` U64 wrapping 修复（BUG-2） | `compact_value_impl.rs` | 193-205 |
| 历史 | `CompactValue::PartialEq` I64/U64/F64 跨类型修复（BUG-4） | `compact_value_impl.rs` | 31-48 |
| 历史 | `deserialize_row_json` 字段名字母序排序（H95） | `serialize.rs` | 37-38 |
| 历史 | `TimestampOracle::begin` fetch_add+insert 同一写锁（🟠-3） | `timestamp.rs` | 38-46 |
| 历史 | `TimestampOracle::min_active_ts` 锁中毒 `into_inner()`（🟠-2） | `timestamp.rs` | 82-88 |
| 历史 | `filter_rows` 组合操作符前置分支（铁律 22） | `filter.rs` | 269-274 |
| 历史 | `numeric_update` 类型保持（I64→I64 不污染为 F64） | `update.rs` | 44-66 |
| 历史 | `float_to_i64_saturating` 边界舍入修复（I2） | `update.rs` | 69-77 |

---

## 7. 结论

`storage/pks_backend/` 是本次审计中代码质量最高的模块之一：

- **🔴 1 项**：`deserialize_row_from_bytes` 死代码 + bug，零调用方
- **🟠 4 项**：god trait / footgun / ReDoS 残余 / parse_filter 重复分配
- **🟡 4 项**：设计权衡

**关键风险**: `StorageBackend` trait 是仓库最核心的抽象之一，~40 个方法的 god trait 难以维护。但当前所有后端（BitcaskBackend/PaxBackend/MemoryBackend）都已实现，拆分风险高，建议下个 major 版本重构。
