# executor/dedup_graph_altindex_camal 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：`src/executor/dedup_graph_altindex_camal/` 全目录 4 文件（mod.rs / dedup_ops.rs / graph_altindex_camal_ops.rs / camal_ops.rs），约 646 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | 文本去重（DedupCheck/DedupFind）+ 图流扩展（GraphQueryDegree/GraphTopNodes）+ ALT-Index（AltIndexBuild/Lookup/Stats）+ CAMAL 自动调优（CamalTune/CamalStatus） |
| 生产入口 | `execute_dedup_check` / `execute_dedup_find`（`dedup_ops.rs:17,60`）/ `execute_graph_query_degree` / `execute_graph_top_nodes`（`graph_altindex_camal_ops.rs:17,52`）/ `execute_alt_index_build` / `execute_alt_index_lookup` / `execute_alt_index_stats`（`:93,159,211`）/ `execute_camal_tune` / `execute_camal_status`（`camal_ops.rs:16,224`） |
| 调用方 | `src/executor/dispatch.rs` — `DsqpOperation::DedupCheck / DedupFind / GraphQueryDegree / GraphTopNodes / AltIndexBuild / AltIndexLookup / AltIndexStats / CamalTune / CamalStatus` |
| 测试 | 无（`#[cfg(test)]` 内嵌或集成测试均不存在） |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs (DsqpOperation::Dedup* / Graph* / AltIndex* / Camal*)
  ├─ DedupCheck → dedup_ops.rs:17  execute_dedup_check()
  │     └─ dedup_indexes.write() → TextDedupIndex::insert()
  ├─ DedupFind  → dedup_ops.rs:60  execute_dedup_find()
  │     └─ dedup_indexes.read() → TextDedupIndex::find_near_duplicates()
  ├─ GraphQueryDegree → graph_altindex_camal_ops.rs:17  execute_graph_query_degree()
  ├─ GraphTopNodes    → graph_altindex_camal_ops.rs:52  execute_graph_top_nodes()
  ├─ AltIndexBuild  → graph_altindex_camal_ops.rs:93  execute_alt_index_build()
  │     ├─ entries 分批插入（MAX_ENTRIES=100_000）
  │     └─ req.key + req.value 单条插入
  ├─ AltIndexLookup → graph_altindex_camal_ops.rs:159 execute_alt_index_lookup()
  │     └─ alt_indexes.write()（lookup 需 &mut self）
  ├─ CamalTune → camal_ops.rs:16  execute_camal_tune()
  │     ├─ tuner.auto_tune(rounds) → best_params
  │     ├─ apply_bitcask_params() → set_region_size / set_gc_threshold / apply_camal_config
  │     └─ apply_gpu_thresholds_from_workload() → set_crypto_gpu_thresholds()
  └─ CamalStatus → camal_ops.rs:224 execute_camal_status()
