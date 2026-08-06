# execution/ 审核报告

**审核日期**: 2026-08-07  
**审核者**: ZCode  
**基线 commit**: HEAD（2026-08-06 工作树）  
**审核范围**: `src/execution/mod.rs`（10 行）、`src/execution/ffx_engine.rs`（250 行）  
**不审范围**: `src/engine/ffx_engine_boundary_tests.rs`、`src/engine/round16_ffx_engine_boundary_tests.rs`、`src/storage/execution_boundary_tests.rs`、`src/storage/execution_ffx_core_boundary_tests.rs` 等测试文件；`src/storage/bughunt_batch_evaluate_filter_skip.rs` 为独立 bug hunt 文件，仅作旁证。  
**核验方式**: 逐行阅读生产代码 + ripgrep 全仓引用点追踪 + 独立反证尝试。

---

## 0. 范围与基线

本次审核覆盖 `execution/` 模块全部生产代码，共 2 个文件、约 260 行。

- **生产文件清单**:
  - `src/execution/mod.rs:1-10`
  - `src/execution/ffx_engine.rs:1-250`

- **关键上下文链路**:
  - `batch_evaluate_hashmap` 的唯一生产调用点在 `src/executor/join/mod.rs:201`，由 `execute_vectorized_join` 在 JOIN 第二阶段用于对 `target_rows` 做二次位图过滤。
  - `batch_evaluate`（Row 版本）全仓零生产引用点。
  - `Bitmap::materialize_rows` 全仓零生产引用点。
  - `Bitmap::materialize_hashmap_rows` 仅在 `src/executor/join/mod.rs:202` 被调用。
  - `Bitmap::and` / `Bitmap::or` 全仓零生产引用点。

- **基线锚定**: 所有 `file:line` 引用基于上述文件当前工作树行号，审核结束后未对目标文件做任何修改。

---

## 1. 保留勿动(经典组件)

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| `Bitmap::new` / `new_false` / `mask_tail` / `tail_mask` / `word_len` | `ffx_engine.rs:32-48,155-171` | 位图长度计算、尾掩码、count 初始化与 `count_ones` 实现一致；边界 case（len=0、非 64 倍数）已覆盖。 |
| `Bitmap::set` / `get` / `is_set` | `ffx_engine.rs:62-96` | 越界保护（idx >= len 时返回 false / 静默忽略）与 `count` 维护逻辑自洽，无溢出风险。 |
| `Bitmap::count_ones` | `ffx_engine.rs:136-153` | 对最后一个 word 正确应用 `tail_mask`，与 `mask_tail` 语义对称。 |
| `batch_evaluate_hashmap` 核心过滤循环 | `ffx_engine.rs:234-248` | 字段缺失按 SQL 三值逻辑返回 false（A-82-5 修复），与 `batch_evaluate` Row 版本行为一致。 |
| JOIN 路径接线 | `src/executor/join/mod.rs:196-203` | `execute_vectorized_join` 对 `target_filters` 非空时正确调用 `batch_evaluate_hashmap` + `materialize_hashmap_rows`， wiring 完整。 |

---

## 2. 必须修 (🔴)

_无。_

经逐项验证，`execution/` 模块当前不存在可直接造成数据静默损坏、可利用安全漏洞、崩溃不可恢复或核心路径 OOM 的缺陷。

- 类别 2（逻辑对物理没兑现）：不适用。模块纯内存计算，无持久化承诺。
- 类别 3（假流式/全量物化）：不适用。`batch_evaluate` / `batch_evaluate_hashmap` 均显式接收 `&[Row]` / `&[HashMap]` 切片，返回 `Bitmap`，无 `.collect()` 全量物化语义。
- 类别 5（哈希碰撞 key）：不适用。无哈希 key 生成。
- 类别 6（fire-and-forget）：不适用。无 `tokio::spawn`。
- 类别 7（TOCTOU）：不适用。无 read-modify-write。
- 类别 8（续传/检查点）：不适用。无 checkpoint/resume。
- 类别 10（注入面）：不适用。无 SQL/路径拼接。
- 类别 11（死代码带 bug）：不适用。死代码（`batch_evaluate` Row 版本）与存活代码（`batch_evaluate_hashmap`）逻辑对称，无隐藏损坏。

