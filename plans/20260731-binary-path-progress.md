# 二进制直达路径进展 (2026-07-31)

> 核心原则：**物化只发生在边界（写入收口 + 读取出边界），中间永远是二进制。**
> 类型只决定 buffer 形状（i64=8B/槽、f64=8B/槽、str=String 数组），不决定转换路径。

---

## 1. 今天完成的工作

### 1.1 写入侧：CompactValue → typed buffer 直达（已落地编译通过）

**消除的冗余路径：**
```
旧：CompactValue(8变体) → compact_to_column_value → ColumnValue(28变体) → 填 buffer
新：CompactValue(8变体) → 类型推断(一遍扫描) → typed buffer(二进制)        ✓
```

**文件：** `src/storage/pax_backend/pax_table_write.rs`
- 新增 `build_block_from_compact_values`（~150行）：move 转置行→列，每列一遍扫描推断类型，直接填 typed buffer
- `insert_compact_batch` 签名改为 `Vec<(i64, Vec<CompactValue>)>`，满载 chunk 直接走新路径
- 新增 `build_block_only`（pub，bench 诊断用，不注册）
- 剩余 < BLOCK_SIZE 行仍转 ColumnValue 存入 buffer_compact（查询路径需要）

**文件：** `src/storage/pax_backend/backend_impl.rs`
- 删除"阶段 1.5"的 `compact_to_column_value` 批量转换

### 1.2 物化侧：typed buffer → CompactValue 直达（已落地编译通过）

**消除的冗余路径：**
```
旧：typed buffer → ColumnBlock::get() → ColumnValue(28变体) → column_value_to_compact() → CompactValue(8变体)
新：typed buffer → column_get_compact() → CompactValue(8变体)        ✓
```

**文件：** `src/storage/pax_backend/pax_blocks.rs`
- 新增顶层函数（非方法，避免 columnar_store 反向依赖 pks_backend）：
  - `column_get_compact(col, offset)`：处理 null_bitmap + pending 回退 + 主路径 dispatch
  - `typed_get_compact(data, row)`：27 变体 → 8 变体一次 match，每个 TypedColumn 变体直接取字节
  - `str_to_compact(s)`：String → SmallStr(≤22B) 或 String
  - `hex_encode(b)`：Bytes → hex String（轻量，不引入 hex crate）