```

### 1.2 反证（铁律 3）

- `execute_dedup_check` / `execute_dedup_find` **唯一**调用点 = `dispatch.rs`（grep 全仓各 1 处）。
- `execute_graph_query_degree` / `execute_graph_top_nodes` **唯一**调用点 = `dispatch.rs`（grep 全仓各 1 处）。
- `execute_alt_index_build` / `execute_alt_index_lookup` / `execute_alt_index_stats` **唯一**调用点 = `dispatch.rs`（grep 全仓各 1 处）。
- `execute_camal_tune` / `execute_camal_status` **唯一**调用点 = `dispatch.rs`（grep 全仓各 1 处）。

**结论**：全部 9 个生产入口接线完整，无死代码。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| DedupFind 无索引返回空结果 | `dedup_ops.rs:92-101` | `indexes.get(&req.table)` 为 None 时返回 `count: 0`，不报错 |
| DedupCheck 索引惰性创建 | `dedup_ops.rs:38-39` | `or_insert_with(|| TextDedupIndex::new(config))` 首次调用自动创建 |
| ALT-Index entries 上限 | `graph_altindex_camal_ops.rs:112-124` | `MAX_ENTRIES = 100_000`，超限返回 BatchLimitExceeded |
| 图查询 read() 锁 | `graph_altindex_camal_ops.rs:25-27` | `graph_indexes().read()` 只读路径，避免阻塞写入 |
| CAMAL 参数缓存 | `camal_ops.rs:88-89` | `camal_cache.store_camal_params()` 实例级缓存，供存储层 rotate/flush 读取 |
| RL 阈值决策 | `camal_ops.rs:99` | `run_rl_decision()` 多臂老虎机 UCB1 选最优候选，符合"自学习"原则 |
| CAMAL A78 观测输出 | `camal_ops.rs:102-103` | `current_best_thresholds()` 返回 RL 当前最优阈值，供运维诊断 |
| GraphQueryDegree 使用 DsqpResponse::ok | `graph_altindex_camal_ops.rs:34-39` | B70 消除手写字面量 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `execute_alt_index_build` 通过 `req.key`/`req.value` 绕过 MAX_ENTRIES 限制

**位置**：`graph_altindex_camal_ops.rs:136-138`

```rust
if let (Some(k), Some(v)) = (req.key, req.value) {
    idx.insert(k, v);
}
```

**问题**：`MAX_ENTRIES = 100_000` 仅约束 `req.data.get("entries")` 数组（`:112-124`）。`req.key`/`req.value` 是独立字段，不受上限校验。若攻击者批量调用 `alt_index_build`（每次 1 条单条 entry），可绕过 `MAX_ENTRIES` 限制。

**影响**：单次调用只能绕过 1 条（`req.key` 是 `Option<i64>` 单值），但重复调用可逐步填满索引。`MAX_ENTRIES` 是防 OOM 的工程防线，绕过后内存消耗无上限。

**修复建议**：对 `req.key`/`req.value` 单条插入也检查 `idx.len() >= MAX_ENTRIES`，或在入口处统一计数。

---

### 🟡-2 — `execute_camal_tune` 将未经校验的 `best_params` 直接应用到存储引擎

**位置**：`camal_ops.rs:92` / `apply_bitcask_params`（`:137-166`）

```rust
let best = tuner.best_params();
// ...
self.apply_bitcask_params(best);
```

**问题**：`CamalTuner::auto_tune` 返回的 `best_params` 可能包含极端值（如 `region_size_mb = 0`、`batch_buffer_kb = 1`、`flush_interval_ms = 0`）。`apply_bitcask_params` 直接调用 `self.storage.set_region_size(region_bytes)` / `apply_camal_config(batch_bytes, batch_count, flush_interval_ms)`，无下界校验。

**影响**：
- `flush_interval_ms = 0` → 后台 flush 线程高频唤醒，CPU 100%。
- `region_size_mb = 1` → 频繁 GC，吞吐骤降。
- `batch_buffer_kb = 1` → 每条记录都触发 flush，WAL 风暴。

**修复建议**：在 `apply_bitcask_params` 增加合理下界（如 `region_size_mb >= 16` / `flush_interval_ms >= 50` / `batch_buffer_kb >= 4`）。

---

### 🟡-3 — `execute_dedup_check` / `execute_dedup_find` 创建的 `TextDedupIndex` 在 DROP TABLE 时未清理

**位置**：
- `dedup_ops.rs:38-39` — `or_insert_with(|| TextDedupIndex::new(config))` 惰性创建
- `paper_ops/drop_table.rs:89-99` — `cascade_cleanup_indexes` 清理 vector/text/dedup 索引

**问题**：`execute_dedup_check` 创建的 `TextDedupIndex` 存储在 `self.dedup_indexes()`（`RwLock<HashMap<String, TextDedupIndex>>`）。`execute_drop_table` 调用 `cascade_cleanup_indexes`（`drop_table.rs:96-98`）清理 `dedup_indexes.remove(table)`，但 `execute_drop_table` 仅由 `paper_ops` 实现，`dedup_ops` 本身无清理逻辑。

**影响**：
- 若用户通过 `dedup_check` 创建去重索引后直接 DROP TABLE，`drop_table.rs` 的 `cascade_cleanup_indexes` 会清理 → 无泄漏。
- 但若用户通过其他路径 DROP TABLE（如直接调用存储层 API，绕过 `execute_drop_table`），`dedup_indexes` 中的 `TextDedupIndex` 永久残留（持有 `HashMap<String, ...>` 内存）。

**修复建议**：在 `PksDb::drop_table`（存储层入口）统一清理 `dedup_indexes`，而非依赖 `execute_drop_table` 调用。

---

### 🟡-4 — `build_target_hash_map` 使用 `Value` 作为 HashMap key，类型不稳定导致静默匹配失败

**位置**：`join/helpers.rs:113`

```rust
let mut target_map: HashMap<Value, Vec<HashMap<String, Value>>> =
    HashMap::with_capacity(estimated_cap);
// ...
target_map.entry(key_val.clone()).or_default().push(projected);
```

**问题**：`serde_json::Value` 作为 HashMap key 时，`Value::Number(1)` 和 `Value::Number(1.0)` 不等价（`Number` variant 内部表示不同）。若主表 join key 为 `1`（I64），目标表 join key 为 `1.0`（F64），`target_map.get(kv)` 在 `match_and_merge_rows` 返回 `None`，该行被静默丢弃（INNER JOIN）或填充 null（LEFT JOIN）。

**影响**：JOIN 结果集缺少预期行，无错误提示。用户看到"关联查询返回空"或"LEFT JOIN 出现大量 null"。

**修复建议**：在 `build_target_hash_map` 前统一 key 类型（如 `key_val.as_i64().or_else(|| key_val.as_f64().map(|f| f as i64))`），或使用规范化 string key。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| 无 | 0 | — | 全路径零单元测试 |

**缺口说明**：
- `execute_dedup_check` / `execute_dedup_find` 无单元测试。
- `execute_alt_index_build` / `lookup` / `stats` 无单元测试。
- `execute_camal_tune` / `execute_camal_status` 无单元测试。
- 🟡-1 ~ 🟡-4 场景无回归测试。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 4 | 输入验证 / 参数安全 / 内存泄漏 / 类型安全 |
| 🟢 P3 | 0 | — |

**整体评价**：`executor/dedup_graph_altindex_camal/` 接线完整、无安全漏洞。主要风险为 🟡-2 CAMAL 参数无下界校验（可能将存储引擎参数推向极端值）和 🟡-4 JOIN key 类型不稳定（静默丢行）。全模块零单元测试是长期维护风险。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/dedup_graph_altindex_camal/mod.rs` | 12 | 已读 |
| `src/executor/dedup_graph_altindex_camal/dedup_ops.rs` | 105 | 已读 |
| `src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs` | 251 | 已读 |
| `src/executor/dedup_graph_altindex_camal/camal_ops.rs` | 278 | 已读 |
| 合计 | 646 | — |
