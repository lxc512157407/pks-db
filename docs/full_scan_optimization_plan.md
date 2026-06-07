# Full Scan 深度优化计划

> 目标：将 Full Scan 从 6.1x emdb 缩小到 ≤2x emdb

## 当前性能快照 (N=50,000)

| 指标 | pks-db | emdb | 倍数 |
|------|--------|------|------|
| Full Scan (Row) | 18,327 µs | 3,000 µs | 6.1x |
| scan_raw (零反序列化) | 6,812 µs | - | 2.3x* |
| scan_projected | 22,972 µs | - | 7.7x |

*scan_raw 对标 emdb iter (3,000 µs)

## 瓶颈分解

```
Full Scan 18,327 µs = scan_raw 6,812 µs + 反序列化 11,515 µs
                      ├─ per-record RwLock (~2,000 µs)  ← O8 修复
                      ├─ per-record ArcSwap (~1,500 µs)  ← O8 修复
                      ├─ header parse + value copy (~3,300 µs)
                      └─ bincode deserialize + Value 转换 (~11,515 µs) ← 最大瓶颈
```

## 优化路线图

### O8: 缓存 Journal + mmap 引用（已编码，待修复编译）

**状态**: 代码已写，有 2 个编译错误需修复

**修复项**:
1. `engine.rs` line 800: `EngineError::StorageError` → 改用 `EngineError::Corrupted`
2. `journal.rs`: 确认 `use std::sync::Arc` 已导入

**预期收益**: scan_raw ~6,812 → ~4,000-4,500 µs（消除 per-record RwLock + ArcSwap）

---

### O9: 快速 bincode 扫描 — 跳过字段名反序列化

**问题**: `bincode::deserialize::<BincodeRow>` 每条记录都反序列化 4 个字段名 String，但 scan 已知字段名（来自 schema）

**方案**: 写一个 `fast_scan_row()` 函数：
```
bytes[0] = FORMAT_BINCODE
bytes[1..9] = key (i64 LE)        ← 直接读，8 字节
bytes[9..17] = Vec len (u64 LE)   ← 直接读，8 字节
然后循环 N 次:
  跳过 String (len + bytes)        ← 只读长度，跳过字节
  反序列化 BincodeValue            ← 只解析值
BincodeValue → serde_json::Value   ← 已有函数
```

**关键优化**:
- 跳过 50K × 4 = 200K 个 String 的堆分配
- 跳过 200K 个 String 的 UTF-8 验证
- 直接按位置定位值，不需要构建 BincodeRow 中间结构

**预期收益**: Full Scan 反序列化部分 ~11,515 → ~6,000-7,000 µs

**影响范围**: 仅修改 `bitcask_backend.rs` 的 `deserialize_row_shared`

---

### O10: scan_rows 直接路径 — 消除回调 + Vec 中间分配

**问题**: 当前 scan 路径是:
```
engine.for_each_value_direct(callback)  → per-record callback 调用
  callback(value_bytes) → deserialize_row_shared → Row
    → push to Vec<Row>
```

回调模式每次调用 `f(value_bytes)` 有函数指针间接调用开销。

**方案**: 新增 `engine.scan_values_direct()` 返回 `Vec<&[u8]>` 或 `Vec<(offset, len)>`:
- 一次性收集所有 value 的 mmap 切片引用（或 offset+len）
- 批量反序列化，无回调开销
- 编译器更容易内联和向量化

**预期收益**: ~500-1,000 µs

---

### O11: 预分配 + 批量反序列化

**问题**: `Vec<Row>` 逐个 push，每次可能触发 realloc

**方案**:
- `Vec::with_capacity(sorted_offsets.len())` 预分配
- 已在 scan_raw_direct 中使用，需同步到 scan 路径

**预期收益**: ~200-500 µs

---

### O12: 避免 serde_json::Value — 使用 BincodeValue 直接作为 Row 值

**问题**: `BincodeValue → serde_json::Value` 转换有开销:
- String: 需要 heap alloc（但 BincodeValue::String 已经是 heap alloc）
- Number: 创建 Number 枚举
- 整体: 每个值一次函数调用 + 可能的堆分配

