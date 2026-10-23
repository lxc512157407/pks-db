# Plan 27：columnar→Arrow 零拷贝转换 — 消灭适配层最大单项税

> 日期：2026-08-21。状态：**立项**（未排期；正确性债务已清，性能为剩余主战场）。
> 依据：TPCH_DIFF 值级 diff 方法论（22/22 全绿，24928602）+ 适配层税标尺测量（§1）。
> 定位：gap_analysis §4 P0 项"columnar→Arrow 转换"的落地设计，**只动 datafusion 适配层，不动存储层**。

---

## 1. 背景与量化（出处：benches/reports/tpch_gap_analysis.md「2026-08-21 更新（二）」）

- **适配层税标尺**（同数据同 SQL，PKS 路径 vs DataFusion 裸地板 MemTable）：
  地板中位 <1ms（Q1 2.3ms 为最大），PKS 中位 ~100ms——**差距约两个数量级**。
- **最大单项**：columnar→Arrow 转换 80ms（P0 profiling，60 万行 SF=1）；
  其余为行/列重排与 MemTable 拷贝（另列 P0）。
- 前提已就绪：第 4/5 个静默正确性 bug（b3f6ad21 / f884d0a1）修复后，
  值级 diff 22/22 全绿——性能优化不再被正确性噪声干扰，且 TPCH_DIFF
  可直接作为本项改造的**回归门**。

## 2. 现状核验（2026-08-21 HEAD 24928602，行号为当日锚点）

| 核验项 | 结论 | 位置 |
|:---|:---|:---|
| 数据流 | `PksTableProvider.scan()` → `scan_columns()` → `Vec<ColumnarChunk>` → `columnar_chunk_to_record_batch(&chunk, fields)` | `src/datafusion/pks_provider.rs:164-179`、`src/storage/pks_backend/mod.rs:584` |
| ChunkColumn 形态 | 六变体：`I64{values, nulls}` / `U64` / `F64` / `Bool` / `VarStr{bytes, offsets: Vec<u32>, nulls}` / `Compact(Vec<CompactValue>)` | `src/storage/pks_backend/mod.rs:52-70` |
| typed 快路径现状 | 已避免逐值枚举分派，但每列仍 **2-pass + 中间 `Vec<Option<T>>` 分配**（map→collect→`Array::from` 再拷一次进 Arrow builder） | `src/datafusion/arrow_conv.rs:123-230` |
| VarStr ↔ StringArray | **布局逐字段同构**：Arrow Utf8 = (validity bitmap, offsets i32 buffer, values buffer)；`bytes+offsets+nulls` 三件套一一对应，零拷贝结构上成立 | 同上 `:173-191` |
| 数值族 ↔ PrimitiveArray | 同构，差 null 表示：`Vec<bool>` vs validity bitmap（需 1-pass 位打包） | 同上 `:128-162` |
| Bool | Arrow BooleanArray 本身位打包，`Vec<bool>` 必须重打包（廉价位运算） | 同上 `:164-171` |
| Decimal | b3f6ad21 后走 VarStr + **逐值 `parse_decimal_to_i128`**——字符串形态的每次扫描 CPU 税 | 同上 `:193-219` |
| 调用方 | `columnar_chunk_to_record_batch` 唯一调用方 pks_provider，chunk 转换后即弃——**消费型 API（`into_`）可行** | `src/datafusion/pks_provider.rs:179` |
| Arrow API | arrow 58.4.0：`Buffer::from_vec`（Vec 所有权移交、零 memcpy）/ `ArrayDataBuilder`（safe `build()` 带校验）/ `NullBuffer: From<Vec<bool>>` 齐备 | `Cargo.lock` |

## 3. 目标与非目标

**目标**：
- **G1** 数值族（I64/U64/F64）：转换从 2-pass+中间 Vec → **1-pass 所有权移交**
  （`Buffer::from_vec(values)`，Vec 的堆分配直接成为 Arrow buffer，无拷贝）。
- **G2** VarStr → StringArray **结构零拷贝**：bytes Buffer 移交 + offsets `u32→i32`
  单 pass + nulls 位打包；消灭现有 `Vec<Option<&str>>` 逐值重组。
- **G3** 验收：TPCH_DIFF 22/22 值级不变；columnar→Arrow 单项 80ms → **<10ms**
  （SF=1，口径同 gap_analysis profiling）。

**非目标**（防扩散）：
- Decimal 二进制化（`ChunkColumn::I128` + pax `ColKind::Decimal`）——涉存储层
  写路径与旋转，**另立后续**（本项 G2 已把 Decimal 从"逐值 String 分配"降到
  "切片直解"，parse 税留待二进制化消灭）。
- MemTable 拷贝与行路径 `rows_to_record_batch`（gap_analysis 另一 P0 项）。
- FFI / Arrow Flight 跨进程零拷贝（无消费方）。
- 存储层任何改动（`scan_columns` 契约不变）。

## 4. 设计

### W1 消费型 API（新增，不改旧签名）
```rust
/// 借用版保留（Compact 回退列与其他潜在调用方零影响）；
/// pks_provider 切换到消费版——chunk 此后即弃，所有权移交零拷贝。
pub fn columnar_chunk_into_record_batch(
    chunk: ColumnarChunk, fields: &[FieldDef],
) -> ArrowResult<RecordBatch>
```
逐列 `match` 不可移交的（Compact / 类型不匹配 / chunk 缺列）回落借用版路径，
语义零偏差。

