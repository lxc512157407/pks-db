# executor/admin + backup*/diskann_ops + learner*/learning + dedup_graph_altindex_camal 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 范围：
> - `admin.rs`（66L）
> - `backup_helpers.rs`（285L）+ `backup_ops.rs`（300L）+ `backup_v3_sections.rs`（296L）
> - `diskann_ops.rs`（123L）
> - `learner.rs`（37L）+ `learning.rs`（92L）
> - `dedup_graph_altindex_camal/{mod,camal_ops,dedup_ops,graph_altindex_camal_ops}`（642L）
> 合计 1841L
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓调用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `admin.rs` — metrics 查询（性能快照 + 缓存命中率）
- `backup_helpers.rs` — .pksb 二进制格式 Table/Entity/KV 三段读写原语
- `backup_ops.rs` — execute_backup/execute_restore 端到端流程
- `backup_v3_sections.rs` — v3 扩展段（KG/TextIndex/GraphIndex）
- `diskann_ops.rs` — DiskANN 磁盘向量搜索
- `learner.rs` — UnifiedLearner trait + NoopUnifiedLearner
- `learning.rs` — TableLearningState（TransqlEngineState + WorkloadTunerState）
- `dedup_graph_altindex_camal/` — 文本去重/图流扩展/ALT-Index/CAMAL 调优

**没审什么**：各文件引用的 storage 层实现（camal_tuner/text_dedup/alt_index/graph_stream）已覆盖在 audit-reports 24/27/21，仅交叉验证生产调用点。

**前置说明**：
- audit-reports/02-executor.md 抽样精读了 backup_ops 和 call/actuate，但未覆盖 admin/diskann_ops/learner*/dedup_graph_altindex_camal
- audit-reports/27 覆盖 alt_index 数据结构，但未覆盖 executor 层的 execute_alt_index_build/lookup/stats 路由

---

## 1. 保留勿动 ✅

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|------|
| backup_helpers.rs OOM 防护 | `backup_helpers.rs:102-165` | MAX_NAME_LEN/MAX_DIM/MAX_VECTORS/MAX_META_LEN 四层上限，反序列化恶意备份不 panic |
| backup_ops.rs symlink 拒绝 | `backup_ops.rs:181-189` | `symlink_metadata` + `is_symlink()` 不解析符号链接，防 TOCTOU 读取 /etc/shadow |
| backup_ops.rs SM3 校验和 | `backup_ops.rs:106-120,201-213` | 写后读哈希 + 恢复前验证，防篡改和损坏 |
| backup_v3_sections.rs find_text_field | `backup_v3_sections.rs:215-228` | PRIORITY_FIELDS 白名单 `$text/content/text/body/description/title`，与 executor/index_text_if_present 一致 |
| diskann_ops.rs MAX_DISKANN_DIM | `diskann_ops.rs:29` | 4096 上限防止 `req.data.get("dim")` u64::MAX 触发 OOM |
| graph_altindex_camal_ops.rs MAX_ENTRIES | `graph_altindex_camal_ops.rs:112` | alt_index_build entries 100k 上限，防批量注入 |
| dedup_ops.rs 多字段回退 | `dedup_ops.rs:18-25` | query_text → data.content → data.text 三级回退，兼容不同调用方 |

---

## 2. 必须修（🔴）

### 🔴-1 — `admin.rs` execute_metrics 无 RBAC，任意登录用户可拿实例级监控快照

**file:line**: `admin.rs:18-65`

```rust
pub fn execute_metrics(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
    let perf = self.metrics.performance_snapshot();
    let cache = self.cache_manager.result_stats();
    // ... 直接返回 query_count/error_count/latency_percentiles/cache_hit_rate
}
```

**现象**：
- `dispatch.rs` 对 `DsqpOperation::Metrics` 直接调用 `execute_metrics`，不经过 `dispatch_guard.rs` 的 RBAC 检查
- 返回实例级 `MonitoringSystem` 快照（total_queries/total_errors/P50/P95/P99/cache 命中率）
- 低权限用户可枚举自身请求量、错误率、缓存命中率，结合错误时间差可做侧信道攻击

**影响面**：🔴 高。监控数据是横向移动的情报源。

**反证尝试**：
| 假设 | 验证 | 结果 |
|------|------|------|
| dispatch.rs 对 Metrics 有中间 RBAC 层 | grep `dispatch.rs` → `DsqpOperation::Metrics => self.execute_metrics(req)?` 直接调用 | 反证失败 |
| metrics 返回聚合值无安全风险 | total_queries + error_count + latency_percentiles 可区分不同业务负载 | 部分缓解但不推翻 |

**修复方向**：入口加 `self.check_permission("metrics", req.table)?` 或要求 admin 角色。

---

## 3. 应该修（🟠）

### 🟠-1 — `backup_ops.rs` execute_restore 全量读入内存，8GB 文件 OOM

**file:line**: `backup_ops.rs:202-215`

