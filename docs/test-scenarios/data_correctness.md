# 数据正确性 测试场景清单

> 关联模块：`PaxBackend`（`crates/pks-storage/src/pax_backend`）、`BitcaskBackend`（`crates/pks-bitcask/src/bitcask_backend`）、`compute_zone_map`
> 关联铁律：铁律 23（功能保全，PAX 数据流模式）、铁律 3（Plan 3 P0 数据正确性修复）
> 测试文件：`tests/data_correctness_tests.rs`

## 1. 模块概述

本清单覆盖 PKS-DB 双引擎的**数据正确性回归**，对应 Plan 3（P0 数据正确性修复）的核心验收点。PAX 数据流模式为：

```
写入路径：Row → Buffer（行格式） → 满了旋转 → ColumnBlock（列格式）
读取路径：ColumnBlock → 列式处理 → 旋转成 Row → 返回
```

重点验证：

- **未旋转 buffer 可点查**：PAX insert_binary 后，buffer_compact 中的数据可立即 `get()` 返回
- **双格式优先级**：同 key 同时存在于 JSON buffer 与 binary buffer 时，返回 binary 的最新值
- **Bitcask noop skip**：update_binary 写入相同值时跳过空 WAL 写入，`noop_skip_count` 精确递增
- **ZoneMap 统计正确性**：min/max/null_count/distinct_count 精确计算

## 2. 当前测试覆盖场景（5 个测试）

| # | 测试名 | 覆盖维度 | 场景描述 |
|---|--------|----------|----------|
| 1 | `pax_get_returns_buffer_compact_before_rotation` | 未旋转点查 | 二进制插入后未旋转，`get(key)` 返回精确值；批量插入 2-10 后仍可点查 key=5 |
| 2 | `pax_get_prefers_binary_buffer_over_json` | 双格式优先级 | JSON 插入旧值 + binary 插入同 key 新值，`get` 返回 binary 的 `binary_alice`/31 |
| 3 | `bitcask_update_binary_skips_identical_value` | noop skip | 相同值更新不破坏数据（count 不变），真实更新生效（读到 bob/31） |
| 4 | `zonemap_compute_records_correct_min_max` | ZoneMap 统计 | 含 null/重复/极值的 Int64 列：min=5, max=100, null_count=1, distinct_count=4 |
| 5 | `bitcask_update_binary_noop_increments_skip_counter` | noop 计数器 | 5 次空更新 → `noop_skip_count` 精确 +5；真实更新不增计数器；真实更新后空更新再 +1 |

## 3. 覆盖的分支 / 错误路径 / 边界条件

### 3.1 已覆盖

| 类型 | 场景 | 覆盖测试 |
|------|------|----------|
| 正常路径 | PAX 未旋转点查 | #1 |
| 正常路径 | 双格式优先级 | #2 |
| 边界值 | key=5（批量插入中点） | #1 |
| 边界值 | ZoneMap null/重复/极值 | #4 |
| 计数器 | noop_skip 精确 +5 | #5 |
| 对照组 | 真实更新不触发 skip | #5 |
| 回归核心 | 真实更新后空更新必须 skip（DirectIndex 刷新） | #5 |

### 3.2 错误路径（当前未覆盖）

- `get(不存在的 key)` 返回 `Ok(None)` 还是 `Err`？未测。
- `insert_binary(不存在的表)` 错误返回？未测。
- `update_binary(不存在的 key)` 行为？未测。
- ZoneMap 对空列、全 null 列、单元素列的统计？未测。

## 4. 并发 / 隔离场景

当前**无并发测试**。Plan 3 的 noop skip 和 ZoneMap 计算是否线程安全未验证。见审核者补充 6.2。

## 5. 回归 / Golden 行为

- **golden 行为**：buffer_compact 点查返回精确字段值（`alice`/30）是 golden 基线，偏离即功能丢失。
- **noop_skip_count 回归线**：Plan 3 修复前 DirectIndex 不随 update 刷新，导致空更新比较永远失败、计数器不递增。#5 的"真实更新后空更新 +1"是核心回归断言（铁律 23 功能保全）。
- **双格式优先级**：binary > JSON 是 golden 语义，若退化（返回 JSON 旧值）即回归失败。

## 6. 审核者补充场景（待执行者补测试）

### 6.1 PAX 旋转与列式正确性（核心盲区）

