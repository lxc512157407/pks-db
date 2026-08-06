# execution/ffx_engine 审核报告  2026-08-06  基线 commit: 2a0f4de6

## 0. 范围与基线

| 项 | 内容 |
|----|------|
| **审核文件** | `src/execution/ffx_engine.rs`（249 行，100% 逐行）+ `src/execution/mod.rs`（10 行） |
| **模块职责** | FFX 向量化执行引擎 — 位图过滤 + 批量谓词评估 |
| **未审内容** | 仅含执行原语，不包含 DataFusion 接线或 DSQP 协议层 |
| **核验方式** | 逐行源码阅读（cat -n 锚定行号）+ grep 全生产路径引用点 |
| **基线 commit** | `2a0f4de6` |

## 1. 保留勿动(经典组件)

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `Bitmap::count_ones` | `ffx_engine.rs:136-153` | 尾 mask 正确使用 `tail_mask(self.len % WORD_BITS)`，和 `mask_tail` 一致，count 准确 |

## 2. 必须修 (🔴)

无。

## 3. 应该修 (🟠)

### 🟠-1 `batch_evaluate` / `Bitmap::materialize_rows` 全生产路径零引用（built-but-not-wired）

【现象(`ffx_engine.rs:204` `batch_evaluate` / `:174` `materialize_rows`)

```rust
pub fn batch_evaluate(
    rows: &[crate::storage::pks_backend::Row],
    filters: &std::collections::HashMap<String, serde_json::Value>,
) -> Bitmap { ... }
```

grep 全生产路径（排除 `mod.rs`、`_tests.rs`、`viewcodes/`）：

- `src/executor/` — 零调用 `batch_evaluate`
- `src/storage/pks_backend/` — 零调用
- `src/protocol/` — 零调用
- `src/storage/field_index/bitmap.rs:10` — 有同名的 `pub struct Bitmap`，是**不同模块的独立类型**

唯一引用点为：
- `src/storage/bughunt_batch_evaluate_filter_skip.rs:1` — bug hunt 测试
- `src/storage/field_index/tests.rs:7` — 用的是 `field_index::bitmap::Bitmap`

【根因】FFX 引擎实现了完整的位图过滤 API，但生产查询路径（`PksTableProvider` / `basic_scan` / `filter_optimizer`）从未调用它。当前过滤走 `field_index::Bitmap` + `filter.rs` 路径。

【验证门】grep `batch_evaluate\b` 和 `materialize_rows\b` 在生产文件零命中。已核对 `field_index/bitmap.rs:10` 有独立 `Bitmap`（同名校验通过）。**反证失败 → 保留。**

【影响面】当前无害（死代码）。但 `mod.rs:19` 写"实现成熟度: [Full] — 位图引擎 + 向量化批量评估完整实现，已接入 JOIN 主链路"，若有人基于此注释以为该路径在生产运行，会误导后续开发。

【修复方向】
- 若真需要向量化过滤：在 `pks_backend` 或 `executor` 的 scan 路径接入 `batch_evaluate`。
- 若不需要：将成熟度注释改为 `[Unwired]`，消除"看起来已接线"的假象（类别 1）。

【工作量】小（注释修改 5 分钟；接线 0.5-1 天）。

【副作用】无。

## 4. 可以修 (🟡)

### 🟡-1 `Bitmap` 同名冲突风险

`ffx_engine.rs:22` 定义 `pub struct Bitmap`，`src/storage/field_index/bitmap.rs:10` 也有 `pub struct Bitmap`。同一 crate 内两个 `Bitmap` 类型。当前无文件同时 `use` 两者，但未来容易引入歧义。

【修复方向】考虑改名（如 `FfxBitmap`）或将 `ffx_engine::Bitmap` 改为 `field_index::bitmap::Bitmap` 的再导出（若语义一致）。

### 🟡-2 "向量化"注释略显夸张