- 三处物化点全部改用 `column_get_compact`：
  - [scan_rows](file:///F:/datachain/pks-db/src/storage/pax_backend/pax_blocks.rs#L225)（全扫描）
  - [scan_rows_projected](file:///F:/datachain/pks-db/src/storage/pax_backend/pax_blocks.rs#L254)（投影扫描）
  - [get_row](file:///F:/datachain/pks-db/src/storage/pax_backend/pax_blocks.rs#L279)（点查）

**映射规则：**
| TypedColumn | CompactValue | 说明 |
|-------------|--------------|------|
| I4/I8/I16/I32/I64 | I64 | 有符号整数 widen |
| U8/U16/U32/U64 | U64 | 无符号整数 widen |
| F32/F64 | F64 | F32 widen |
| Date/Time/Timestamp | I64 | 时间物理为整数 |
| Bool | Bool | 直接 |
| Str | SmallStr/String | ≤22B 优化 |
| Bytes | String(hex) | hex 编码 |
| Json | Json(Value) | 解析失败回退 String |
| Decimal128 | I64 | 损失高位（够用） |
| Uuid/IPv4/IPv6/MacAddr | String | 格式化 |
| Point/Rect | String | "lng,lat" / "x,y,x,y" |

### 1.3 Bloom Filter 优化（已改代码，待编译验证）

**文件：** `src/storage/pax_backend/pax_table_write.rs` 第 135-157 行

**问题：** `FieldBloomFilters::insert` 每次调 `get_or_create`，里面 `self.filters.entry(field.to_string())`——**每个 String 值都 `field.to_string()` 堆分配 + HashMap lookup**。300万次 insert = 300万次堆分配。

**修复：** 每列 get_or_create 一次拿到 bloom handle，循环里直接 `bf.insert_str()`：
```rust
let bf = bloom.get_or_create(field_name, num_rows as u32);  // 一次！
for v in col_values.into_iter() {
    match v {
        CompactValue::String(s) => { bf.insert_str(&s); buf.push(s); }
        ...
    }
}
```

---

## 2. 性能数据（基准实测）

### 2.1 写入路径

| 路径 | 吞吐 (rows/s) | 说明 |
|------|------|------|
| from_values 纯构建（无metadata） | **27.7M** | 搬字节极限，验证"二进制=数据"理论上限 |
| ColumnarTable compact 2列 | 5.33M | 无 HashMap |
| ColumnarTable compact 25列混合 | 1.13M | I64/F64/Str 混合 |
| **PaxTable insert_compact_batch 25列** | **442K** | 含 bloom + key_index + aeris + tiered |
| build_block_only 纯构建 25列混合 | 259K | 含 bloom + zonemap |
| build_block_only 全I64 25列 | 702K | 无 bloom |

**关键发现：bloom 让构建慢 2.7x（702K → 259K）**——这是明天要继续优化的点。

### 2.2 物化路径

| 路径 | 吞吐 (rows/s) | 说明 |
|------|------|------|
| scan_all 25列物化 | **3.29M** | typed buffer 下标直达 CompactValue |
| scan_projected 3列/25 | **8.34M** | 投影裁剪 2.5x 加速 |

物化侧已经干净，typed buffer → CompactValue 一跳，零 ColumnValue 中转。

---

## 3. 明天的下一步（schema-driven dispatch）

### 3.1 问题：当前还在"推断"类型

`build_block_from_compact_values` 虽然消除了 ColumnValue，但**仍在扫数据推断类型**：
```rust
// 当前代码（一遍扫描推断）
let mut is_str = false;
let mut is_f64 = false;
for v in col_values.iter() {
    match v {
        CompactValue::String(_) => is_str = true,  // ← 推断
        CompactValue::F64(_) => is_f64 = true,
        ...
    }
}
```

这违反 schema-driven 原则。**既然 schema 已定义每列类型，就不该推断。**

### 3.2 根因：PaxTable 没存 field_types

**文件：** `src/storage/pax_backend/pax_table.rs:20-23`
```rust
pub struct PaxTable {
    pub field_names: Vec<String>,   // ← 只有名字
    // 没有 field_types！
    ...
}
```

`new(entity)` 时只抽了 `field_names`，丢了 `field_types`。

### 3.3 改造步骤（明天做）

**Step 1：PaxTable 存 field_types**
```rust
pub struct PaxTable {
    pub field_names: Vec<String>,
    pub field_types: Vec<FieldType>,   // 新增
    ...
}

pub fn new(entity: &EntityDef) -> Self {
    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let field_types: Vec<FieldType> = entity.fields.iter().map(|f| f.field_type.clone()).collect();
    ...
}
```

**Step 2：build 函数按 schema dispatch（零推断）**
```rust
fn build_block_from_compact_values(
    rows: Vec<(i64, Vec<CompactValue>)>,
    field_names: &[String],
    field_types: &[FieldType],   // 新增
) -> PaxBlock {
    ...
    for (col_idx, col_values) in cols.into_iter().enumerate() {
        let schema_type = &field_types[col_idx];
        let data = match schema_type {
            FieldType::I64 => {
                let buf: Vec<i64> = col_values.into_iter().enumerate().map(|(i, v)| match v {
                    CompactValue::I64(x) => x,
                    CompactValue::Null => { null_bitmap[i] = true; 0 }
                    _ => v.as_i64().unwrap_or(0),  // 类型不匹配→转换
                }).collect();
                TypedColumn::I64(buf)
            }
            FieldType::F64 => { ... }    // schema 说 f64，直接进 Vec<f64>
            FieldType::String => { ... } // schema 说 String，直接进 Vec<String>
            ...
        };
    }
}
```

**预期收益：** 消除类型推断扫描，每列一条直道，接近 from_values 的 27.7M。

### 3.4 Bloom Filter 进一步优化

bloom 的 `hash_pair` 每次做**两次 murmur3_64**。300万次 insert = 600万次 hash。
- 方案A：换更快的 hash（如 ahash + 双 hash 模拟）
- 方案B：批量 insert 时复用 field handle（今天已做了一半）
- 方案C：bloom 延迟到 flush 时批量建（写入热路径不建 bloom）

### 3.5 待验证项

- [ ] bloom 优化编译 + 基准（今天改的代码还没编译验证）
- [ ] schema-driven dispatch 性能对比
- [ ] key_index 批量构建（当前是逐个 insert，200K 次 HashMap insert）
- [ ] 查询正确性验证（buffer_compact 仍用 ColumnValue，确保点查正常）

---

## 4. 关键文件索引

### 写入路径
- `src/storage/pax_backend/pax_table_write.rs`
  - `build_block_from_compact_values`（新路径核心，第 69-202 行）
  - `insert_compact_batch`（入口，第 251-293 行）
  - `build_block_only`（bench 诊断，pub，第 69-77 行）
  - bloom 优化（第 135-157 行）
- `src/storage/pax_backend/backend_impl.rs`（删除阶段 1.5）

### 物化路径
- `src/storage/pax_backend/pax_blocks.rs`
  - `column_get_compact`（主入口，第 12-35 行）
  - `typed_get_compact`（27→8 映射，第 38-130 行）
  - `str_to_compact` / `hex_encode`（辅助，第 133-150 行）
  - scan_rows / scan_rows_projected / get_row（三处调用点）

### 待改文件
- `src/storage/pax_backend/pax_table.rs`（PaxTable struct + new，加 field_types）

### 基准
- `benches/columnar_perf_benchmark.rs`
  - `bench_pax_compact_25col`（第 5 节，含隔离诊断）
  - 运行：`cargo bench --features manual-bench --bench columnar_perf_benchmark`

---

## 5. 架构原则备忘

```
写入（用户数据 → 二进制）：
    物化数据 → 类型决定 buffer 形状 → 搬字节进 Vec<...> → 存
    物化只发生在"决定 buffer 形状"那一刻

存储（二进制本身）：
    Vec<i64> / Vec<f64> / Vec<String> 就是数据本身
    无标签、无中转、无 ColumnValue

查询（二进制 → 物化数据）：
    二进制 buffer → 按 offset 取字节 → CompactValue → 返回用户
    物化只发生在"返回给用户"那一刻
    过滤/聚合/SIMD 全在二进制上跑，延迟物化

中间环节零物化：
    ZoneMap / SIMD 过滤 → as_i64_slice() 吃 &[i64]，不物化
    聚合 Sum/Min → 直接迭代 &[i64]/&[f64]，不物化
    Bloom Filter → 写入时顺带建，读取时位运算，不物化
    → 过滤掉 90% 的行，那 90% 永远不被物化（延迟物化）
```

**一句话：物化只发生在边界（写入收口 + 读取出边界），中间永远是二进制。**