---

## 3. 应该修 (🟠)

### 🟠-1 模块级注释宣称"列式批量处理"，实际实现为行式逐行循环

- **现象**: `ffx_engine.rs:9-11` 模块 docstring 描述 FFX 模型为：
  ```
  for each column:
    batch_evaluate(column, &mut bitmap)
  ```
  并标注 `[Full]` 实现成熟度（`ffx_engine.rs:19`）。但 `batch_evaluate`（`ffx_engine.rs:209`）与 `batch_evaluate_hashmap`（`ffx_engine.rs:235`）的真实循环均为：
  ```rust
  for (idx, row) in rows.iter().enumerate() { ... }
  ```
  这是经典 Volcano/Iterator 行式模型，非列式。

- **根因**: 模块设计文档（docstring）描述了未来/目标架构，但未与当前实现状态对齐。`[Full]` 标签强化了"已实现"的观感。

- **验证门**:
  - 反证尝试：grep `for (idx, row) in rows.iter().enumerate()` 在 `ffx_engine.rs` 内命中 2 处（line 209、235），确认循环结构为行式。
  - 反证尝试：grep `SIMD` / `column` / `列式` 在 `ffx_engine.rs` 内仅见于注释，无对应实现（如 `unsafe { _mm256_* }`、`bytemuck`、`arrow` 等列式原语）。
  - 结果：推翻失败。注释确实与实际实现不符。

- **影响面**: 误导后续维护者关于模块架构能力边界；若有人基于 `[Full]` 注释在做架构选型或性能预期，会得出错误结论。

- **修复方向**: 将模块 docstring 降级为"行式批量评估 + 位图过滤原语"，或将函数级 docstring（`ffx_engine.rs:200-203` 的"未来可优化为列式批量处理"）提升为模块级说明，并去掉 `[Full]` 或改为 `[Partial]`。

- **工作量**: 小（纯文档修改）。

- **副作用**: 无。

---

### 🟠-2 复杂过滤器（Object 类型）在 JOIN 路径静默跳过，返回 `true`

- **现象**: `batch_evaluate_hashmap` 在 `ffx_engine.rs:238-239` 对 `expected.is_object()` 的过滤器直接 `return true`：
  ```rust
  if expected.is_object() {
      return true;
  }
  ```
  语义：`{"$gt": 5}`、`{"$in": [...]}` 等对象型谓词被跳过，该字段被视为"恒匹配"。

- **根因**: FFX 引擎当前仅支持标量等值比较，复杂谓词无降级实现。代码选择 fail-open（视为匹配）而非 fail-loud（报错或返回空集）。

- **验证门**:
  - 反证尝试：追踪 `batch_evaluate_hashmap` 的调用链。`src/executor/join/mod.rs:201` 传入的 `target_filters` 来自 `JoinSpec`。在 `src/executor/join/mod.rs:147`， hops 的 `target_key` 被构造成 `json!({"$in": join_values})`。如果 `scan_filtered` 未在存储层完全消化 `$in`，则 FFX 二次过滤会静默放过该条件。
  - 实际存储层行为：`src/storage/pax_backend/pax_table_scan.rs:116-143` 的 `scan_filtered` 会处理 `$in` 并返回已过滤行集。因此 `batch_evaluate_hashmap` 收到的 `target_rows` 已经是 `$in` 过滤后的结果，该对象的跳过当前不改变 JOIN 正确性。
  - 但是：`target_filters` 还可能包含其他字段的 Object 型谓词（例如 `{"$gt": 5}`）。如果这些谓词未被 `scan_filtered` 消化，FFX 二次过滤将静默放过。
  - 结果：推翻部分成功——当前 `$in` 场景因存储层先过滤而不构成错误，但 fail-open 语义本身未改变，未来若 FFX 被用于更复杂的单次过滤场景，将直接返回错误结果集。