**方案 A**: Row 内部使用 `BincodeValue` 而非 `serde_json::Value`
- 修改 `Row.values` 为 `Vec<BincodeValue>`
- 按需转换（lazy）: `row.get("name")` 返回 `&BincodeValue`，外部再 `.to_json()`
- **破坏性变更**: 需要改 Row 公开 API

**方案 B**: 直接用紧凑的内存表示
- 数字直接存 i64/u64/f64，不做 Value 包装
- String 直接存 String，不做 Value 包装
- 仅在需要 serde_json::Value 时才转换

**方案 C（推荐）**: 保持 Row API 不变，但在 scan 路径中使用 fast_scan_row 直接从 bincode 字节构造 Value，跳过 BincodeRow 中间层

**预期收益**: ~2,000-3,000 µs

---

### O13: mmap 连续性优化 — 避免跨 region 查找

**问题**: 即使缓存了 Journal+mmap，如果数据跨多个 region，需要切换 mmap

**方案**:
- 内存模式下通常只有 1 个 region → 不是问题
- 多 region 时: 按 region 分组 offsets，每组使用对应 mmap
- 可选: 检测是否单 region，单 region 时走快速路径

**预期收益**: 内存模式无影响；持久化多 region 场景 ~500-1,000 µs

---

### O14: CPU cache prefetch 优化

**问题**: 50K 条记录顺序遍历 mmap，但每条记录大小不同（可变长），prefetch 只能猜

**当前**: `for_each_value_direct` 已有 PREFETCH_DIST=2 的 prefetch

**增强**:
- scan_raw_direct 中也添加 prefetch
- 使用 `std::intrinsics::prefetch_read_data` 替代 x86 特定指令
- 增大 prefetch 距离到 3-4（现代 CPU L1 cache line = 64B）

**预期收益**: ~200-500 µs

---

## 实施优先级

| 优先级 | 编号 | 优化项 | 预期总收益 | 复杂度 |
|--------|------|--------|-----------|--------|
| P0 | O8 | 修复缓存 Journal+mmap | ~2,500 µs | 低（修编译错误） |
| P1 | O9 | 快速 bincode 扫描（跳过字段名） | ~4,000-5,000 µs | 中 |
| P2 | O11 | 预分配 Vec | ~300 µs | 低 |
| P2 | O14 | Prefetch 增强 | ~300 µs | 低 |
| P3 | O10 | 消除回调开销 | ~500-1,000 µs | 中 |
| P3 | O12 | 避免 Value 转换 | ~2,000-3,000 µs | 高（API 变更） |

## 预期最终性能

| 场景 | 优化前 | O8 后 | O8+O9 后 | O8+O9+O12 后 |
|------|--------|-------|----------|-------------|
| scan_raw | 6,812 µs | ~4,200 µs | ~4,200 µs | ~4,200 µs |
| Full Scan | 18,327 µs | ~16,000 µs | ~11,000 µs | ~7,000-8,000 µs |
| vs emdb | 6.1x | 5.3x | 3.7x | **2.3-2.7x** |

若再加上 O10 (消除回调) + O14 (prefetch):
- Full Scan: ~6,000-7,000 µs
- vs emdb: **2.0-2.3x** ← 接近目标

## 进一步的理论下限分析

emdb Full Scan = 3,000 µs 返回 `(Vec<u8>, Vec<u8>)` 原始字节。
pks-db Full Scan 需要额外做 bincode deserialize + Value 构建，这部分开销无法完全消除。

理论下限估计:
- 扫描 + 提取原始字节: ~3,000 µs（对齐 emdb）
- bincode deserialize + Value: ~3,000-4,000 µs（高度优化后）
- 总计: ~6,000-7,000 µs = **2.0-2.3x emdb**

这是在不改变存储格式的前提下能达到的极限。若改用 V2 格式（列式存储、定长编码），可进一步到 1.5x 以内。