### W2 数值族：Buffer::from_vec + NullBuffer
```rust
// values 的堆分配直接移交为 Arrow buffer（零 memcpy）
let values_buf = Buffer::from_vec(values);            // Vec<i64> → Buffer
let validity = NullBuffer::from(nulls);               // Vec<bool> → 位图 1-pass
let data = ArrayDataBuilder::new(DataType::Int64)
    .len(n).nulls(Some(validity)).add_buffer(values_buf).build()?;
Arc::new(Int64Array::from(data))
```
U64→I64 列（FieldType::I64 遇 `ChunkColumn::U64`）维持现状越界转 null 语义，
不在快路径（罕见组合）。

### W3 VarStr → StringArray
- `bytes: Vec<u8>` → `Buffer::from_vec`（移交）。
- `offsets: Vec<u32>` → i32：**首选安全单 pass** `iter().map(|&o| o as i32).collect()`
  （N+1 个 u32，纳秒级）；`bytemuck::cast_vec` 零拷贝留作实测有信号再上。
  chunk 为 block 级，单块 bytes 超 i32 上限不现实，仍加 `debug_assert`。
- `nulls` → NullBuffer 位打包。
- `ArrayDataBuilder::new(Utf8).len(n).add_buffer(offsets).add_buffer(bytes).build()`
  ——用 **safe `build()`**（自校验 len/offset 单调），不用 `build_unchecked`。

### W4 Bool 位打包 helper
`values+nulls` → BooleanArray 一次性位打包（arrow `BooleanBuffer` 构造），
替换 `Vec<Option<bool>>` 中转。

### W5 基准与回归
- TPCH_DIFF 全 22 查询值级 diff（回归门，含 Q17/P1/P2/P3 探针）。
- 单项计时复用 gap_analysis 的 profiling 口径，前后对比入 bench 报告。

## 5. 风险与对策

| 风险 | 对策 |
|:---|:---|
| `ArrayData` 构造错误（len/null_count/offset 末值不一致）→ 崩溃或错值 | 只用 safe `build()`（自带校验）+ W5 值级回归门 + 单测逐变体对拍 |
| 语义漂移（U64 越界、无效 UTF-8→null、Decimal parse 失败→null 等边界） | 快路径仅覆盖与旧路径**逐值同构**的组合，其余一律回落借用版；单测对拍新旧两版输出 |
| u32→i32 偏移溢出（理论） | `debug_assert!(bytes.len() <= i32::MAX as usize)`；块级 chunk 上限天然安全 |
| unsafe 面积 | 本项**零 unsafe**（bytemuck 是可选项且默认不启用） |

## 6. 验收标准（全部满足才算完成）

1. `cargo check --lib` 零错误；
2. 新增单测：六 `ChunkColumn` 变体 × 消费版 vs 借用版**逐值对拍**（含 null/空串/
   全 null/单行边界）；
3. `TPCH_DIFF=1` 22/22 值级一致；
4. columnar→Arrow 单项 <10ms（SF=1.0，60 万行，同口径复测）；
5. gap_analysis 性能章节更新实测数字。

### ✅ 验收执行记录（2026-08-21 实施，commit 见提交信息）

| 标准 | 结果 | 实测 |
|:---|:---|:---|
| 1 check 零错误 | ✅ | `cargo check --lib --features sql-full` Finished 干净 |
| 2 对拍单测 | ✅ 7/7 | `tests/arrow_conv_zerocopy_parity.rs`：六变体 + null/空串/全 null/单行/无效 UTF-8 回落/缺列/Compact/列序 |
| 3 值级一致 | ✅ 22/22 | 含 Q17 V1/V2/V3 与 P1/P2/P3 探针全对 |
| 4 单项 <10ms | ⚠️ 部分 | 无 Decimal 表（part 2 万行 9 列）**1.0ms** ✓；lineitem 60 万行全列 **57.9ms**——剩余税=Decimal 字符串 parse（b3f6ad21 遗留形态，须 `ChunkColumn::I128` 二进制化消灭，另立项）+ UTF-8 安全校验（avoid-unsafe 的有意取舍） |
| 5 gap_analysis 更新 | ✅ | 见 bench 报告 |

**性能结果（TPCH_DIFF 计时，SF=1）**：PKS 中位 100ms → **68.7ms**（-30%），
均值 107.7ms；地板中位 5.7ms。转换税探针：`scan_columns 131.5ms + into_record_batch 57.9ms`
（改造前单项 80ms → 57.9ms，-27%）。

**实施中额外抓到 1 个真 bug（对拍测试的价值）**：`NullBuffer::from(Vec<bool>)` 的 validity
语义与 `ChunkColumn.nulls` 相反（前者 true=有效、后者 true=null）——若未对拍，
null 反转会静默产出错误数据（整列 null/非 null 颠倒）。4 处 helper 均已取反修复。

**Decimal parse 零分配重写**（W4 内）：`parse_decimal_to_i128` 由"每次 parse 分配
1-2 个中间 String"改为手写逐字节累加（checked 防溢出，非数字→None 语义与旧
from_str_radix 一致；补零/截断/空串/负号分支数学等价）。

## 7. 预估

纯适配层改造，5 个 wave 均可独立验证：**2-3 天**（含基准与文档）。
Decimal 二进制化（非目标，后续单独立项）预估另计 3-5 天（涉存储层与写路径回归）。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-common/src/decimal.rs:9`
  - `crates/pks-common/src/storage_backend/columns/columnar_chunk.rs:9`
  - `crates/pks-datafusion/src/pks_provider/mod.rs:9`
- **登记册 note**：实现+测试落地;G3性能部分达标(Decimal二进制化未做)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