- **影响面**: 当前 JOIN 路径下，该 fail-open 被存储层 `scan_filtered` 部分掩盖；但 `batch_evaluate_hashmap` 作为公共 API 被导出（`src/execution/mod.rs:9`），任何新调用方若传入含 Object 的 filters，都会得到偏大结果集。

- **修复方向**: 
  1. 将 `return true` 改为 `return false`（fail-closed，缺失/不支持谓词 => 不匹配），或
  2. 在函数顶部对 Object 型谓词做 `debug_assert!` / `tracing::warn!` 记录，或
  3. 若未来要真正支持 Object 谓词，实现对应解析器并移除该分支。

- **工作量**: 小（1-2 行逻辑 + 可选日志）。

- **副作用**: 改为 `return false` 会改变当前"跳过复杂谓词"的宽松语义，但符合 SQL 三值逻辑预期。

---

## 4. 可以修 (🟡) / 暂不动 (⚪)

### 🟡-1 Row 版本 API 死代码

- **现象**: `batch_evaluate`（`ffx_engine.rs:204-225`）和 `Bitmap::materialize_rows`（`ffx_engine.rs:174-183`）是全仓零生产引用点的 Row-based 版本。
- **验证门**: grep `batch_evaluate\b`（排除 `src/execution/`、`*_tests.rs`、`bughunt_*.rs`）仅命中定义处；grep `materialize_rows\b` 同理。
- **影响面**: 无当前损害，但占用公共 API 空间，且 Row 版本与 HashMap 版本行为微差（`to_json_value()` vs `==`）可能误导调用方。
- **建议**: 删除或标注 `#[allow(dead_code)]` 并添加 `doc = "TODO: remove or wire"`。

### 🟡-2 `Bitmap::and` / `Bitmap::or` 死代码

- **现象**: `ffx_engine.rs:100-134` 实现了 `and` / `or`，但全仓零生产引用点（grep `bitmap\.and\|bitmap\.or` 在 `src/` 内无命中）。
- **验证门**: grep `\.and(` 和 `\.or(` 在 `src/executor/join/` 内仅命中 `Option::or` 等无关调用；grep `Bitmap::and\|Bitmap::or` 无命中。
- **建议**: 同 🟡-1，删除或标注。

### 🟡-3 类型名同名碰撞

- **现象**: `execution::Bitmap`（`ffx_engine.rs:23`）与 `storage::field_index::Bitmap`（`src/storage/field_index/bitmap.rs:10`）是两个完全不同内部结构的 public struct，共享同一名称。
- **验证门**: `src/storage/mod.rs:12` 导出 `storage::Bitmap`，`src/execution/mod.rs:9` 导出 `execution::Bitmap`。生产代码目前使用全路径 `crate::execution::ffx_engine::Bitmap` 或 `crate::storage::field_index::Bitmap`，未出现歧义。
- **影响面**: 维护 hazard，新代码容易 `use crate::Bitmap` 时引入歧义。
- **建议**: 无需改现有代码，但新代码建议使用全路径；长期可考虑将 `execution::Bitmap` 重命名为 `EvalBitmap` 或 `RowBitmap`。

### ⚪ 注释诚实但易被忽略

- `ffx_engine.rs:203` 函数级 docstring 写有"未来可优化为列式批量处理（SIMD 友好）"，这与实际实现一致。但因模块级 docstring（🟠-1）更醒目，易被忽略。建议在模块级 docstring 中也明确标注"当前为行式实现"。

---

## 5. 系统性观察(上帝视角)

### 5.1 建好但没接线（类别 1）局部存在

`execution/` 模块的 **Row-based API**（`batch_evaluate` + `materialize_rows`）属于典型的"建好但没接线"：实现完整、有单测、有 pub use，但生产路径全部走 HashMap 版本。

- **scope**: 2 个 pub 函数 + 1 个 pub method，占模块公共 API 的 50%。
- **判定**: 根据 AUDIT-SOP 孤儿决策树，步骤 1（已有成熟实现）→ 是（HashMap 版本）；步骤 2（实现完整）→ 是；步骤 3（调用方是否曾经存在）→ 未知；步骤 4（是否有人/文档依赖）→ 无证据。结论：**锦上添花型死代码**，可删除。