1. **触发旋转的临界点**：buffer_compact 满多少行触发旋转？需补：插入恰好达到阈值 → 触发旋转 → 旋转后 `get()` 仍能读到全部行（旋转前后等价）。
2. **旋转中途点查**：旋转进行中（若非原子）`get()` 是否返回一致结果？
3. **多次旋转累积**：插入 10x 阈值行，生成多个 ColumnBlock，`get()` 跨块查询全部正确。
4. **旋转后 ZoneMap 重建**：旋转后列级统计是否覆盖旧 buffer 统计，还是叠加？
5. **列式存储的字段顺序**：旋转后 ColumnBlock 列顺序与 EntityDef 定义一致，`get("字段名")` 不错位。
6. **稀疏列 / null 密集列**：大量 null 的列旋转后 null_count 精确保留。

### 6.2 并发与隔离

7. **并发 insert_binary**：多线程同表并发插入不同 key，全部可 `get()` 回，无丢失、无覆盖。
8. **并发 update 同 key**：两线程更新同 key，最终值是后写者（需有锁/MVCC），无数据撕裂。
9. **读 during 写**：一线程插入，另一线程 `get()` 同 key，是否读到部分写入（半行）？
10. **noop_skip 计数器并发安全**：多线程并发空更新，`noop_skip_count` 应为原子累加，无丢失。
11. **ZoneMap 并发计算**：并发 `compute_zone_map` 是否需要锁，结果是否一致。

### 6.3 数据类型覆盖（当前仅 Int64 + String）

12. **Float64 列**：NaN/Infinity/负零/-0.0 的 ZoneMap min/max（NaN 比较语义）。
13. **Bool 列**：distinct_count 应为 ≤2。
14. **Binary/Bytes 列**：大二进制（>4KB）的二进制插入与点查。
15. **向量列（$vector）**：向量插入后 ZoneMap 是否统计（或跳过向量列）。
16. **混合类型列**：同列混入不同 CompactValue 变体是否报错或静默。
17. **超大字符串**：单字段 1MB 字符串的插入与点查（region 大小边界）。

### 6.4 错误路径与完整性

18. **key 冲突**：insert_binary 已存在的 key 是覆盖还是报错？行为需明确并测试。
19. **get(不存在)**：明确返回 `Ok(None)` 还是 `Err(NotFound)`，并测试。
20. **update(不存在 key)**：是否自动插入还是报错？
21. **delete 后 get**：删除后 `get()` 返回 None，count -1。
22. **count 准确性**：插入 N、删除 M、更新 K（含 noop skip），count == N - M。
23. **表不存在**：`get("ghost_table", 1)` 应返回明确错误。

### 6.5 持久化与崩溃恢复

24. **PAX buffer 持久化**：未旋转的 buffer_compact 在进程重启后是否可读（还是只在内存）？
25. **旋转后落盘**：ColumnBlock 落盘后重启 `get()` 可读。
26. **Bitcask WAL 回放**：崩溃后 WAL 回放，noop skip 的记录是否被正确跳过（不重复写入）。
27. **ZoneMap 持久化**：统计结果是否落盘，重启后是否重算（性能）。
28. **部分写入崩溃**：insert_binary 写到一半崩溃，重启后该 key 应不可见（原子性）。

### 6.6 性能与退化

29. **noop skip 性能收益**：N 次空更新在启用/禁用 skip 下的耗时对比（benchmark 固化）。
30. **ZoneMap 计算延迟**：百万行列的 ZoneMap 计算延迟（增量 vs 全量）。
31. **buffer_compact 点查延迟**：buffer 接近旋转阈值时的点查延迟退化。

### 6.7 双引擎一致性

32. **Bitcask ↔ PAX 一致性**：同一条数据经 Bitcask 写、PAX 读（或反之），值一致。
33. **索引指向一致性**：DirectIndex offset 在 update 后必须指向新值（#5 的核心），需扩展到多字段、多类型。

## 7. 当前门禁状态

- `cargo test --test data_correctness_tests`：✅ 5 个测试通过。
- `cargo test --all-targets`：❌ 未通过（Plan 0 未完成）。
- 覆盖率报告：❌ 未产出。
- **结论**：5 个测试精准覆盖了 Plan 3 修复点（noop skip 计数器是亮点，直接观测而非行为推断），但**旋转临界点、旋转前后等价、并发 update 同 key、非 Int64 类型、持久化崩溃恢复**均为盲区。双引擎一致性是数据正确性的核心，须按第 6 节补齐。