```rust
let all_bytes = std::fs::read(path)
    .map_err(|e| PksError::Internal(format!("读取备份文件失败: {}", e)))?;
if all_bytes.len() < 32 { ... }
let (content, stored_checksum) = all_bytes.split_at(all_bytes.len() - 32);
```

**现象**：
- `MAX_BACKUP_RESTORE_SIZE = 8 GiB`（:192），但 `std::fs::read` 一次性分配 `file_len` 字节 Vec
- 即使后续逐段解析有上限，read 本身在 32 位或内存紧张环境可触发 OOM
- 之后 `std::io::Cursor::new(content)` 再包一层，实际双倍内存（Vec + Cursor 内部引用）

**影响面**：🟠 中。生产备份通常 <1GB，但恶意/损坏文件可达 8GB。

**修复方向**：改用 `BufReader<File>` 流式读取，先读头部 magic，再逐段 `read_exact`。

---

### 🟠-2 — `backup_v3_sections.rs` rebuild_text_indexes 全表 scan 持写锁

**file:line**: `backup_v3_sections.rs:188-209`

```rust
let rows = self.storage.scan(&table_name)?;  // 全表扫描
// ...
let mut indexes = self.text_indexes().write()...  // 写锁重建
for row in &rows {
    let text = Self::find_text_field(row);
    if let Some(text) = text {
        index.insert_doc(row.key as u64, text);
    }
}
```

**现象**：
- restore 时对每个 text_tables 中的表全量 scan，再持 `text_indexes()` 写锁逐行 insert_doc
- 大表（百万行）scan 时间长，且写锁期间其他请求无法插入/查询文本索引
- 若 restore 过程中崩溃，部分表已重建、部分未重建，无 checkpoint 机制

**影响面**：🟠 中。restore 窗口期文本索引不可用。

---

## 4. 可以修（🟡）

### 🟡-1 — `camal_ops.rs` apply_bitcask_params 失败仅 warn，tune 仍返回 success

**file:line**: `camal_ops.rs:137-166`

```rust
if let Err(e) = self.storage.set_region_size(region_bytes) {
    tracing::warn!(error = %e, "CAMAL: region_size 应用失败");
}
```

**现象**：`set_region_size`/`set_gc_threshold`/`apply_camal_config` 任意一个失败，`execute_camal_tune` 仍返回 `status: "success"` 并附带 `improvement_pct`。调用方无法区分"真正调优成功"和"参数未应用但返回成功"。

**影响面**：🟡 低。参数应用失败是边缘情况（如 Pax 后端不支持 set_region_size），但语义不透明。

---

### 🟡-2 — `dedup_ops.rs` TextDedupIndex 无界增长

**file:line**: `dedup_ops.rs:33-40`

```rust
let index = indexes
    .entry(req.table.clone())
    .or_insert_with(|| TextDedupIndex::new(config));
let (doc_id, is_duplicate, duplicate_of) = index.insert(text);
```

**现象**：`TextDedupIndex::insert` 持续向内部 MinHash/LSH 添加文档，无淘汰机制。长期运行的 dedup_check 实例（如内容平台）会 OOM。

**影响面**：🟡 低-中。短期测试无影响，生产长期运行需上限或 TTL。

---

### 🟡-3 — `diskann_ops.rs` build_diskann_from_vector_store 每次搜索都全量重建

**file:line**: `diskann_ops.rs:93-122`

```rust
fn build_diskann_from_vector_store(&self, index: &mut DiskAnnIndex, table: &str) {
    // ...
    let snapshot = store.snapshot();
    if snapshot.is_empty() { return; }
    let vectors: Vec<(u64, Vec<f32>)> = snapshot;
    index.build(&vectors);  // 全量重建，O(n log n)
}
```

**现象**：`execute_diskann_search` 每次搜索前调用 `build_diskann_from_vector_store`（:56），对同一表重复 build。DiskANN build 复杂度 O(n log n)，n=10 万向量时 ~100ms，每查询多出 100ms 固定开销。

**影响面**：🟡 低。未上规模时无感；生产亿级向量需增量 build。

---

### 🟡-4 — `learner.rs` + `learning.rs` 死代码 + 同名异构

**file:line**: `executor/learner.rs:1-37` + `executor/learning.rs:1-93`

```rust
// learner.rs
pub trait UnifiedLearner: Send + Sync { ... }
pub struct NoopUnifiedLearner;

// learning.rs
pub struct TableLearningState {
    pub transql: TransqlEngineState,
    pub workload: WorkloadTunerState,
}
```

**现象**：
- `UnifiedLearner` 在 `executor/learner.rs` 定义，但 `storage/vector/self_learning/unified.rs:64` 定义了同名 `struct UnifiedLearner`（不同字段、不同方法）
- `NoopUnifiedLearner` 全仓零 `impl UnifiedLearner for ...`（除自身）
- `TableLearningState` 在 `executor/state.rs:102` 作为字段存在，但仅 `state.rs:232` 初始化，零读取/使用
- `TransqlEngineState` / `WorkloadTunerState` 通过 `#[doc(hidden)] pub` 暴露给 tests，但 tests 中未见引用

**影响面**：🟡 低。命名空间污染，但无正确性风险。