`mod.rs:3` 声称"列式批量处理"，但 `batch_evaluate`（`:204-224`）仍是逐行 `for (idx, row) in rows.iter().enumerate()`。注释 `:203` 诚实写明"未来可优化为列式批量处理"，但模块级注释容易让人只看到标题。

【修复方向】在 `mod.rs:3` 补一句"当前实现为行级位图过滤，列式 SIMD 为后续优化目标"。

### 🟡-3 `materialize_hashmap_rows` 整行克隆无过滤捷径

`ffx_engine.rs:186-195`：

```rust
pub fn materialize_hashmap_rows(
    &self,
    rows: &[HashMap<String, Value>],
) -> Vec<HashMap<String, Value>> {
    rows.iter()
        .enumerate()
        .filter(|(idx, _)| self.is_set(*idx))
        .map(|(_, row)| row.clone())   // 整行克隆
        .collect()
}
```

JOIN 路径返回的 `HashMap` 通常只有少量字段被 SELECT 使用，但此处克隆整行。属性能微优化，非 bug。

## 5. 逐行精读记录（全文件 249 行）

| 行范围 | 内容 | 结论 |
|--------|------|------|
| :1-20 | 模块注释 | 标题"向量化"与实际实现略有落差（见 🟡-2） |
| :22-27 | `Bitmap` 结构体定义 | `words: Vec<u64>` + `len` + `count`，简洁正确 |
| :30-40 | `new(len)` | `vec![u64::MAX; ...]` 全部置 1（默认全匹配），`mask_tail` 清理高位 | 正确 |
| :42-48 | `new_false(len)` | 全部置 0（默认全不匹配） | 正确 |
| :50-74 | `len/is_empty/count/is_set/get` | `get` 有越界保护（:68 `idx >= self.len → false`） | 正确 |
| :77-96 | `set(idx, val)` | 越界保护（:79）+ count 增减（:91-95）与 `and`/`or` 后 `count_ones` 一致 | 正确 |
| :100-114 | `and(&mut self, other)` | 重叠区域逐字 AND + 高位清零 + `count = count_ones()` | 正确；`count_ones` O(words) 对巨型 bitmap 可感知 |
| :119-134 | `or(&mut self, other)` | 扩展 self 到 max_len + 逐字 OR + `count_ones()` | 正确 |
| :136-153 | `count_ones()` | `tail_mask(self.len % WORD_BITS)` 只 masking 最后一个字 | 正确，保留勿动 |
| :155-171 | `word_len/tail_mask/mask_tail` | `tail_mask(0) = u64::MAX`（全字有效）| 正确 |
| :174-196 | `materialize_rows/materialize_hashmap_rows` | 见 🟡-3 | 正确，可优化 |
| :198-249 | `batch_evaluate/batch_evaluate_hashmap` | 对象类型过滤器跳过（:213 `return true`），缺失字段 `unwrap_or(false)`（A-82-5 修复）| 正确，见 🟠-1 |

## 6. 系统性观察

- **built-but-not-wired + 注释欺骗混合**：`mod.rs:19` 写"[Full] — 位图引擎 + 向量化批量评估完整实现，已接入 JOIN 主链路"，但 grep 证明 JOIN 主链路并未使用它。这是 AUDIT-SOP 类别 1 + 类别 9 的混合案例。

## 7. 优先级矩阵

| 编号 | 级别 | 工作量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 | 中 | 小 | 高 | 无 |
| 🟡-1 | 低 | 小 | 中 | 无 |
| 🟡-2 | 低 | 极小 | 中 | 无 |
| 🟡-3 | 低 | 小 | 低 | 无 |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `ffx_engine.rs:204` | grep `batch_evaluate\b\|materialize_rows\b` 排除 tests/viewcodes/mod.rs | 推翻失败 → 保留 |
| 🟡-1 | `ffx_engine.rs:22` | 确认 `field_index/bitmap.rs:10` 有独立 `pub struct Bitmap` | 推翻失败 → 保留 |
