# ROUND 27: 变异攻击 + 深度边界测试 — 9 类真实 Bug 修复

本轮通过变异攻击（变异操作符/类型/边界值）+ 深度边界测试 + 并行代码审计 agent，发现并修复 9 类真实 bug。全部 391 个 lib 测试 + 34 个新增回归测试通过，零回归。

## 发现并修复的 Bug

### Bug 1: normalize_field_value 浮点索引碰撞（数据完整性）✅
**位置**: `src/storage/bitcask/field_index/normalize.rs`

`format!("{:.15}", f)` 固定 15 位小数导致：
- `1e-20` / `1e-100` 截断为 "0.000000000000000"，trim 后变 "0"，与真正的 `0.0` 碰撞
- `1e-20` 与 `2e-20` 互相碰撞
- `-0.0` → "-0"，与 `0.0` → "0" 不一致（IEEE 754 中两者相等，破坏等值语义）

**影响**: 字段索引等值查询返回错误数据。
**修复**: 统一零映射；用 round-trip 验证（`parse(trimmed) == f`），精度丢失时回退到 Rust 默认精确表示。

### Bug 2: build_simple_op 静默匹配全部行（安全/数据泄露）✅
**位置**: `src/protocol/filter.rs`

11 个算子（`$like/$not_like/$regex/$is_null/$exists/$in/$nin/$size/$type/$contains/$all`）对类型不匹配的值用 `unwrap_or/unwrap_or_default` 静默降级：
- `{"$like": null}` → `Like("")`（空模式匹配所有字符串）
- `{"$regex": 42}` → `Regex("")`
- `{"$nin": null}` → `Nin([])`（空 nin 匹配所有行）
- `{"$is_null": "wrong"}` → `IsNull(true)`
- `{"$exists": 42}` → `Exists(true)`

**影响**: 类型错误的查询静默地全表扫描 / 数据泄露。
**修复**: 类型不匹配统一降级为 `Eq(Null)`（只匹配 null 值，与 numeric/between 算子降级策略一致）。

### Bug 3: serialize_row_inner >64 字段数据损坏（debug panic / release 数据错位）✅
**位置**: `src/storage/bitcask_backend/serialize/row_codec.rs`

V2 格式用 u64 bitmap 标记非 null 字段，最多 64 个。>64 字段时：
- 序列化：多个 i≥64 字段都映射到 bit 63
- 反序列化：`(bitmap >> i) & 1` 在 i≥64 时 debug panic、release 读错 bit（字段错位）

**影响**: >64 字段的表数据损坏或进程崩溃。
**修复**: 序列化端检测 `schema_fn.len() > 64` 强制用自描述格式。

### Bug 4: fast_scan_values_v2 panic 防御（DoS）✅
**位置**: `src/storage/bitcask_backend/serialize/fast_scan.rs`

防御性修复：反序列化时 `i < 64 && (bitmap >> i) & 1`，避免畸形/恶意 V2 数据在 i≥64 时 shift overflow panic（DoS）。

### Bug 5: order_by_selectivity 用 first()（H62 修复不一致，性能）✅
**位置**: `src/storage/filter_optimizer/stats.rs`

`select_strategy` 已用 `block_metas.iter().any(...)`（H62），但 `order_by_selectivity` 仍用 `block_metas.first()`，第一个块无 ZoneMap 时退化为默认启发式，剪枝次序次优。
**修复**: 改用 `find_map` 遍历所有块。

### Bug 6: delta encode MAGIC 假阳性（静默数据损坏）✅🔴 最严重
**位置**: `src/storage/pax_incremental/delta.rs`

`encode_delta_payload` 在 RLE 不收益时直接回送 raw（无转义），`decode_delta_payload` 仅凭 `starts_with(b"PDR2")` 判定。raw 恰好以 MAGIC 开头时被误判为 delta 载荷，破坏性地"解码"成别的内容且不报错。
**影响**: 任意以 "PDR2" 开头的用户数据静默损坏（如 19 字节 → "AAAAA"）。
**修复**: encode 端检测 raw 以 MAGIC 开头时强制走 delta 格式。

### Bug 7: delta decode 未校验输入完整消费（完整性漏洞）✅
**位置**: `src/storage/pax_incremental/delta.rs`

decode 只校验输出长度，"合法 runs + 尾部垃圾"被静默接受。
**修复**: 加 `pos == stored.len()` 完整性校验。

### Bug 8: extract_tables_from_sql 逗号分隔漏表（正确性）✅
**位置**: `src/storage/planner/planner_core.rs`

逗号被 split 切掉，`FROM users, orders` 只提取 users，orders 漏掉 → JOIN 路径推导缺表。
**修复**: 逗号保留为独立 token，状态机延续表名期待（`FROM a, b, c` 全提取）。

### Bug 9: fingerprint 缓存键漏 query_text（缓存污染）✅
**位置**: `src/storage/planner/planner_core.rs`

`fingerprint` 只覆盖 operation/table/filters/fields，不含 query_text。但 `extract_tables` 解析 query_text 提取表。两个 query_text 不同、其他字段相同的请求共享缓存键，`cached_plan` 返回错误计划。
**修复**: 新增 `cache_key` helper，缓存键纳入 query_text。

## 测试统计

| 测试文件 | 测试数 | 覆盖 Bug |
|---------|--------|---------|
| `filter_safety_regression_tests.rs` | 19 | Bug 2 |
| `delta_silent_corruption_regression_tests.rs` | 9 | Bug 6, 7 |
| `planner_comma_cachekey_regression_tests.rs` | 6 | Bug 8, 9 |
| lib 内置（normalize/fast_scan/stats） | 39+ | Bug 1, 3, 4, 5 |
| **回归测试小计** | **34+** | |
| 全量 lib 测试 | 391 passed, 0 failed | 零回归 |

## 方法论

1. **并行代码审计 agent**：3 个 Explore agent 分别审计过滤器/编解码/delta/planner，输出函数清单 + 可疑代码段排序
2. **变异攻击思维**：对每个纯函数，变异操作符（`unwrap_or` → 类型严格）、边界值（0/MAX/极小/极大）、类型（null/number 替换字符串）
3. **铁律 9 真实诊断**：每个 bug 先确认是源码 bug 还是测试假设错误，再修复
4. **回归锁定**：每个修复配套回归测试，防止回退

---

**完成日期**: 2026-07-04
**修复 bug 数**: 9 类（含 1 个🔴严重静默数据损坏）
**新增回归测试**: 34 个全绿
**lib 测试**: 391 passed, 0 failed（零回归）