---

### 🟡-5 — `graph_altindex_camal_ops.rs` alt_index_lookup 用 write() 锁阻塞构建

**file:line**: `graph_altindex_camal_ops.rs:164-169`

```rust
let mut indexes = self
    .alt_indexes()
    .write()  // ← 读查询用写锁
    .map_err(|e| ...)?;
if let Some(idx) = indexes.get_mut(&req.table) {
    match idx.lookup(key) { ... }
}
```

**现象**：注释承认 `lookup()` 需要 `&mut self`（可能触发 build），但实际 `AltIndex::lookup` 应可拆分为纯只读路径。当前所有 lookup 请求与 build 互斥，高并发下读查询被阻塞。

---

## 5. 12类grep速查

| 类别 | 结果 | 备注 |
|------|------|------|
| 建好没接线 | 🟡-4 | learner/learning 定义了 trait/struct 但零生产使用 |
| 逻辑对物理没兑现 | 🟠-1 | restore 逻辑正确但物理内存分配一次到位 |
| 假流式/全量物化 | 🟠-2 | rebuild_text_indexes 全表 scan 物化到内存再重建 |
| fail-open | 🔴-1 | admin/metrics 无权限门控 |
| 哈希碰撞 | 无 | 无哈希逻辑 |
| fire-and-forget | 无 | 无 spawn |
| TOCTOU | 无 | 不涉及 |
| 续传/检查点 | 无 | 不涉及 |
| 注释欺骗 | 🟡-1 | camal_ops apply 失败返回 success，注释未说明可能降级 |
| 注入面 | 无 | 无 SQL/命令拼接 |
| 死代码带 bug | 🟡-4 | learner/learning 死代码 + 同名异构 |
| 资源/缓存生命周期 | 🟡-2/3 | dedup 无界增长 + diskann 每次全量重建 |

---

## 6. 优先级矩阵

| 优先级 | 编号 | 摘要 | 工作量 | ROI |
|--------|------|------|--------|-----|
| P0 | 🔴-1 | admin/metrics 无 RBAC | 15 min | 高（监控情报泄漏） |
| P1 | 🟠-1 | backup restore 全量读入内存 | 30 min | 中（OOM 风险） |
| P1 | 🟠-2 | rebuild_text_indexes 全表 scan 持写锁 | 20 min | 中（restore 窗口期不可用） |
| P2 | 🟡-1 | camal apply 失败返回 success | 10 min | 低 |
| P2 | 🟡-2 | TextDedupIndex 无界增长 | 20 min | 中 |
| P3 | 🟡-3 | diskann 每次搜索全量重建 | 30 min | 低 |
| P4 | 🟡-4 | learner/learning 死代码 | 5 min | 低 |
| P4 | 🟡-5 | alt_index_lookup write() 锁过度 | 15 min | 低 |

---

## 7. 反证尝试记录

| 结论编号 | 假设 | 验证方法 | 结果 |
|----------|------|----------|------|
| 🔴-1 | dispatch.rs 对 Metrics 有 RBAC | grep `dispatch.rs` → `DsqpOperation::Metrics => self.execute_metrics(req)?` | 反证失败 |
| 🔴-1 | metrics 数据聚合无安全风险 | total_queries + error_count + latency 可作侧信道 | 部分缓解 |
| 🟠-1 | std::fs::read 有内部上限 | grep std::fs::read → 一次性分配 Vec::with_capacity(file_len) | 反证失败 |
| 🟠-1 | 8GB restore 在 64 位系统安全 | 32 位编译或内存紧张容器仍 OOM | 部分缓解 |
| 🟠-2 | rebuild_text_indexes 很快所以无感 | backup_v3_sections.rs:188 scan + :201 insert_doc 无进度反馈 | 反证失败 |
| 🟡-1 | camal apply 失败极少发生 | apply_bitcask_params 调 storage.set_region_size，Pax 后端返回 Err | 确认存在 |
| 🟡-2 | TextDedupIndex 有 TTL | grep text_dedup.rs → insert 仅 add，无 remove/expire | 反证失败 |
| 🟡-3 | diskann build 有缓存 | build_diskann_from_vector_store 无 build_time/last_build 字段 | 反证失败 |
| 🟡-4 | learner/learning 被 vector/self_learning 使用 | grep storage/vector/self_learning → 用自身 UnifiedLearner，不引用 executor/learner.rs | 反证失败 |

---

## 8. 结论

8 文件覆盖管理 API、备份恢复、DiskANN 向量搜索、学习器接口和杂项操作。

**头条**：
1. **admin/metrics 无 RBAC**（🔴-1）：任意登录用户可枚举实例级性能指标
2. **backup restore 全量读入内存**（🟠-1）：8GB 备份一次性 OOM 风险

**次要**：
- restore 重建文本索引全表 scan 持写锁（🟠-2）
- camal 参数应用失败仍返回 success（🟡-1）
- TextDedupIndex 无界增长（🟡-2）
- DiskANN 每次搜索全量重建（🟡-3）
- learner/learning 死代码 + 同名异构（🟡-4）
