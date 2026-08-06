# `storage/secondary_index/` 审计报告

**日期**: 2026-08-07  
**模块**: `src/storage/secondary_index/` (5 files, ~180 lines)  
**审计人**: ZCode + user  

---

## 1. 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 55 | 宏 + re-exports |
| `types.rs` | 5 | `RecordPtr = u64` |
| `equality.rs` | 79 | HashMap O(1) 等值索引 |
| `range.rs` | 173 | BTreeMap O(log n) 范围索引 |
| `global.rs` | 85 | 组合等值+范围 |
| **合计** | **~397** | — |

**设计定位**: 跨 Region 的二级索引，每个 Sealed Region 封印时增量构建。

---

## 2. 接入状态验证

| 结构体 | 实际调用点 | 状态 |
|--------|-----------|------|
| `EqualityIndex` | `DsqpExecutor` `parking_lot::Mutex<GlobalSecondaryIndex>` 统一加锁 | 活 |
| `RangeIndex` | 同上 | 活 |
| `GlobalSecondaryIndex` | `graph_rag.rs` / `kg_reasoning.rs` 初始化 + build_from_records | 活 |
| `RecordPtr` | `(region_id << 48) | offset` 全仓库统一编码 | 活 |

> **结论**: 非死代码。所有结构体均有实际调用点。

---

## 3. 发现清单

### 🔴 必须修复

**无**  
（Dictionary Null 已在 pax_compress 修复，secondary_index 本身无 🔴）

### 🟠 建议修复

| # | 严重度 | 文件 | 行 | 问题 | 影响 |
|---|--------|-----|-----|------|------|
| 1 | 🟠 | `range.rs` | 96-98 | `lookup_gt` 手动过滤 `key.0 > value`，但 `BTreeMap::range(OrderedFloat(value)..)` 已包含 `=value` 的条目 | 语义冗余但不影响正确性（range 包含等值，手动过滤去掉） |
| 2 | 🟠 | `global.rs` | 75-77 | `memory_usage()` 用 `total_entries * 40` 粗略估算，实际 HashMap + Vec + String 开销远大于 40B | 报表/配额场景可能严重低估 |
| 3 | 🟠 | `equality.rs` | 47-55 | `remove_ptr` 双层遍历 `values_mut` + `retain`，单字段多值时 O(k²) | GC 大批量删除时慢 |

### 🟡 轻微 / 设计

| # | 文件 | 行 | 问题 | 说明 |
|---|-----|-----|------|------|
| 1 | `types.rs` | 4 | `RecordPtr` region_id 仅 16 bit，上限 65536 个 region | 当前远未达上限，但动态分片未来可能碰壁 |
| 2 | `range.rs` | 13-43 | `OrderedFloat` NaN < 所有数，与 SQL NULL 语义相反（NULL 是未知） | 不影响正确性，但查询结果可能反直觉 |
| 3 | `mod.rs` | 33-54 | `#[macro_export]` 宏发布到 crate 根，子模块需 `crate::impl_secondary_index_meta_methods!()` | 标准 Rust 宏导出模式，无问题 |
| 4 | `global.rs` | 21-23 | `initialized_tables` HashSet 避免对未初始化表跳过全表扫描 | 正确修复（铁律 9 一致性） |

---

## 4. 并发安全

| 结构体 | 线程安全 | 约束 |
|--------|----------|------|
| `EqualityIndex` | 非线程安全 | `&mut self` 修改，外部 `parking_lot::Mutex` 保护 |
| `RangeIndex` | 非线程安全 | 同上 |
| `GlobalSecondaryIndex` | 非线程安全 | 同上 |
| `RecordPtr` | 线程安全 | `u64` 值类型 |

> **正确**: 所有修改操作要求 `&mut self`，统一由 `DsqpExecutor` 的 `parking_lot::Mutex<GlobalSecondaryIndex>` 保护。

---

## 5. 边界条件

| 场景 | 处理 | 状态 |
|------|------|------|
| `lookup_range` low > high | 返回空 | ✅ 正确 |
| `lookup_gt` 空表 | 返回空 | ✅ 正确 |
| `remove_ptr` 不存在的 ptr | retain 无效果 | ✅ 安全 |
| `remove_region` region 0 | 高位 0 匹配 | ✅ 正确 |
| `total_entries` 空表 | 0 | ✅ 正确 |

---

## 6. 修复记录

| 时间 | 修复 | 文件 | 验证 |
|------|------|------|------|
| 2026-08-07 | 无 | — | — |

> 本模块无 🔴 修复项，所有 🟠 为设计/性能优化建议。

---

## 7. 结论

`storage/secondary_index/` 是本次审计最干净的模块：

- **无 🔴**：Dictionary Null 修复在 pax_compress 层完成
- **3 🟠**：均为性能/估算精度问题，不影响正确性
- **并发安全**：外部 Mutex 保护正确
- **边界完整**：空表/逆序/不存在 ptr 均安全处理

**建议**: 本模块无需紧急修复，可按常规节奏处理 🟠 性能优化。