### 5.2 位图运算能力未兑现

`Bitmap::and` / `Bitmap::or` 的实现自洽，但全仓零调用。若 JOIN 路径未来需要多条件位图交集（例如：先按 key 过滤，再按时间范围过滤），这些运算是必需的，但当前 wiring 缺失。

- **不是 bug**，是未完成的功能接线（🟠 级工程债）。

### 5.3 双 Bitmap 类型体系

仓库存在两套 Bitmap：
1. `storage::field_index::Bitmap`（`src/storage/field_index/bitmap.rs:10`）：基于 `roaring::Bitmap`，用于字段索引 posting list。
2. `execution::Bitmap`（`src/execution/ffx_engine.rs:23`）：基于 `Vec<u64>`，用于 FFX 行过滤位图。

两套类型无继承/ trait 关联， API 不兼容（`execution::Bitmap` 有 `and`/`or` 返回 `Self`，`storage::Bitmap` 有 `and`/`or` 返回新 `Bitmap` 但底层是 roaring）。

这是架构级决策，非 bug，但意味着"位图运算"能力在两层之间不互通。

---

## 6. 优先级矩阵

| 编号 | 类别 | 严重度 | 现象 | 影响面 | 工作量 | 依赖 | ROI |
|------|------|--------|------|--------|--------|------|-----|
| 🟠-1 | 类别 9（注释欺骗） | 🟠 | 模块 docstring 声称列式向量化，实际行式循环 | 误导架构理解 | 小 | 无 | 高 |
| 🟠-2 | 类别 4（fail-open） | 🟠 | Object 型过滤器跳过返回 true | 偏大结果集（当前被存储层掩盖） | 小 | 无 | 中 |
| 🟡-1 | 类别 1（死代码） | 🟡 | `batch_evaluate` + `materialize_rows` 零引用 | 维护混淆 | 小 | 无 | 中 |
| 🟡-2 | 类别 1（死代码） | 🟡 | `Bitmap::and`/`or` 零引用 | 未接线能力 | 小 | 无 | 中 |
| 🟡-3 | 类别 12（生命周期/命名） | 🟡 | 双 Bitmap 类型同名 | 维护 hazard | 小 | 无 | 低 |

**排序说明**：
- 🟠-1 优先：文档误导是最高优先级的"软 bug"，因为它影响所有后续阅读者对该模块的理解。
- 🟠-2 次优先：fail-open 语义是安全隐患，即使当前被掩盖，也应尽快 fail-closed 或至少加日志。
- 🟡 系列可随缘清理，不影响正确性。

---

## 附:反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `ffx_engine.rs:9-11,19,209` | grep `for (idx, row) in rows.iter().enumerate()` 命中 2 处；grep `SIMD\|_mm256\|arrow\|bytemuck` 在文件内无命中 | 推翻失败 → 保留 |
| 🟠-2 | `ffx_engine.rs:238-239, join/mod.rs:201` | 追踪 `JoinSpec::target_filters` 来源：`join/mod.rs:147` 构造 `json!({"$in": join_values})`；查 `pax_table_scan.rs:116-143` 确认 `scan_filtered` 已消化 `$in` | 推翻部分成功 → 降级为"当前被掩盖但语义未修复" |
| 🟡-1 | `ffx_engine.rs:204,174` | grep `batch_evaluate\b` 和 `materialize_rows\b` 排除测试后仅命中定义 | 推翻失败 → 保留 |
| 🟡-2 | `ffx_engine.rs:100,119` | grep `bitmap\.and\|bitmap\.or` 和 `Bitmap::and\|Bitmap::or` 在 `src/` 生产代码无命中 | 推翻失败 → 保留 |
| 🟡-3 | `ffx_engine.rs:23, storage/field_index/bitmap.rs:10` | grep `pub struct Bitmap` 命中两处，struct 字段完全不同 | 推翻失败 → 保留 |

---

**报告结束。**
