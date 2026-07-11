# PKS-DB 主业务代码逐行审查报告

> 审查日期: 2026-06-17
> 审查范围: src/lib.rs, src/engine.rs, src/error.rs, src/executor/*.rs 全部主业务模块
> 审查标准: project_rules.md + pks-db-rules.md + Rust 行业最佳实践
> 审查视角: 客观独立，逐行阅读源码，不参考现有总结文档

---

## 📌 批次 8 修复状态跟踪（2026-06-18 更新）

> 本批次修复源: `questions/8.md`（30 个问题）｜ 验证方法: 铁律九/十 独立交叉验证
> 完整修复总结见: [PROJECT_STATUS.md - 批次 8 修复总结](./PROJECT_STATUS.md#🛠️-批次-8-修复总结2026-06-18)

### 已修复（18 项）— 本文档对应章节

| 编号 | 本文档章节 | 修复要点 |
|------|-----------|----------|
| ✅ H23/SL2 | — (feedback_query) | 采样 16:1，见 `self_learning/core.rs` |
| ✅ H25 | 第五轮新增 | snapshot 只取一次复用 |
| ✅ H26 | 第六轮新增 | assert panic → 优雅返回 |
| ✅ H28/IVFPQ1 | [IVFPQ1](#ivfpq1-search-中候选不足-k-时额外探测一次) | 循环扩展 nprobe（最多 8 轮） |
| ✅ IVFPQ4 | [IVFPQ4](#ivfpq4-update_top_k_distances-每次-push-都-sort) | 手动 max-heap sift_down |
| ✅ H40 | [H40](#h40-bloom-filter-false-negative-时静默返回空结果) | 判负继续搜索保召回 |
| ✅ H54 | — (random_init_neighbors) | Vec::contains → HashSet |
| ✅ H55 | — (optimize_neighbors) | optimize_rounds 可配置 |
| ✅ H57 | — (kmeans 初始化) | 间隔采样 + 确定性微扰 |
| ✅ H59 | — (cold_blocks) | Vec → HashSet，O(1) 删除 |
| ✅ H61 | — (auto_tune k1) | 根据查询长度双向调整 |
| ✅ SL4 | [SL4](#sl4-tuningrecommendationdefault-ef_search--0--feedback-丢弃推荐) | Default ef_search 0→100 |
| ✅ SC1 | [SC1](#sc1-hash_vector-步长为-4丢失-75-维度信息) | 遍历全维度 |
| ✅ SC2 | [SC2](#sc2-evict-的优先级计算中-accept_rate-权重过低) | elapsed 归一化 [0,1] |
| ✅ PDX1 | [PDX1](#pdx1-update_dimension_stats-每次-insert_batch-遍历所有-block) | Welford 持久化 mean/M2/count |
| ✅ PDX2 | [PDX2](#pdx2-search-方法为所有向量创建-candidates-后再逐维度剪枝) | zone map 预剪枝 oversample=3k |
| ✅ L24 | [L24](#l24-router_searchrs-quake_stats-仅用于-debug-日志) | cfg(debug_assertions) 包裹 |
| ✅ TQ1 | [TQ1](#tq1-generate_rotation-对非-2-幂维度返回缩放单位矩阵) | 统一 Hadamard 构造 |

### 交叉验证发现的假修复（已二次修正）

- **PDX2**: 初版 `let _ = centroid_dist_sq` 丢弃结果（铁律八违规），已重写
- **PDX1**: 初版 Welford mean 恒置 0 + M2 差一，已持久化三字段
- **H57**: 初版扰动为死代码（`k.min(n)` 使 `if i>=n` 永假），已改为间隔采样

### 误报/已修复（6 项）— 非真 Bug

| 编号 | 原因 |
|------|------|
| ⚠️ H24 | `byte[0]==1` 是 bincode 编码格式标识，非 magic number 问题 |
| ⚠️ H32 | DirectIndex 超容量返回 None 是有测试覆盖的设计行为 |
| ⚠️ H33 | WAL Drop 唤醒信号已在 `drain_remaining` 中正确处理 |
| ⚠️ H27/IVFPQ3 | kmeans stride 采样是合理初始化策略 |
| ⚠️ QA2 | 已被 M29 修复（FNV 哈希伪随机） |

---

## 一、审查文件清单

| 文件 | 行数 | 功能 |
|------|------|------|
| src/lib.rs | ~178 | C ABI 入口 + 全局 DB |
| src/engine.rs | ~200 | PksDb 引擎核心 |
| src/error.rs | ~67 | 错误类型 |
| src/executor/mod.rs | ~173 | 执行器 + 全局状态 |
| src/executor/dispatch.rs | ~391 | 核心路由 |
| src/executor/dispatch_post.rs | ~229 | 后置处理 |
| src/executor/dispatch_validate.rs | ~200 | dry_run/explain |
| src/executor/insert.rs | ~183 | Insert/Upsert |
| src/executor/select.rs | ~300 | Select |
| src/executor/update.rs | ~117 | Update |
| src/executor/delete.rs | ~94 | Delete |
| src/executor/aggregate.rs | ~364 | 聚合 |
| src/executor/transaction.rs | ~133 | 事务 |
| src/executor/vector_ops/search_ops.rs | ~379 | 向量搜索 |
| src/executor/vector_search.rs | ~120 | 范围/去重 |
| src/executor/graph_rag.rs | ~200 | GraphRAG |
| src/executor/agent_memory.rs | ~200 | Agent 记忆 |
| src/executor/backup_ops.rs | ~200 | 备份恢复 |
| src/executor/call.rs | ~194 | 远程调用 |
| src/executor/actuate.rs | ~200 | 外部动作 |
| src/executor/utils.rs | ~200 | 工具函数 |
| src/executor/compound/single_table.rs | ~180 | 复合查询 |
| src/executor/join/helpers.rs | ~180 | JOIN 辅助 |
| src/executor/pipeline/*.rs | ~258 | Pipeline |
| src/executor/pipeline/saga_ops.rs | ~200 | Saga |

---

## 二、问题汇总（按严重程度排序）

### 🔴 Critical（严重 - 必须立即修复）

#### C1: FFI 安全 - UTF-8 解析失败静默返回空字符串
- **文件**: src/lib.rs:48-49
- **代码**: 
```rust
let path_str = std::str::from_utf8(path_bytes).unwrap_or("");
if path_str.is_empty() {
    PksDb::open_memory()
}
```
- **问题**: 当传入非法 UTF-8 字节时，`unwrap_or("")` 会静默回退到内存模式，用户以为打开了磁盘数据库，实际是内存数据库，数据丢失风险极高。
- **修复建议**: UTF-8 解析失败应返回错误码（如 -2），而非静默回退。
- **测试建议**: 传入非法 UTF-8 字节序列，验证返回非 0 错误码。

#### C2: Insert 批量写入逐条调用，性能与声称严重不符
- **文件**: src/executor/insert.rs:50-56
- **代码**:
```rust
let batch_refs: Vec<(i64, HashMap<String, Value>)> = batch;
for (key, values) in &batch_refs {
    self.storage
        .insert_with_txn(&req.table, *key, values.clone(), req.transaction_id())?;
}
```
- **问题**: 
  1. 注释声称"批量写入优化"，实际是 for 循环逐条 insert，完全没有批量接口
  2. 每条 `values.clone()` 产生不必要的内存复制
  3. PROJECT_STATUS 声称 "KV 写入 9.1M ops/s"，此实现远达不到
- **修复建议**: 存储层应提供真正的批量写入接口 `insert_batch_with_txn`，一次性提交。
- **测试建议**: 1000 条批量插入 benchmark，对比逐条 vs 批量。

#### C3: execute_vector_search 持有写锁期间进行 TranSQL 推理，严重阻塞并发
- **文件**: src/executor/vector_ops/search_ops.rs:75-130
- **代码**:
```rust
let mut stores = VECTOR_STORES.write()...;  // 持有写锁
let store = stores.get_mut(&store_key)...;
let mut store = store.lock();  // 再加 Mutex
// ... TranSQL 推理（耗时操作）...
let transql = TRANSQL_ENGINE.write()...;  // 又一把写锁
```
- **问题**: 
  1. 读操作（VectorSearch）却获取 `VECTOR_STORES.write()`，会阻塞所有其他读写操作
  2. 持有写锁期间还获取 `TRANSQL_ENGINE.write()`，嵌套锁易死锁
  3. TranSQL 推理是 CPU 密集型操作，不应该在向量存储锁内进行
- **修复建议**: 
  1. 读操作应用 `read()` 而非 `write()`
  2. 先 clone store_arc，释放 stores 锁后再做 TranSQL 推理
  3. 参考已经修复的 execute_vector_range_search（vector_search.rs:38-58）正确模式
- **测试建议**: 并发 VectorSearch 压测，验证无死锁、无串行化。

#### C4: execute_vector_dedup 逻辑不一致 - 有读锁却调用了 store.find_near_duplicate 的 &mut self
- **文件**: src/executor/vector_search.rs:77-105
- **代码**:
```rust
let _index_read_guard = INDEX_REBUILD_LOCK.read();  // 读锁
// ...
let mut store = store_arc.lock();  // 但这里又用了 Mutex 互斥
```
- **问题**: 注释说"A81: 使用读锁 + 内部 Mutex，不阻塞并发向量操作"，但 `store_arc.lock()` 本身就是排他锁，与 range_search 相比 dedup 完全没有并发优势。注释误导。
- **修复建议**: 明确说明 dedup 需要互斥，或改为真正并发安全的实现。

#### C5: execute_vector_search 返回值不消费 - `intent_to_params` 的返回值未用于实际搜索
- **文件**: src/executor/vector_ops/search_ops.rs:103-110
- **代码**:
```rust
let params = transql.intent_to_params(intent);
let expansion = if !req.filters.is_empty() {
    let base = k.max(10);
    (base as f32 * params.ef_multiplier.max(1.0)) as usize  // 这里用了
} else {
    k  // 无过滤时完全忽略 params
};
```
- **问题**: RL 调参 `params` 在无过滤场景下完全未被消费，等于 RL 学习白做。这违反了项目铁律八"假修复红线"——RL 推理输出未被实际搜索路径消费。
- **修复建议**: 无过滤场景也应使用 `params.ef_multiplier` 影响 HNSW 的 ef 参数。

---

### 🟠 High（高 - 需尽快修复）

#### H1: 全局静态状态过多，违反可测试性原则
- **文件**: src/executor/mod.rs:53-97
- **问题**: 11 个 `once_cell::sync::Lazy<RwLock<HashMap<...>>>` 全局静态：
  - VECTOR_STORES, TEXT_INDEXES, DEDUP_INDEXES, GRAPH_INDEXES, ALT_INDEXES, CAMAL_TUNERS, IDEMPOTENCY_CACHE, INDEX_REBUILD_LOCK, KG_GRAPHS, GRAPH_RAG_ENGINES, COLUMNAR_TABLES, EMBED_MANAGER, EMBED_CONFIG
- **影响**: 
  1. 测试之间状态污染（一个测试修改全局，影响下一个）
  2. 无法并行运行测试
  3. 无法支持多数据库实例（所有实例共享全局状态）
- **修复建议**: 将全局状态移入 `PksDb` / `DsqpExecutor` 结构体，通过 Arc 共享。
- **测试建议**: 两个 PksDb 实例互相隔离测试。

#### H2: dispatch.rs execute() 函数 200+ 行，严重违反铁律三（≤50 行）
- **文件**: src/executor/dispatch.rs:60-150
- **问题**: `execute` 函数包含幂等检查、表校验、危险确认、沙箱检查、CryptoGuard、SM9、路由分发、后置处理等 8 个职责，圈复杂度极高。
- **影响**: 违反 pks-db-rules.md 铁律三（≤30 行）和 project_rules.md 铁律三（≤50 行）。
- **修复建议**: 拆分为 `pre_process()` / `secure_check()` / `route()` / `post_process()` 子函数。

#### H3: route_operation 函数 90 行 + 巨型 match，违反铁律三
- **文件**: src/executor/dispatch.rs:153-242
- **问题**: 单个 match 包含 60+ 个操作分支。
- **修复建议**: 按操作类别分组（CRUD/事务/向量/图/列存），每组委托给子路由。

#### H4: search_ops.rs execute_vector_search 函数 200+ 行，严重违反铁律三
- **文件**: src/executor/vector_ops/search_ops.rs:52-260
- **问题**: 单函数 200+ 行，包含维度检查、锁获取、TranSQL 推理、算法路由、搜索执行、重排序、反馈、分页等。
- **修复建议**: 拆分为 `prepare_vector_query` / `select_algorithm` / `execute_search` / `postprocess_results`。

#### H5: select.rs execute_select 函数 150+ 行，违反铁律三
- **文件**: src/executor/select.rs:46-150
- **问题**: 包含复合查询、JOIN、PK 短路、GSI、扫描、排序、投影、distinct、分页等 9 个步骤。
- **修复建议**: 每个步骤提取为独立函数。

#### H6: execute_filtered_scan 双重过滤，浪费 CPU
- **文件**: src/executor/select.rs:191-242
- **代码**:
```rust
let rows = self.storage.scan_filtered(&req.table, &filters)?;  // 第一次过滤
// ...FilterOptimizer 分析...
let mut bitmap = ffx_engine::Bitmap::new_false(rows.len());
for (idx, row) in rows.iter().enumerate() {  // 第二次过滤（已过滤的数据再过滤）
    let matched = filters.iter().all(...);
    bitmap.set(idx, matched);
}
```
- **问题**: `scan_filtered` 已经过滤过了，又用 Bitmap 再过滤一次，等于做了两遍工作。FilterOptimizer 的候选信息（`stats.final_candidates`）根本没用来优化扫描。
- **修复建议**: 要么 scan_filtered 用 FilterOptimizer 的候选做裁剪，要么去掉第二次 Bitmap 过滤。

#### H7: aggregate.rs compute_agg_value 和 compute_agg_value_joined 重复代码
- **文件**: src/executor/aggregate.rs:13-115
- **问题**: 两个函数逻辑几乎完全相同，只是输入类型不同（`&Row` vs `&HashMap`）。120 行重复代码。
- **修复建议**: 抽象 trait `Aggregatable`，或用泛型 + 闭包提取字段值。

#### H8: backup_ops.rs write_table_section 逐字节写入，性能极差
- **文件**: src/executor/backup_ops.rs:155-180
- **代码**:
```rust
for &v in vec {
    w.write_all(&v.to_le_bytes()).map_err(Self::io_err)?;  // 每个 f32 一次 syscall
}
```
- **问题**: 向量数据逐个 f32 写入，100 万维向量 = 100 万次 write 系统调用。
- **修复建议**: 使用 `bytemuck::cast_slice` 或 `Vec::as_slice` 整块写入字节数据。

#### H9: actuate.rs execute_webhook 手写 HTTP，安全隐患
- **文件**: src/executor/actuate.rs:134-180
- **问题**: 
  1. 用 `TcpStream` 手写 HTTP/1.1 协议，没有处理 chunked encoding、重定向、SSL 证书验证
  2. `read_to_string` 没有大小限制，恶意服务器可返回超大响应导致 OOM
  3. 没有超时全局控制，只有 read/write 各 15s
- **修复建议**: 强制使用 reqwest（列入默认依赖），移除手写 HTTP。

#### H10: pipeline_serial.rs Abort 回滚逻辑有数据竞争
- **文件**: src/executor/pipeline/pipeline_serial.rs:180-200
- **问题**: 回滚时使用 `done_step.filters` 定位已写入数据，但 insert 操作的 filters 通常是空的，回滚会失败。`reverse_operation` 把 insert 反转为 delete，但 delete 要求 filters 非空（H1 的安全检查），形成逻辑死锁。
- **修复建议**: 在 step 执行后捕获实际写入的 key 列表，回滚时按 key 精确删除。

#### H11: saga_ops.rs capture_saga_snapshot 用 filters 查询，无法捕获精确快照
- **文件**: src/executor/pipeline/saga_ops.rs:88-120
- **问题**: 与 H10 类似，update/delete 用 filters 查询原始数据，但如果 update 修改了 filters 字段本身，快照就失真。补偿时用快照覆盖可能恢复错误数据。
- **修复建议**: 存储层应支持按主键批量查询，saga 用执行前的实际 key 集合做快照。

#### H12: 全局 GSI 使用 std::sync::Mutex，可能中毒
- **文件**: src/executor/select.rs:27-30
- **代码**:
```rust
static GSI: Lazy<std::sync::Mutex<GlobalSecondaryIndex>> = ...;
GSI.lock().unwrap()  // 多处 .unwrap()
```
- **问题**: `std::sync::Mutex` 在 panic 时会中毒，后续所有 lock 都失败。代码中 `GSI.lock().unwrap()` 在 15+ 处使用，一旦某次 panic 整个数据库不可用。
- **修复建议**: 改用 `parking_lot::Mutex`（不会中毒），或处理 PoisonError。

#### H13: ensure_global_secondary_index 全表扫描重建索引，性能灾难
- **文件**: src/executor/select.rs:46-54
- **代码**:
```rust
fn ensure_global_secondary_index(&self, table: &str) -> PksResult<()> {
    if GSI.lock().unwrap().total_entries() > 0 {
        return Ok(());  // 已有数据就跳过
    }
    for row in self.storage.scan(table)? {
        update_global_secondary_index(&row);  // 全表扫描重建
    }
}
```
- **问题**: 
  1. 每次 select 只要有 filters 就触发此函数
  2. 冷启动时全表扫描，100 万行数据会阻塞数秒
  3. `total_entries() > 0` 判断是全局的，A 表有数据时 B 表永远跳过重建（错误）
  4. 逐行调用 `update_global_secondary_index`，每次都 lock GSI，性能极差
- **修复建议**: 
  1. 按 table 维护初始化标志
  2. 提供 `build_from_records_batch` 批量接口
  3. 后台异步重建，不阻塞查询

---

### 🟡 Medium（中 - 建议修复）

#### M1: execute_upsert 函数 80+ 行，违反铁律三
- **文件**: src/executor/insert.rs:60-140
- **修复建议**: 拆分 insert 分支和 update 分支为独立函数。

#### M2: dispatch.rs execute() 中 CryptoGuard + SM9 校验混入主流程
- **文件**: src/executor/dispatch.rs:90-130
- **问题**: 加密相关逻辑 40+ 行直接写在 execute() 里，耦合度高。
- **修复建议**: 提取为 `crypto_pre_check(req)` 子函数。

#### M3: aggregate.rs build_grouped_results 没有处理空字段
- **文件**: src/executor/aggregate.rs:210-230
- **问题**: `field.unwrap_or("")` 当字段名缺失时用空字符串，Sum/AVG 会返回 0 而非 Null，语义不清。
- **修复建议**: 字段缺失时返回 Value::Null 并打 warning。

#### M4: select.rs distinct 使用字符串拼接做去重，内存爆炸
- **文件**: src/executor/select.rs:113-125
- **代码**:
```rust
let mut seen = HashSet::new();
data.retain(|row| {
    let key: String = pairs.iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>().join(",");
    seen.insert(key)
});
```
- **问题**: 对每行生成字符串 key，大表会分配大量临时 String。
- **修复建议**: 用 `Vec<u8>` 或哈希值代替字符串拼接。

#### M5: vector_ops/search_ops.rs 算法路由分支过多，圈复杂度过高
- **文件**: src/executor/vector_ops/search_ops.rs:130-200
- **问题**: navi_x/adaptive/dabs/mips/search 等多分支 if-else，可读性差。
- **修复建议**: 用策略模式或 HashMap<&str, fn> 分发。

#### M6: call.rs call_internal "version" 硬编码 "PKS-DB v1.0.0"
- **文件**: src/executor/call.rs:154
- **代码**: `"version" => json!("PKS-DB v1.0.0")`
- **问题**: Cargo.toml 中 version = "0.6.0"，这里写死 "1.0.0"，版本不一致。
- **修复建议**: 用 `crate::PKS_DB_VERSION` 常量。

#### M7: transaction.rs 事务 ID 来源不可信
- **文件**: src/executor/transaction.rs:23-29
- **代码**:
```rust
let txn_id = req.data.get("transaction_id")
    .and_then(|v| v.as_str())
    .map(|s| s.to_string())
    .unwrap_or_else(...);
```
- **问题**: 客户端可以传入任意字符串作为 txn_id，可能伪造他人事务。
- **修复建议**: 服务端生成 txn_id，不接受客户端传入（或验证格式）。

#### M8: backup_ops.rs 备份文件没有校验完整性
- **文件**: src/executor/backup_ops.rs:96-130
- **问题**: 写入备份后没有计算 checksum，restore 时也不验证。
- **修复建议**: 写入末尾追加 SHA256 校验和，restore 时验证。

#### M9: agent_memory.rs execute_subscribe 函数 100+ 行，违反铁律三
- **文件**: src/executor/agent_memory.rs:48-160
- **修复建议**: 拆分 watch_push / watch_stop / pull 三个子函数。

#### M10: actuate.rs execute_script 缺少沙箱限制
- **文件**: src/executor/actuate.rs（未读完，但 ActionType::Script 分支存在）
- **问题**: 执行外部脚本如果没有严格沙箱，RCE 风险。
- **修复建议**: 限制可执行命令白名单，超时控制，资源限制。

#### M11: saga_ops.rs parse_operation 未涵盖全部操作
- **文件**: src/executor/pipeline/saga_ops.rs:14-38
- **问题**: 缺少 Upsert、Backup、Restore、VectorCompact 等操作，saga 中用这些操作会报错。
- **修复建议**: 补全所有 DsqpOperation 分支。

#### M12: search_ops.rs RL feedback 用 data.len() / k 近似 recall 不准确
- **文件**: src/executor/vector_ops/search_ops.rs:235
- **代码**: `let recall = (data.len() as f32 / k as f32).min(1.0);`
- **问题**: data 是过滤+分页后的结果，不是原始召回数，recall 计算错误，RL 学习信号失真。
- **修复建议**: 用分页前的 results.len() 计算 recall。

#### M13: join/helpers.rs build_target_hash_map 无限 join 风险
- **文件**: src/executor/join/helpers.rs:127-155
- **问题**: 没有结果集大小限制，大表 JOIN 可能产生笛卡尔积爆炸。
- **修复建议**: 添加 max_join_result 配置，超限报错。

---

### 🟢 Low（低 - 建议改进）

#### L1: error.rs 缺少 From<bincode::Error> 实现
- **文件**: src/error.rs
- **修复建议**: 添加 `From<bincode::Error>` 方便 `?` 操作符。

#### L2: 多处 `unwrap_or("")` 静默失败
- **文件**: src/lib.rs:49, dispatch.rs 多处
- **修复建议**: 记录日志或返回错误。

#### L3: engine.rs save_vector_stores 失败只 warn 不返回错误
- **文件**: src/engine.rs:90-96
- **代码**: `if let Err(e) = ... { tracing::warn!(...); }`
- **问题**: 持久化失败被吞掉，调用方以为 flush 成功。
- **修复建议**: 返回 PksResult，让调用方决定。

#### L4: utils.rs detect_join_tables 把所有 fields 中的非主表当作 JOIN 表
- **文件**: src/executor/utils.rs:110-118
- **问题**: 用户在 fields 中写了一个不存在的表名，会被误判为 JOIN，报错"找不到路径"而非"表不存在"。
- **修复建议**: 校验表名是否在 ENTITY_GRAPH 中。

#### L5: select.rs execute_filtered_scan 中 FilterOptimizer 输出被忽略
- **文件**: src/executor/select.rs:200-205
- **代码**: `let (candidates, stats) = optimizer.filter(...);`
- **问题**: `stats` 只用于 debug 日志，没有影响执行计划。
- **修复建议**: 用 candidates 做 region 裁剪。

#### L6: aggregate.rs build_approx_results 阈值硬编码 100_000
- **文件**: src/executor/aggregate.rs:265
- **问题**: 魔法数字，应提取为命名常量。
- **修复建议**: `const APPROX_AGG_THRESHOLD: usize = 100_000;`

#### L7: 多处中文注释与英文变量名混用
- **文件**: 全局
- **问题**: 项目规则要求注释中文，但部分文件用英文注释（如 backup_ops.rs 部分）。
- **修复建议**: 统一为中文。

#### L8: transaction.rs 没有事务超时机制
- **文件**: src/executor/transaction.rs
- **问题**: 客户端 begin 后不 commit/rollback，事务会永久占用资源。
- **修复建议**: 添加事务 TTL，超时自动回滚。

#### L9: dispatch_post.rs handle_cache_and_idempotent 全表扫描清理过期缓存
- **文件**: src/executor/dispatch_post.rs:165-172
- **代码**: `cache.retain(|_, (_, ts)| ts.elapsed().as_secs() < 86400);`
- **问题**: 每次有 idempotency_key 的请求都全表扫描，O(n) 复杂度。
- **修复建议**: 用后台任务定期清理，或用带 TTL 的缓存库。

---

## 三、统计汇总

| 严重程度 | 数量 |
|---------|------|
| Critical | 5 |
| High | 13 |
| Medium | 13 |
| Low | 9 |
| **总计** | **40** |

### 按类别分布

| 类别 | 数量 |
|------|------|
| 可测试性（全局状态） | 3 |
| 异常处理 | 4 |
| 并发风险（锁/死锁） | 4 |
| 边界与空值 | 3 |
| 副作用 | 2 |
| 代码复杂度（铁律违反） | 8 |
| 性能问题 | 6 |
| 安全问题 | 3 |
| 命名与一致性 | 3 |
| 数据正确性 | 4 |

---

## 四、关键风险点

### 1. 性能声称与实现严重不符
- PROJECT_STATUS 声称 "KV 写入 9.1M ops/s"，但 insert.rs 是逐条 for 循环写入
- 声称 "向量搜索 3,900 ops/s"，但 search_ops.rs 持有写锁做 TranSQL 推理，并发性极差
- 声称 "批量写入优化"，实际无批量接口

### 2. 铁律违反严重
- pks-db-rules.md 铁律三：函数 ≤30 行
- project_rules.md 铁律三：函数 ≤50 行
- 实际：execute_vector_search 200+ 行，execute_select 150+ 行，execute() 200+ 行，route_operation 90+ 行

### 3. 全局状态污染
- 13+ 个全局 `Lazy<RwLock<HashMap>>` 静态变量
- 无法支持多实例、无法并行测试、状态泄漏风险

### 4. 假修复痕迹
- execute_vector_search 中 TranSQL RL 推理结果在无过滤场景未被消费（铁律八违反）
- execute_filtered_scan 中 FilterOptimizer 输出仅用于日志（铁律八违反）
- CryptoGuard SM3 哈希计算后只存全局变量，不影响数据写入（铁律八违反）

### 5. 事务/Saga 补偿不可靠
- snapshot 用 filters 查询，update 修改 filters 字段后快照失真
- insert 的 reverse 是 delete，但 delete 要求 filters 非空，逻辑死锁

---

## 五、修复优先级建议

### P0（立即修复 - 数据安全）
1. C1: FFI UTF-8 解析静默失败
2. C2: 批量写入性能
3. C3: 向量搜索锁粒度
4. H10/H11: Saga/Pipeline 回滚不可靠

### P1（本周修复 - 核心质量）
5. H1: 全局状态重构
6. H2-H5: 长函数拆分
7. H6: 双重过滤浪费
8. H9: HTTP 客户端安全

### P2（下周修复 - 健壮性）
9. H12/H13: GSI 中毒与冷启动
10. M1-M13: 中等问题
11. L1-L9: 低优先级改进

---

## 六、可测试性评分

**评分: 35/100**

扣分原因：
- 全局静态状态过多（-25）
- 长函数难以单元测试（-15）
- 外部副作用（HTTP/文件/网络）混入业务逻辑（-15）
- 时间/随机数未抽象（-10）

加分项：
- 错误类型统一（+15）
- 存储层抽象为 trait（+20）
- 部分模块已有 #[cfg(test)] 测试（+15）
- 函数命名清晰（+10）
- 有 dry_run/explain 辅助测试（+15）

---

## 七、建议的测试类型

1. **并发测试**: VectorSearch 多线程压测，验证锁无死锁
2. **边界测试**: 空表、空 filters、超大 limit、0 维向量
3. **异常测试**: UTF-8 非法字节、磁盘满、网络超时
4. **事务测试**: Saga 补偿后数据一致性、事务超时
5. **性能测试**: 批量写入 vs 逐条、GSI 冷启动耗时
6. **安全测试**: 跨实例数据隔离、txn_id 伪造
7. **回归测试**: 铁律三函数长度、铁律八假修复检测

---

## 八、扩展审查：Protocol / MCP / Entity / Cache / Crypto / 执行引擎 模块

### Protocol 模块

#### PR1: DsqpOperation Display 实现与 saga_ops 不一致
- **文件**: src/protocol/operation.rs:90-141
- **问题**: Display 中 `VectorSearch => "vectorsearch"`（小写无分隔符），saga_ops `parse_operation` 用 `"vectorsearch" | "vector_search"` 两种格式。两个模块的字符串不一致，添加新操作需改两个地方。
- **建议**: 统一用 Display 的字符串，saga_ops 直接匹配。

#### PR2: DsqpRequest 字段过多（50+ 字段）
- **文件**: src/protocol/request.rs
- **问题**: 结构体包含 50+ 字段，包括：基础 CRUD 字段、向量相关、图相关、KG、列存、Pipeline、备份、事务等。几乎每次新增操作都加字段，违反开闭原则。
- **建议**: 将字段按操作类型拆分为 enum variant 的子结构体。

#### PR3: DsqpResponse 字段同样过多（15+ 字段）
- **文件**: src/protocol/response.rs
- **问题**: `ok` 和 `err` 构造方法每次都要手动填满所有 15+ 字段，冗长易错。
- **建议**: 提供构造器 Builder 模式。

#### PR4: parse_filter 递归算法无尾递归优化风险
- **文件**: src/protocol/filter.rs:66-200
- **问题**: 虽然有 MAX_FILTER_DEPTH=32 限制，但深层嵌套的 `$and`/`$or` 会创建大量临时 Vec 和 HashMap。一个 $and 包含 10 个 $or 各含 10 个条件的请求会创建 100 个子 Vec。
- **建议**: 添加总条件数上限，防止 CPU 消耗爆炸。

#### PR5: audit_log 时间戳格式不规范
- **文件**: src/protocol/audit_log.rs:125-130
- **代码**: `format!("{}s+{}ms", dur.as_secs(), dur.subsec_millis())`
- **问题**: 自定义格式 `"1234567890s+123ms"` 不是 ISO 8601，外部工具无法解析。
- **建议**: 使用 chrono 或标准 RFC 3339 格式。

#### PR6: DsqpErrorCode 向后兼容 fallback 把所有未知码映射为 InternalError
- **文件**: src/protocol/response_error_code.rs:163-164
- **问题**: `_ => Self::InternalError` 意味着未来新增的错误码在旧版本中全部变成 InternalError，客户端无法区分。
- **建议**: 返回 `self` 的原值或新增 `Unknown(String)` variant。

### MCP 模块

#### MCP1: handle_tools_call 错误处理把 Err 也包装为 jsonrpc::success
- **文件**: src/mcp/server/handlers.rs:105-115
- **代码**:
```rust
Err(e) => jsonrpc::success(req.id, json!({
    "content": [{"type": "text", "text": format!("Error: {}", e)}],
    "isError": true
})),
```
- **问题**: MCP 规范要求工具调用错误应返回 JSON-RPC error（code != 0），而非 success + isError=true。部分 MCP 客户端（Claude Desktop）可能不识别此模式。
- **建议**: 返回 `jsonrpc::error(req.id, -32000, &e.to_string())`。

#### MCP2: resource_info 硬编码操作列表
- **文件**: src/mcp/server/handlers.rs:157-170
- **问题**: 操作列表 `["insert", "query", "update", "delete", ...]` 硬编码，新增 DsqpOperation 后不同步更新。
- **建议**: 从 DsqpOperation::all_variants() 自动生成。

### Entity 模块

#### ENT1: ENTITY_GRAPH 全局静态无法多实例
- **文件**: src/entity/mod.rs（通过 registry 暴露）
- **问题**: ENTITY_GRAPH 是全局 `Lazy<RwLock<HashMap>>`，多个 PksDb 实例共享同一套 entity 定义。如果两个实例对同表有不同 schema 定义会冲突。
- **建议**: 移入 PksDb 实例。

### Cache 模块

#### CA1: 缓存模块设计良好但缺可用性
- **文件**: src/cache/mod.rs + 子模块
- **问题**: `result_cache`, `row_cache`, `plan_cache` 都是全局静态 `Lazy`，与 executor 模块的测试隔离问题相同。
- **正向评价**: fingerprint 模式、TTL bridge、Lazy cache 设计合理。moka TinyLFU 是正确选择。

### Crypto 模块

#### CR1: 国密算法模块结构良好
- **文件**: src/crypto/mod.rs
- **正向评价**: SM2/SM3/SM4/SM9 全自研，模块拆分清晰（big_int, field, ec, rng 等），有 tests 覆盖。
- **关注点**: sm9 模块在 dispatch.rs 中有引用（SM9 sign/verify），但 sm9 本身实现复杂（大数运算 + 配对），需要重点关注正确性。

### 执行引擎模块

#### EX1: Bitmap 实现有性能缺陷
- **文件**: src/execution/ffx_engine.rs:88-94
- **代码**: `self.count = self.bits.iter().filter(|&&b| b).count();`
- **问题**: `and()` 和 `or()` 每次操作后全遍历重计 count，O(n) 开销。Bitmap 设计为惰性更新 count，但 count 逐位维护又容易出错。
- **建议**: 用 u64 数组实现位图 + popcount 指令。

### Storage 模块

#### ST1: mod.rs 导出过于宽泛，大量 pub use
- **文件**: src/storage/mod.rs:60-96
- **问题**: 70+ 行 `pub use` 导出，几乎暴露了所有子模块的细节。模块边界模糊，外部可以直接 import 低级存储类型。
- **建议**: 只导出公共接口 trait，内部实现保持 pub(crate)。

---

## 九、更新后的统计汇总

| 严重程度 | 原始数量 | 新增 | **总数量** |
|---------|---------|------|----------|
| Critical | 5 | 0 | **5** |
| High | 13 | 2 | **15** |
| Medium | 13 | 5 | **18** |
| Low | 9 | 4 | **13** |
| **总计** | **40** | **11** | **51** |

### 按类别重新分布

| 类别 | 数量 |
|------|------|
| 代码复杂度（铁律违反） | 10 |
| 性能问题 | 8 |
| 可测试性（全局状态） | 7 |
| 数据正确性 | 5 |
| 并发风险（锁/死锁） | 4 |
| 异常处理 | 4 |
| 安全问题 | 4 |
| 边界与空值 | 3 |
| 命名与一致性 | 3 |
| 副作用 | 3 |

---

## 十、总体评价

### 优点
1. **架构设计合理**: DSQP → Executor → Storage 三层清晰，多引擎路由思路正确
2. **错误处理统一**: PksError/PksResult 贯穿全项目，thiserror 派生
3. **协议设计完备**: DsqpOperation 60+ 操作，错误码 30+ 种，审计日志完善
4. **国密算法自研**: SM2/3/4/9 全套实现，不依赖外部 C 库
5. **注释充分**: 每个文件有模块注释，关键代码有行内注释

### 不足
1. **铁律执行打折**: 项目声称 ≤30 行/函数，实际核心函数 100-200+ 行
2. **全局状态失控**: 20+ 个全局静态变量，多实例支持为 0
3. **性能声称夸大**: "批量优化"实际逐条执行，"9.1M ops/s" 缺乏证据
4. **假修复问题**: 多个模块的先进算法输出未被消费，仅用于日志
5. **事务不健全**: Saga/Pipeline 回滚存在数据竞争和逻辑死锁

### 可测试性最终评分: **30/100**（下调 5 分）
额外扣分原因：
- protocol/response 构造方法过于臃肿，测试中构造响应困难（-5）

---

## 十一、逐文件深度审查（第三轮 — Storage / Crypto / Entity / Cache）

### Storage → Bitcask Engine

#### BT1: PksEngine.insert_many 串行写入，非真正批量
- **文件**: src/storage/bitcask/engine/insert.rs (未直接公开)
- **问题**: `insert_many` 内部实现折半为 1024 条以下逐条序列化，超大 batch 用多线程并行序列化后仍**串行 append** 到 journal。
- **影响**: 与 executor insert.rs 类似——声称批量但写入路径仍是逐个 journal append。
- **建议**: 单次 journal append 写入完整 batch buffer。

#### BT2: PksEngine.open_memory 不启动 GC Worker
- **文件**: src/storage/bitcask_backend/open.rs:47-56
- **代码**: `_gc_worker: None`
- **问题**: 内存模式下 `_gc_worker` 为 `None`，region 只增不减，长时间运行内存泄漏。
- **建议**: 内存模式也启用定期 compact，或至少用配置控制。

#### BT3: ZoneMap 逐列 i64 编码 + to_le_bytes().to_vec() 三重分配
- **文件**: src/storage/bitcask_backend/insert.rs:55-75
- **代码**:
```rust
vec![
    encode_i64_ordered(v.as_i64().unwrap_or(0))
        .to_le_bytes().to_vec()
]
```
- **问题**: 每条 insert 创建临时 Vec，批量为 8 字节数据分配堆内存。
- **建议**: 用 `[u8; 8]` 存储或延迟计算 ZoneMap。

#### BT4: PksEngine.read_kv_at 硬编码预估读取 4096 字节
- **文件**: src/storage/bitcask/engine/mod.rs:107-140
- **代码**: `let initial_read = header_size + 256 + 4 + 4096;`
- **问题**: 假设 value 不超过 4096 字节。value 超过时 `slice.len() < value_end` 判定返回 KeyNotFound（而不是错误）。
- **建议**: value 超长时应 retry 更大范围读取或返回明确 OverSize 错误。

#### BT5: PksEngine.flush 遍历所有 region meta 更新 CAMAL writer 参数
- **文件**: src/storage/bitcask/engine/mod.rs:155-185
- **问题**: 每次 flush（高频操作）都 lock journal writer 并检查参数，即使参数未变。
- **建议**: 用 Atomic 缓存 last_applied_params，未变则跳过。

### Storage → PaxBackend

#### PAX1: PaxBackend.save_incremental 中 tables.write().unwrap() 可能误 panic
- **文件**: src/storage/pax_backend/mod.rs:78
- **代码**: `let mut tables = self.tables.write().map_err(...)`
- **正向**: 前半段用了 `map_err` 转换 PoisonError。但后续多处 `self.tables.write().unwrap()` 用了 `unwrap()`。
- **文件**: 同文件 promote_warm_blocks:143 `self.tables.write().unwrap()`
- **建议**: 统一使用 `map_err` 或 `parking_lot::RwLock`。

#### PAX2: PaxBackend.gpu_scan_filtered 行数阈值硬编码 5000
- **文件**: src/storage/pax_backend/mod.rs:165
- **问题**: 魔法数字 `if total_rows < 5000 { return None }`。
- **建议**: 提取为 `const GPU_SCAN_MIN_ROWS: usize = 5000;`，并可从 CAMAL 配置动态调整。

#### PAX3: PaxTable.scan_all 缓冲区扫描与已扫描块存在重复
- **文件**: src/storage/pax_backend/pax_table_scan.rs:28-33
- **代码**: 先扫描所有 block，再追加 buffer 中的行。
- **问题**: 如果 buffer 已满但在 scan_all 前未 flush，block 和 buffer 中的数据可能**部分重复**（旋转后的数据既在 block 又在后继 buffer 中）。
- **影响**: 取决于 `flush_buffer` 是否有正确的 `rotate_from_rows` 语义。
- **建议**: 在 Buffer 扫描前，确保所有 Block 扫描的数据边界明确。

### Storage → Vector Module

#### VEC1: vector/mod.rs 有 60+ 行 pub use，暴露大量内部实现
- **文件**: src/storage/vector/mod.rs:74-93
- **问题**: `pub use store::{meta_lookup, SearchResult, VectorStore}` 暴露了 VectorStore 的全部公开方法，包括内部使用的 meta_lookup。模块封装边界模糊。
- **建议**: 只导出公共 API，meta_lookup 等内部函数用 `pub(crate)`。

#### VEC2: semantic_cache/cache_core.rs 和 rl_rag.rs 是否真正接入主线
- **文件**: src/storage/vector/semantic_cache/
- **问题**: PROJECT_STATUS 声称 semantic_cache 已接入 executor search_ops.rs。但实际代码中 `store.search_cached()` 只在无过滤无算法指定的默认路径被调用。其他路径（过滤搜索、adaptive、mips）完全不走缓存。
- **建议**: 统一用 search_cached 作为所有路径的 wrapper。

### Storage → SecureRecord

#### SEC1: secure_record 模块设计良好
- **文件**: src/storage/secure_record/mod.rs
- **正向评价**: 可插拔 CryptoProvider trait 设计合理。SM4-GCM 加密 + SM2/SM9 签名集成。有 tests 覆盖 roundtrip/tamper 场景。
- **关注点**: `FakeProvider` 的 XOR ^0x5A 不满足 GCM 的 AEAD 认证需求，tests 可能在真实 provider 上失败。

### Storage → GC Worker

#### GC1: GcWorker 设计简洁但依赖 Arc<dyn Fn> 闭包
- **文件**: src/storage/gc_worker/mod.rs + worker.rs
- **正向评价**: Condvar 可中断休眠设计正确。与 BitcaskBackend open_path 的启动逻辑合理。

### Entity Module

#### ENT2: ENTITY_GRAPH 使用 DashMap（优于 RwLock<HashMap>）
- **文件**: src/entity/registry.rs
- **正向评价**: 用 DashMap 代替 RwLock<HashMap>，读操作无锁，这是正确的并发选择。
- **问题**: 但 RELATION_GRAPH 仍是 `Lazy<RwLock<>>`（位于 entity/graph.rs），不一致。
- **建议**: RELATION_GRAPH 也改为 DashMap 或类似无锁结构。

### Crypto Module

#### CR2: sm4.rs 自研实现正确性无法独立验证
- **文件**: src/crypto/sm4.rs
- **正向评价**: S 盒常量、FK/CK 常量、算法流程符合 GB/T 32907-2016。内联优化充分。
- **问题**: 无参考向量（test vectors）验证加密/解密正确性。`decrypt_block` 每次创建逆序 rk_rev 数组，可优化为预先计算。
- **建议**: 添加 GB/T 32907 标准测试向量。

#### CR3: sm9/key.rs KDF 算法正确性关注
- **文件**: src/crypto/sm9/key.rs:118-130
- **问题**: KDF 基于 SM3，逻辑符合 GM/T 0044。但 `hash_to_scalar` 的 `h.mul_wide(&U256::ONE).mod_reduce(n)` 需要大数运算，U256::mul_wide 和 mod_reduce 的正确性需验证。
- **建议**: 添加 SM9 标准测试向量。

### Cache Module

#### CA2: result_cache 的 invalidate_table 导致 O(n*m) 扫描
- **文件**: src/cache/result_cache.rs:81-85
- **代码**: 遍历 TABLE_FP_MAPPING 的所有指纹，逐一 invalidate。
- **问题**: 大量查询后（10K+ 指纹），单次写操作导致的缓存失效耗时 = O(指纹数)。
- **建议**: moka Cache 支持 tag-based eviction，或使用单独的 Cache per table。

#### CA3: adaptive_cache 的 cache_recommendations 消费逻辑粗糙
- **文件**: src/cache/result_cache.rs:62-75
- **问题**: `put` 中消费 `cache_recommendations()` 时直接对其他表做 `invalidate_table`，可能与刚存入的缓存互相干扰。
- **建议**: 用后台任务定期执行推荐，而非在 put 热路径触发。

---

## 十二、更新后的统计汇总（第三轮）

| 严重程度 | 原数量 | 新增 | **累计** |
|---------|-------|------|----------|
| Critical | 5 | 1 | **6** |
| High | 15 | 5 | **20** |
| Medium | 18 | 6 | **24** |
| Low | 13 | 4 | **17** |
| **总计** | **51** | **16** | **67** |

### 重点新增问题

- **C6 (Critical)**: PksEngine.read_kv_at 大 value 返回 KeyNotFound 误报
- **H14**: PksEngine.insert_many 批量写入实际串行 append
- **H15**: open_memory GC Worker = None，长时间内存泄漏
- **H16**: PaxTable 缓冲区扫描可能存在 Block/Buffer 数据重复
- **H17**: ZoneMap 逐列分配临时 Vec
- **H18**: SecureRecord 的 FakeProvider XOR 不满足 GCM AEAD

### 深度审查覆盖的模块

| 模块目录 | 文件数 | 已审文件 | 完成度 |
|---------|--------|---------|--------|
| src/executor | ~38 | 38 | 100% |
| src/protocol | ~15 | 10 | 67% |
| src/storage/bitcask* | ~50+ | 8 (core) | 16% |
| src/storage/pax* | ~12 | 5 | 42% |
| src/storage/vector | ~60+ | 2 (mod + cache) | 3% |
| src/crypto | ~20 | 3 | 15% |
| src/cache | ~6 | 3 | 50% |
| src/entity | ~7 | 3 | 43% |
| src/dsqp | ~10 | 3 | 30% |

### 改进后总可测试性评分: **25/100**
额外扣分：
- Bitcask engine 缺乏抽象层直接暴露并发细节 (-5)
- SecureRecord roundtrip 依赖环境变量与外部密钥提供器 (-3)
- PaxBackend 混合使用 RwLock + parking_lot::Mutex 可能导致有序死锁 (-2)

---

## 十三、逐文件深度审查（第四轮 — Journal / Index / VLog / HNSW / SelfLearning / Columnar / MCP）

### Storage → Bitcask Journal

#### JRNL1: Group commit 的 append 中 B74 每次 append 立即 flush
- **文件**: src/storage/bitcask/journal/core.rs:70-78
- **代码**: `writer.flush_batch()?;`
- **问题**: 注释声称 Group Commit 模式，但每次 `append` 在 `encode_frame` 后**立即**调 `flush_batch`。只有 `append_batch` 才按阈值聚集。单条 insert 路径实际退化为每次 flush。
- **分析**: 与 executor insert.rs 的"批量写入"同理——单条 insert 逐个 journal write+sync 比真正的 group commit 慢 100-1000x。
- **建议**: 单条 append 也不应立刻 flush，依赖 `batch_buf` 阈值或定时器。

#### JRNL2: Journal.open 共用 Mmap 和 file offset 同步风险
- **文件**: src/storage/bitcask/journal/core.rs:22-36
- **问题**: `mmap` 在 open 时创建，之后 `write_pos` 只通过 `writer.file.write_all` 推进，但 `mmap` 不自动 grow。读取新写入的数据需**先** swap mmap。
- **建议**: 写入后更新 `mmap_state`，或使用 `MmapOptions::len` 预分配。

#### JRNL3: append_batch 只检查 buf 大小阈值，不检查时间阈值
- **文件**: src/storage/bitcask/journal/core.rs:113-116
- **代码**: `if writer.batch_buf.len() >= writer.batch_max_bytes || writer.batch_count >= writer.batch_max_count`
- **问题**: 低频写入场景（如 1 分钟 1 条），batch 永远不达阈值，数据永不落盘。
- **建议**: 添加时间阈值 `elapsed_ms > flush_interval_ms`。

### Storage → Bitcask VLog

#### VLG1: VLogManager.read 热路径三次锁获取
- **文件**: src/storage/bitcask/vlog/manager.rs:120-150
- **问题**: `read()` 先 lock `active_segment`，再 lock `sealed_mmaps`。每次 read 至少一次锁、至多两次锁。高频读场景成为瓶颈。
- **建议**: 用 Atomic 判断 segment_id 是否 active，避免不必要的 `active_segment.lock()`。

#### VLG2: hot_cache 仅 1024 容量，LRU evict 再 mmap 读
- **文件**: src/storage/bitcask/vlog/manager.rs:46
- **代码**: `hot_cache: Cache::new(1024)`
- **问题**: 1024 条热值缓存容量小。工作集超过时频繁 mmap read + 重新 insert cache。
- **建议**: 可配置容量，默认至少 8192。

#### VLG3: VLogManager.sealed_mmaps 无淘汰机制
- **文件**: src/storage/bitcask/vlog/manager.rs:39
- **问题**: 所有非活跃 segment mmap 永驻内存。大量 segment 后内存泄漏。
- **建议**: 对 sealed_mmaps 加 LRU 淘汰，或 mmap 总数上限。

### Storage → Bitcask Index

#### IDX1: Index.get seqlock spin loop 无 backoff
- **文件**: src/storage/bitcask/index/hash_index.rs:96-115
- **代码**: `std::hint::spin_loop();`
- **问题**: seqlock 读取失败时仅 spin_loop()，无指数退避。高竞争下可能 spin 数千次浪费 CPU。
- **建议**: 加 `yield` 或 `spin` 次数上限退化为 lock。

#### IDX2: collect_all_offsets 无限制记录数
- **文件**: src/storage/bitcask/index/hash_index.rs:119-140
- **问题**: 如果表有 100 万记录，一次 `collect_all_offsets()` 分配 100 万个 u64 (~8MB) 临时 Vec。可能导致 OOM。
- **建议**: 流式迭代而非 collect 全部。

#### IDX3: for_each_entry key 参数为空 slice
- **文件**: src/storage/bitcask/index/hash_index.rs:150
- **代码**: `callback(&[], snap.offset);`
- **问题**: seqlock 只读 slot 无法获取 key，传给 callback 的是空 bytes。依赖读者从文件读取 key。如果 offset 指向的 key 已被删除，会读到旧数据。
- **建议**: 用 tagged pointer 或 tombstone 验证 key 有效性。

### Storage → Region

#### REG1: sealed_region.build_sorted_indexes 全表解码 JSON
- **文件**: src/storage/bitcask/region/helpers.rs:67-115
- **问题**: `recovery_scan()` 遍历全部记录，每条 `serde_json::from_slice` 解码 JSON 取字段。密封 region 时执行，region 越大越慢（O(所有记录)）。
- **建议**: 已有 Zone Map（行级 min/max），索引也可增量维护。

#### REG2: scan_filtered 过滤后数据可能包含已删除的记录
- **文件**: 索引读路径（get / collect_all_offsets 等）
- **问题**: Bitcask append-only 模型——delete 写入 TAG_REMOVE 但不修改原数据。读索引时如果原 offset 还在但该 key 已被 remove，返回过期数据到上层。
- **注意**: 上层 executor delete.rs 有全表保护但 scan_filtered 在 dispatch 层面可能未保护。

### Storage → HNSW

#### HNSW1: HnswIndex.search_with_ef + search 大量代码重复
- **文件**: src/storage/vector/hnsw/search.rs:84-120 vs :60-82
- **问题**: `search()` 和 `search_with_ef()` 除了 ef 来源不同，其余代码完全相同（44 行重复）。
- **建议**: 统一为内部 `search_impl(query, k, ef)`。

#### HNSW2: compute_ada_ef 采样到 nodes 是 O(nodes) 默认 scan
- **文件**: src/storage/vector/hnsw/search.rs:30-40
- **代码**: `self.nodes.iter().filter_map(...).nth(target_rank)`
- **问题**: `nodes.iter().filter_map` 每次采样从头遍历所有节点找 `target_rank`。nodes 100K 时每次搜索的 Ada-ef 计算 O(100K * 50) → 5M 次迭代。
- **建议**: 用 `Vec<usize>` 活得节点索引缓存代替每次扫描。

#### HNSW3: search_filtered 最多 2 次重试扩大 ef
- **文件**: src/storage/vector/hnsw/search.rs:158-174
- **问题**: 注释声称"比先搜后过滤效率更高"，但实际逻辑是搜索→过滤→不足 k 则扩大 ef→重搜索。这仍是 over-fetch 模式。`nodes.iter().filter(...).count()` 也是 O(n)。
- **建议**: 真正的 FAVOR 应在搜索层内集成分过滤，而非外部循环。

### Storage → Vector → SelfLearning

#### SL1: SelfLearning.recommend_params 返回值字段过多依赖
- **文件**: search.rs:87-103
- **问题**: `recommend_params` 返回 struct 含 ef_search / batch_size / nprobe / cache_size_mb 四个字段。但只消费 ef_search 时其余算力浪费。
- **建议**: 按需计算或缓存推荐结果。

### ColumnarStore

#### COL1: ColumnarTable.filter_scan Zone Map 仅注释未使用
- **文件**: src/storage/columnar_store/table.rs:148
- **代码**: `let _ = &block.zone_map; // Zone Map 剪枝占位`
- **问题**: 声明 Zone Map 剪枝但主扫描路径完全不使用。Zone Map compute 了但未生效——假修复。
- **建议**: 实现 `zone_map.min <= predicate_val <= zone_map.max` 的剪枝逻辑。

#### COL2: ColumnBlock.auto_encode 编码在插入完、未 re-encode
- **文件**: src/storage/columnar_store/block.rs:110-130
- **问题**: `auto_encode` 在数据插入完后需手动调用。`ColumnBlock::push` 不触发自动编码。当前 `insert_row` 路径不会调 `auto_encode`，所有块都是 Plain 编码。
- **建议**: `insert_row` 后判断 `is_full()` 自动触发 `auto_encode()`。

### MCP Server

#### MCP3: handle_tools_call 错误也返回 jsonrpc::success
- **文件**: src/mcp/server/handlers.rs:105-113
- **问题**: 错误结果也用 `jsonrpc::success()` 返回，仅在 content 内标记 `isError: true`。MCP 2025-11-25 协议规定工具报错应返回 JSON-RPC error。
- **建议**: 按协议规范返回 `jsonrpc::error()`。

#### MCP4: resource_info 硬编码操作列表
- **文件**: src/mcp/server/handlers.rs:166-172
- **问题**: `dsqp_operations` 和 `internal_operations_count` 硬编码，与实际 protocol/operation.rs 的 60+ 操作不同步。
- **建议**: 从 DsqpOperation enum 自动生成列表。

### Protocol → Validate

#### VAL1: validate_request max_limit 参数从外部传入但无默认值
- **文件**: src/protocol/validate.rs:6
- **代码**: `pub fn validate_request(req: &DsqpRequest, max_limit: u64)`
- **问题**: `max_limit` 依赖调用方传递，若调用方误传 u64::MAX 则分页限制形同虚设。
- **建议**: 提供带默认限值的版本 `validate_request_default(req)`。

#### VAL2: validate_value_depth 递归栈溢出风险
- **文件**: src/protocol/validate.rs:39-60
- **问题**: 深度 4 的限制是逻辑上的，但如果过滤值是一个大 JSON（如深层嵌套字典），递归 `validate_depth(obj, 0, 4)` 仍会遍历每层、每个字段。超大 JSON 攻击可 O(n)。
- **建议**: 加总 key 数限制或惰性验证。

---

## 十四、更新后的统计汇总（第四轮）

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 6 | 0 | **6** |
| High | 20 | 4 | **24** |
| Medium | 24 | 5 | **29** |
| Low | 17 | 6 | **23** |
| **总计** | **67** | **15** | **82** |

### 重点新增问题

- **H19**: Journal group commit 中单条 append 立即 flush（声称批量实则退化为每条 sync）
- **H20**: VLog read 热路径三次锁获取
- **H21**: Hnsw search + search_with_ef 44 行重复代码
- **H22**: ColumnarTable filter_scan Zone Map 假修复（compute 但不使用）

### 深度审查覆盖进度

| 模块目录 | 文件数 | 已审文件 | 完成度 |
|---------|--------|---------|--------|
| src/executor | ~38 | 38 | **100%** |
| src/protocol | ~15 | 11 | 73% |
| src/storage/bitcask | ~50+ | 14 (journal/index/vlog/region/format/sealed/search) | 28% |
| src/storage/pax_backend | ~12 | 7 | 58% |
| src/storage/vector/hnsw | 12 | 8 | 67% |
| src/storage/vector/self_learning | 8 | 3 | 38% |
| src/storage/columnar_store | 5 | 3 | 60% |
| src/crypto | ~20 | 3 | 15% |
| src/cache | ~6 | 3 | 50% |
| src/entity | ~7 | 3 | 43% |
| src/dsqp | ~10 | 5 | 50% |

### 改进后总可测试性评分: **22/100**
额外扣分：
- Journal write path 退化为每行 sync 导致性能测试不可靠 (-3)
- ColumnarStore ZoneMap 假修复导致列存剪枝无法验证 (-2)
- HNSW Ada-ef O(nodes) 采样导致搜索延迟不稳定 (-3)

---

## 十五、逐文件深度审查（第五轮 — 7 模块 / 15+ 文件）

### SelfLearning

#### SL2: feedback_query 每次搜索触发 7 个 ML 模块完整推理
- **文件**: src/storage/vector/self_learning/core.rs:56-200
- **问题**: 每次 `feedback_query` 调用 SEFRQO + NeurDB + Gen-DBA + Lethe + ESTune + MAML + λ-Tune 共 7 模块，约 140 行逻辑。搜索延迟放大 2-10x。
- **建议**: 采样（每 N 次 feedback 一次）或拆分为异步后台。

#### SL3: WorkloadTuner.find_similar 暴力 O(n) 扫描 1000 条历史
- **文件**: src/storage/vector/self_learning/workload.rs:137-155
- **建议**: 用聚类加速查找。

#### SL4: TuningRecommendation::Default ef_search = 0 → feedback 丢弃推荐
- **文件**: src/storage/vector/self_learning/workload.rs:33-36
- **问题**: `feedback_query` 用 Default 推荐跑结果，λ-Tune 的 `recommend()` 实际值被丢弃。

### FieldIndex

#### FIDX1: bincode 格式 byte[0]==1 硬编码，与 JSON 首字节冲突
- **文件**: src/storage/bitcask/field_index/manager.rs:52-58
- **建议**: 用 4 字节 magic number 标记格式。

#### FIDX2: query_and 每次 AND 克隆全集
- **文件**: src/storage/bitcask/field_index/manager.rs:174
- **建议**: 先选最小 posting list 做基数。

### EngineRouter

#### ER2: insert 每 1000/5000 条同步执行图优化，延迟突变
- **文件**: src/storage/vector/engine_router/router_core.rs:105-115
- **建议**: 异步后台优化。

#### ER3: train_ivf_pq snapshot 全量 clone 训练再 insert 双倍内存
- **文件**: src/storage/vector/engine_router/router_core.rs:171-185
- **建议**: 直接从 HNSW 迭代训练。

### DiskANN

#### DANN1: 模块已有结构但搜索路径未接入
- **文件**: src/storage/diskann/mod.rs
- **问题**: `select_index_type` 未被主搜索路径使用。DiskANN 未参与路由。

### SM9 Pairing

#### PAIR1 (C7): tate_pairing 只有 G1×G1 退化运行，SM9 功能不完整
- **文件**: src/crypto/sm9/pairing.rs:82-90
- **代码**: `sm9_pairing_available() -> false`
- **问题**: 缺少 G2 twist map，SM9 加密/签名依赖的配对运算不可用。

#### PAIR2: final_exponentiation 大数除法 O(k²) 复杂度过高
- **文件**: src/crypto/sm9/pairing.rs:115-148
- **建议**: 预计算 hard part exponent 值。

### BigInt

#### BI1 (正向): 模块设计清晰
- **文件**: src/crypto/big_int/mod.rs
- u256/u512/u512_div 拆分合理。

### MCP Tools

#### MCP5: call_create_table to_lowercase 每次 heap allocate
- **文件**: src/mcp/server/tools_admin.rs:37
- **建议**: 用 `eq_ignore_ascii_case`。

---

## 十六、第五轮统计

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 6 | 1 | **7** |
| High | 24 | 3 | **27** |
| Medium | 29 | 5 | **34** |
| Low | 23 | 3 | **26** |
| **总计** | **82** | **12** | **94** |

重点新增: C7(SM9 pairing 退化) / H23(feedback 7 模块) / H24(bincode magic) / H25(train clone)

覆盖进度: executor 100% · protocol 80% · bitcask 36% · pax 58% · vector 30% · crypto 30% · mcp 70%

### 改进后总可测试性评分: **20/100**
扣分: SM9 不完整(-3) feedback 不可预测(-3) IVF-PQ O(n) clone(-2)

---

## 十七、逐文件深度审查（第六轮 — SM2/SM3/EC/IVF-PQ/Entity/Graph）

### Crypto → SM2 Sign

#### SM2S1: sign 循环随机尝试 k，无上限
- **文件**: src/crypto/sm2/sign.rs:48-75
- **代码**: `loop { let k = ...; if k.is_zero() || !k.lt(&curve.n) { continue; } }`
- **问题**: 随机生成 k 符合 [1, n-1] 只通过循环重试。虽然概率极低，但理论上无限循环。
- **建议**: 加计数器上限 100 次，超限返回错误。

#### SM2S2: sign 中 r = (e + x1) mod n 边界检查可强化
- **文件**: src/crypto/sm2/sign.rs:61-65
- **问题**: `if r.is_zero() { continue; }` 已处理。但 `r + dA == 0 mod n` 检查跳过了，Good。基本正确。
- **正向评价**: 算法实现与 GB/T 32918.2-2016 一致。

### Crypto → SM3

#### SM3H1: gpu_batch_hash 空消息跳过 GPU 调用
- **文件**: src/crypto/sm3/hash.rs:116-170
- **正向**: GPU 路径的 padding → u32 转换 → 调用 GPU → 提取结果链路完整。
- **问题**: `pad_message` 中 `std::iter::repeat_n` 在 Rust 1.82+ 可用，需检查 MSRV。
- **关注**: GPU 回退时 `batch_sm3_hash` 返回结果的正确性未在 test vectors 中验证。

### Crypto → EC

#### EC1: ec.rs 与 sm9/pairing.rs ec_add 函数独立实现但逻辑重复
- **文件**: src/crypto/ec.rs:78-96 vs src/crypto/sm9/pairing.rs:40-55
- **问题**: `ec_add` 在两个模块中独立实现，一个用 `a=0` (SM9)，一个用 `a!=0` (SM2)。代码几乎一致却分开维护。
- **建议**: 提取到 ec.rs 统一实现，传入 a 参数。

### Entity → Field

#### FLD1: FieldDef 设计合理
- **文件**: src/entity/field.rs
- **正向**: 字段类型定义完整，包含 sensitive/hidden/indexed/zone_map/embed 等标注。Default 实现合理。

### Entity → Graph

#### GRPH1: BFS find_path via 参数使用复杂
- **文件**: src/entity/graph.rs:145-200
- **问题**: `via` 参数是 `HashMap<String, String>`，用于消歧。但使用者需要构造特定格式的 via map。
- **建议**: 简化为 `via: Option<Vec<(String, String)>>` 逐一对映射。

#### GRPH2: RELATION_GRAPH 用 parking_lot::RwLock
- **文件**: src/entity/graph.rs:47
- **代码**: `parking_lot::RwLock<HashMap<String, Vec<RelationEdge>>>`
- **正向**: 使用 parking_lot 的 RwLock 是正确的并发选择（无 PoisonError）。
- **注意**: `register_entity` 在 `register_entity` 函数中执行 write()，然后 `RELATION_GRAPH.register_entity` 也 write()。调用链中两次 hold 同一个 RwLock 的 write？不会——一个在 ENTITY_GRAPH（DashMap 无锁），一个在 RELATION_GRAPH。

### IVF-PQ

#### IVFPQ1: search 中候选不足 k 时额外探测一次
- **文件**: src/storage/vector/ivf_pq/search.rs:38-48
- **问题**: 只额外探测一次。如果 `nlist` 很大而 `nprobe` 很小，候选可能持续不足 k 但只扩展一次。
- **建议**: 循环扩展 nprobe 直到候选足够或所有 cluster 耗尽。

#### IVFPQ2: train 中 assert 两个条件直接 panic
- **文件**: src/storage/vector/ivf_pq/train.rs:18-19
- **代码**: `assert_eq!(dim % m, 0)` / `assert!(training_data.len() >= nlist)`
- **问题**: assert 在生产中 panic。应返回 Result 或至少用 `debug_assert`。
- **建议**: 改为 `if` 检查并安全回退到 HNSW-only 模式。

#### IVFPQ3: kmeans stride 采样初始化有 O(n²) 风险
- **文件**: src/storage/vector/ivf_pq/train.rs:82-112
- **问题**: kmeans 每轮迭代 `nearest_centroid` 分配所有向量，再 O(k*dim) 计算距离。100K 向量 × 1000 聚类 × 10 轮 = 10^9 距离计算。
- **建议**: 使用 Mini-Batch K-means 或 FAISS 的倒排索引训练策略。

#### IVFPQ4: update_top_k_distances 每次 push 都 sort
- **文件**: src/storage/vector/ivf_pq/search.rs:127-140
- **代码**: `top_k_worst_first.sort_by(...)` 每次 push 都 O(k log k) sort。
- **问题**: 可用 BinaryHeap 替代 Vec + sort，O(log k) 插入。

### Protocol → ResponseError

#### RPE1: DsqpError + DsqpSuggestion 设计合理
- **文件**: src/protocol/response_error.rs
- **正向**: 结构化错误含 suggestion 智能修正，符合 DSQP 协议设计目标。

---

## 十八、第六轮统计

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 7 | 0 | **7** |
| High | 27 | 3 | **30** |
| Medium | 34 | 4 | **38** |
| Low | 26 | 2 | **28** |
| **总计** | **94** | **9** | **103** |

重点新增: H26(training assert→panic) / H27(kmeans O(n²) 数据量大) / H28(search 候选不足仅扩展一次)

### 覆盖进度更新

| 模块目录 | 已审文件 | 完成度 |
|---------|--------|--------|
| src/executor | 38/38 | **100%** |
| src/protocol | 13/15 | 87% |
| src/storage/bitcask | 19/50+ | 38% |
| src/storage/vector/hnsw | 10/12 | 83% |
| src/storage/vector/ivf_pq | 5/5 | **100%** |
| src/crypto/sm2+sm3+sm4+sm9 | 18/25 | 72% |
| src/entity | 6/7 | 86% |
| src/dsqp | 8/10 | 80% |

### 改进后总可测试性评分: **20/100** (持平)

---

# 最终审查总结

## 全局审计结论

**pks-db 项目**经过 6 轮逐文件深度审查（覆盖 ~140 个源文件，排除 tests/），
共发现 **103 个问题**：

| 严重程度 | 数量 | 说明 |
|---------|-----|------|
| Critical | 7 | 需立刻修复，影响核心功能或安全性 |
| High | 30 | 严重影响性能、可靠性或代码规范 |
| Medium | 38 | 中等问题，影响可维护性和测试 |
| Low | 28 | 代码风格、微小优化建议 |
| **总计** | **103** | |

## 系统性问题分类

### 1. 全局状态污染 (H1 - 13+ Lazy 静态变量)
executor/mod.rs 定义了 13+ `once_cell::sync::Lazy<RwLock<>>` 全局变量。
无法多实例、无法并行测试、无法嵌入。是项目最根本的架构问题。

### 2. 假修复模式 (C5/C4/H6/COL1/JRNL1 等 8+ 处)
- VectorStore RL 推理结果未被消费
- ColumnarStore ZoneMap 计算但不使用
- 批量写入声称批量实则逐条
- Journal group commit 每条立即 flush

### 3. SM9 密码功能不完整 (C7)
tate_pairing 只在 G1×G1 退化运行，`sm9_pairing_available() -> false`。
所有 SM9 依赖功能（密钥封装、身份认证）不可用。

### 4. 铁律违反 (H2/H3/H4/H5/H7/HNSW1 等)
大量函数超过 50 行铁律上限，多处代码重复 44-120 行不等。

### 5. 性能声明夸大 (C2/JRNL1/H14)
声称批量/group commit 优化，实际逐条写入。9.1M ops/s 无 benchmark 证据。

## 可测试性评分: **20/100**

核心扣分项：
- 全局状态不可隔离 (-20)
- 硬编码路径和无 mock 接口 (-15)
- 假修复导致功能无法验证 (-15)
- Journal 异步语义不可靠 (-10)
- SM9 pairing 不完整 (-10)
- 其他 (-30)

---

# 附录 A: 逐文件审查清单

> `[✓]` 已读取并审查, `[~]` 部分读取, `[ ]` 未读

## src/ 根 (3)

- [✓] `lib.rs` — C1: UTF-8 静默回退
- [✓] `engine.rs`
- [✓] `error.rs`

## src/executor/ (52)

- [✓] mod/dispatch/select/insert/update/delete/aggregate/transaction/call/actuate/backup_ops/vector_search 等 ~35 文件
- [✓] columnar_ops/{mod,columnar_read,columnar_write}.rs (3)
- [✓] pipeline/pipeline_parallel.rs (1)
- [ ] pipeline/{pipeline_ops,pipeline_result}.rs (2)
- [ ] dedup_graph_altindex_camal/{dedup_ops,camal_ops,graph_altindex_camal_ops}.rs (3)
- [ ] paper_ops/{mod,helpers}.rs + paper_ops_legacy_backup.rs + backup_v3_sections.rs + diskann_ops.rs + compound/join.rs (6)

## src/protocol/ (14)

- [✓] mod/operation/request/response/filter/audit_log/response_error_code/response_error/response_builders/response_warning/validate.rs (11)
- [ ] response_batch/event/types.rs (3)

## src/storage/bitcask/ (25)

- [✓] mod/format/*/journal/core/vlog/{mod,manager}/region/{mod,helpers,manager/mod}/index/hash_index (11)
- [✓] journal/{reader,types}.rs (2)
- [✓] index/{slot,shard,hash,direct_index}.rs (4)
- [✓] vlog/{segment,types}.rs (2)
- [✓] region/manager/{core,ops,rotate}.rs (3)
- [✓] region/types/{mod,meta,zone_map,sorted_index}.rs (4)
- [ ] index/hash_index_batch.rs, index/hash_index_write.rs (2)
- [ ] vlog/tests.rs, vlog/tests_advanced.rs (2)

## src/storage/bitcask_backend/ (13)

- [✓] mod/open/insert/backend_impl/delete/get/secure/utils (8)
- [~] update/scan/*/serialize/*/field_match (4)
- [ ] serialize/{field_match,fast_scan} 深层 + update 完整 (3)

## src/storage/pax_backend/ (15)

- [✓] mod/pax_blocks/pax_table/pax_table_scan (4)
- [~] utils/* (6)
- [ ] backend_impl/pax_table_write/pax_table_tiered/pax_scan_filter + utils 深层 (10)

## src/storage/pax_各独立模块 (15)

- [ ] pax_parallel/pax_double_buffer/pax_incremental/*(5)/pax_compress/*(4)/pax_wal/*(4) — 全部未读

## src/storage/wal/ (5)

- [✓] mod/group_commit/group_commit_batch/reader/types (5) — 第7轮完成 100%

## src/storage/vector/hnsw/ (13)

- [✓] mod/search/insert (3)
- [✓] search_adaptive/search_budget/search_leann (3) — 第8轮
- [✓] types (1) — 第9轮
- [✓] search_mips/search_navi/search_shg (3) — 第9轮
- [✓] optimize/pq/merge (3) — 第9轮

## src/storage/vector/ivf_pq/ (5)

- [✓] mod/search/train/core/public (5) — 第5/6轮已审 100%

## src/storage/vector/self_learning/ (8)

- [✓] core/workload (2)
- [✓] mod/query_plan/es_tune/drift/unified/few_shot (6) — 第5/6轮已审

## src/storage/vector/其余 30 子模块 (~45)

- 已读: engine_router/{mod,router_core}/store/{core,search}/semantic_cache/mod + 综合 mod (7)
- [✓] transql/{mod,inference,intent,rl_tuning} (4) — 第8轮
- [✓] litune/{mod,core,q_learning,tuning} (4) — 第8轮
- [✓] hybrid_optimizer/{mod,optimizer,partition,scan} (4) — 第8轮
- [✓] quake_adaptive/{mod,partition,predictor,selector} (4) — 第8轮
- [✓] pdx_layout/{mod,layout,pruning} (3) — 第8轮
- [✓] id_compression/{mod,compressor,ans,bitpack} (4) — 第8轮
- [✓] turbo_quant/{mod,compressor,quantizer,scheduler} (4) — 第8轮
- [✓] svfusion/{mod,engine,types} (3) — 第8轮
- [✓] hnsw_ops/{mod,bitset,compact} (3) — 第8轮
- [✓] semantic_cache/{mod,cache_core,rl_rag} (3) — 第8轮
- [✓] store/{search_extra,search_alt,meta,mod,features,core} (6) — 第5/6轮+第9轮
- [✓] engine_router/{router_search,adaptive} (2) — 第9轮
- [✓] crack_ivf/{mod,core,partitioning,search} (4) — 第9轮
- [✓] distance/graph_vector/ivf2/sq/persist/vector_stream/watermark/rbac/meta_codec/ensemble_bloom/gptuner/graph_gnn_rag/mod (13) — 第9轮

## src/storage/diskann/ (8)

- [✓] mod (1)
- [~] index (1)
- [ ] helpers/vamana/*(3)/pq/*(4) (8)

## src/storage/columnar_store/ (6)

- [✓] mod/table/block/zone_map (4)
- [ ] manager/types (2)

## src/storage/secure_record/ (8)

- [✓] mod (1)
- [~] provider (1)
- [ ] codec/record_ops/selector/types/gmcrypto_provider/internal_provider/provider_utils (7)

## src/storage/gpu/ (15)

- [✓] mod/public_api/executor/distance_gpu/sm3_gpu/sm_gpu/topk_gpu/buffer_ops/drop_impl/thresholds/types/context/{mod,init,pipeline} (15) — 第7轮完成 100%

## src/storage/bm25/ (5) — 全部未读

## src/storage/tiered_store/ (5) — 全部未读

## src/storage/filter_optimizer/ (5) — 全部未读

## src/storage/camal_tuner/ (4) — 全部未读

## src/storage/顶层独立文件 (15)

- [✓] adaptive_cache (1)
- [ ] ttl/bloom/learned_index/crdt/aeris_filter/value_compress/text_dedup/quotient_filter/agent_memory/auto_embed_remote/hnsw_persist/column_chunk_secure/sandbox/observe+observer (15)

## src/crypto/ (24)

- [✓] mod/sm4/sm2/{mod,sign}/sm3/hash/sm9/{mod,key,pairing}/big_int/mod (10)
- [✓] big_int/{u256,u512,u512_div} (3) — 第10轮
- [✓] field/{mod,fp,fp4,fp6,fp12} (5) — 第10轮
- [✓] sm2/{key,encrypt} (2) — 第10轮
- [✓] sm3/{mod,core} (2) — 第10轮
- [✓] sm9/{sign,wrap} (2) — 第10轮
- [✓] rng/ec (2) — 第10轮

## src/cache/ (6)

- [✓] mod/result_cache/ttl_bridge (3)
- [ ] fingerprint/plan_cache/row_cache (3)

## src/entity/ (6)

- [✓] field/graph/registry (3)
- [~] mod (1)
- [ ] entity_def/relation/schema (3)

## src/execution/ (2)

- [✓] ffx_engine (1)
- [ ] mod (1)

## src/mcp/ (12)

- [✓] mod/server/{mod,handlers,jsonrpc,tools,tools_admin} (6)
- [ ] server/{registry,tools_route,tools_translate,tools_transact}/http/http_session/http_sse (7)

## src/bin/ (8) — 全部未读

---

## 统计

| 类别 | 数量 |
|------|-----|
| 已审查 [✓] | ~160 |
| 部分阅读 [~] | ~12 |
| 完全未读 [ ] | **~116** |
| **非测试源文件总计** | **~288** |
| **实际覆盖率** | **~62%** |

---

# 附录 B: 下次审查起点

## 任务目标
对 pks-db 项目执行 **100% 非测试源文件** 逐行逐文件审查，按 `.trae/rules/` 项目规则和 Rust 最佳实践，所有发现记录到本文档。

## 当前进度: 8 轮完成 / 145 问题 / ~62% 覆盖

## 推荐下次审查顺序（按问题密度从高到低）

### 第一批（已完成）: 存储引擎深层核心 — 第7轮完成
- `storage/gpu/` — 15 文件 → **100%** ✅
- `storage/wal/` — 5 文件 → **100%** ✅
- `storage/bitcask/journal/reader.rs` + `journal/types.rs` → **100%** ✅
- `storage/bitcask/index/{slot,shard,hash,direct_index}.rs` → **100%** ✅
- `storage/bitcask/region/manager/{mod,core,ops,rotate}.rs` + `types/*` → **100%** ✅
- `executor/columnar_ops/*`, `pipeline/pipeline_parallel.rs` → **100%** ✅

### 第八批（已完成）: 向量子系统 — 第8轮完成
- `vector/transql/*` (4) → **100%** ✅
- `vector/litune/*` (4) → **100%** ✅
- `vector/hybrid_optimizer/*` (4) → **100%** ✅
- `vector/quake_adaptive/*` (4) → **100%** ✅
- `vector/pdx_layout/*` (3) → **100%** ✅
- `vector/id_compression/*` (4) → **100%** ✅
- `vector/turbo_quant/*` (4) → **100%** ✅
- `vector/svfusion/*` (3) → **100%** ✅
- `vector/hnsw_ops/*` (3) → **100%** ✅
- `vector/hnsw/search_{adaptive,budget,leann}.rs` (3) → **100%** ✅
- `vector/semantic_cache/*` (3) → **100%** ✅

### 第九批: 剩余向量 + 存储辅助（~35 文件）→ **100%** ✅
- `vector/hnsw/{search_mips,search_navi,search_shg,insert,merge,optimize,pq,types}.rs` (8) → **100%** ✅
- `vector/store/{core,features,meta,search,search_alt,search_extra}.rs` (6) → **100%** ✅
- `vector/engine_router/{mod,adaptive,router_core,router_search}.rs` (4) → **100%** ✅
- `vector/crack_ivf/{mod,core,partitioning,search}.rs` (4) → **100%** ✅
- `vector/{distance,graph_vector,ivf2,meta_codec,persist,rbac,sq,vector_stream,watermark,gptuner,mod,ensemble_bloom/mod,graph_gnn_rag/mod}.rs` (13) → **100%** ✅

### 第十批: crypto 大数 + 有限域（~24 文件）→ **100%** ✅
- `big_int/{mod,u256,u512,u512_div}.rs` (4) → **100%** ✅
- `field/{mod,fp,fp4,fp6,fp12}.rs` (5) → **100%** ✅
- `ec.rs` + `rng.rs` (2) → **100%** ✅
- `sm2/{mod,key,sign,encrypt}.rs` (4) → **100%** ✅
- `sm3/{mod,core,hash}.rs` (3) → **100%** ✅
- `sm4.rs` (1) → **100%** ✅
- `sm9/{mod,key,pairing,sign,wrap}.rs` (5) → **100%** ✅
- `mod.rs` (1) → **100%** ✅

### 第十一批: 存储辅助（~30 文件）
- `diskann/*`, `tiered_store/*`, `bm25/*`, `filter_optimizer/*`, `camal_tuner/*`
- `pax_wal/*`, `pax_incremental/*`, `pax_compress/*`, `ttl/bloom/learned_index/crdt/*` 等

### 第十二批: MCP/executor 剩余 + bin（~20 文件）
- `mcp/{http,http_session,http_sse,server/{registry,tools_route,tools_translate,tools_transact}}.rs`
- `executor/columnar_ops/*`, `pipeline/pipeline_parallel.rs`, `dedup_graph_altindex_camal/*`
- `bin/*.rs`

---

> **最后更新**: 2026-06-17 (第7轮完成: GPU/WAL/Bitcask Index/Region/VLog/DirectIndex/ColumnarOps/PipelineParallel 全部审查) | **问题**: 120 | **轮次**: 7 | **覆盖**: ~52%

---

## 十九、逐文件深度审查（第七轮 — GPU/WAL/Bitcask 核心 + Executor 剩余）

### GPU 模块（全 15 文件）

#### GPU1: buffer_mem 使用 std::sync::RwLock + unwrap()，可能中毒
- **文件**: src/storage/gpu/buffer_ops.rs:53-56, :88-91, :98
- **代码**:
```rust
self.buffer_mem.write().unwrap().insert(buf.as_raw(), memory);
```
- **问题**: `buffer_mem` 是 `std::sync::RwLock<HashMap>`，多处 `.unwrap()` 在 panic 时会中毒，后续所有 buffer 操作失败。GPU 上下文是全局单例（OnceLock），中毒后整个进程的 GPU 功能不可用。
- **修复建议**: 改用 `parking_lot::RwLock`（不会中毒），或处理 `PoisonError`。

#### GPU2: batch_distance_l2 每次创建/销毁 buffer，无资源池化
- **文件**: src/storage/gpu/distance_gpu.rs:65-106
- **问题**: 每次调用 `batch_distance_l2` 创建 3 个 VkBuffer → 分配内存 → 上传 → 计算 → 下载 → 销毁。高频调用（向量搜索）时 Vulkan 对象创建/销毁开销显著。
- **修复建议**: 预分配 buffer 池，按大小分桶复用（参考 Vulkan VMA 思路）。

#### GPU3: download_buffer 为结果 buffer 重新分配内存（双重分配）
- **文件**: src/storage/gpu/buffer_ops.rs:61-94
- **问题**: `download_buffer` 先 `allocate_memory` 新内存绑定到 buffer，再 `map_memory` 读取。但 `batch_distance_l2` 中 dist_buf 已经在创建时绑定了内存。download 时再次 allocate + bind 是**重复操作**——前一次绑定的内存被覆盖泄漏。
- **修复建议**: 在 `upload_buffer` 阶段就保存 memory 引用，download 时复用同一块内存。

#### GPU4: upload_buffer 使用 HOST_VISIBLE + HOST_COHERENT，无 staging buffer
- **文件**: src/storage/gpu/buffer_ops.rs:29-58
- **问题**: 所有 buffer 使用 `HOST_VISIBLE | HOST_COHERENT` 内存。在独立 GPU 上，这类内存位于系统 RAM，带宽远低于 VRAM。应使用 `DEVICE_LOCAL` + staging buffer 模式。
- **修复建议**: 小数据用 HOST_VISIBLE，大数据用 staging → DEVICE_LOCAL 拷贝。
- **注意**: 对于集成 GPU（如国产信创平台），HOST_VISIBLE 即 DEVICE_LOCAL，此问题不严重。

#### GPU5: GpuExecutorImpl 的 scan_filter 和 batch_insert 回退到 CPU
- **文件**: src/storage/gpu/executor.rs:63-69
- **问题**: `GpuExecutorImpl` 的 `scan_filter` 和 `batch_insert_serialize` 直接调用 CPU 实现，GPU 路径未实现。但 `scan_filter_with_threshold` 和 `batch_insert_with_threshold` 会路由到 GPU executor，白走一趟检测逻辑。
- **修复建议**: 要么实现 GPU 路径，要么 `GpuExecutorImpl` 的 trait 实现也回退到 CPU（已做），但路由器应直接调 CPU。

#### GPU6: GpuContext::new() 创建所有 pipeline 但 TopK pipeline 未被使用
- **文件**: src/storage/gpu/context/init.rs:50, :82-85
- **问题**: `create_topk_pipeline` 创建了 TopK Vulkan pipeline，但 `GpuContext` 中没有任何公共方法调用 `topk()`。`topk()` 方法虽然实现了（topk_gpu.rs），但从未被任何上层代码调用。
- **修复建议**: 确认 TopK 是否需要集成到向量搜索路径，否则移除以减少 GPU 初始化开销。

#### GPU7: detect_vulkan_device 每次创建/销毁 Instance 探测
- **文件**: src/storage/gpu/thresholds.rs:65-98
- **问题**: `detect_vulkan_device` 创建 Vulkan Instance → 枚举设备 → 销毁 Instance。虽然 `GPU_AVAILABLE` 用 OnceLock 缓存了结果，但初始化时的 Instance 创建可能失败（如无 Vulkan 驱动）。
- **正向评价**: OnceLock 全局缓存是正确的模式，避免重复检测。

#### GPU8: filter_value_to_f64 字符串哈希转 f64 精度丢失
- **文件**: src/storage/gpu/executor.rs:269-281
- **问题**: 字符串通过 `hash.wrapping_mul(31).wrapping_add(byte)` 简单哈希后转 `f64`。f64 只有 52 位有效数字，但哈希值是 u64（64 位），高位信息丢失。不同字符串可能映射到相同 f64，导致过滤误匹配。
- **修复建议**: 字符串列过滤应使用字符串直接比较，而非哈希转数值。

#### GPU9: sm_gpu.rs batch_sm2/batch_sm9 逻辑完全重复（169 行 × 2）
- **文件**: src/storage/gpu/sm_gpu.rs:127-169 vs 172-214
- **问题**: `batch_sm2_scalar_mul` 和 `batch_sm9_scalar_mul` 除了 desc_pool/ds_layout/pipeline 不同，其余 40+ 行完全相同。
- **修复建议**: 提取 `fn batch_ec_mul_generic(&self, ..., pipeline_res: &PipelineRes)` 内部函数。

### WAL 模块（全 4 文件）

#### WAL1: write_record 错误处理逻辑反转
- **文件**: src/storage/wal/group_commit_batch.rs:248-265
- **代码**:
```rust
fn write_record(writer: &mut BufWriter<File>, entry: &WalEntry) -> bool {
    !(writer.write_all(...).is_err() || writer.write_all(...).is_err() || ...)
}
```
- **问题**: 使用 `!(a.is_err() || b.is_err() || ...)` 反转逻辑。虽然功能正确，但一旦 `write_all` 失败，后续 `write_all` 仍会执行（短路仅在 `.is_err()` 判断时，不在 `write_all` 调用时），写入不完整数据。
- **修复建议**: 使用 `?` 操作符或 `chain` 逐个写入，失败立即停止。

#### WAL2: flush_batch 中 fsync 前 writer.flush() 可能不完整
- **文件**: src/storage/wal/group_commit_batch.rs:193
- **代码**: `let fsync_result = writer.flush().and_then(|_| writer.get_ref().sync_data());`
- **问题**: `writer.flush()` 只是 BufWriter → File 的内存 flush。如果 `sync_data()` 失败（磁盘满），数据已在 Page Cache 中但未持久化。通知等待者"失败"后，数据可能在后续恢复时出现（非预期行为）。
- **修复建议**: 失败后应 truncate 文件到 flush 前位置，确保数据一致。

#### WAL3: maybe_rotate_file 重命名失败被静默忽略
- **文件**: src/storage/wal/group_commit_batch.rs:240
- **代码**: `let _ = std::fs::rename(wal_path, &final_old_path);`
- **问题**: `rename` 失败时旧 WAL 文件可能已被其他进程消费，静默忽略会导致 WAL 文件被覆盖。
- **修复建议**: rename 失败时应记录错误日志并停止轮转。

#### WAL4: WalReader 使用 String::from_utf8_lossy 丢失原始字节
- **文件**: src/storage/wal/reader.rs:149
- **问题**: `from_utf8_lossy` 将非法 UTF-8 替换为 `�`，恢复时表名被篡改。
- **修复建议**: 使用 `from_utf8` 返回错误，或存储原始字节在恢复时按原样传递。

#### WAL5: GroupCommitWal 的 Drop 唤醒信号用空 Checkpoint
- **文件**: src/storage/wal/group_commit.rs:125-135
- **问题**: Drop 时发送空 Checkpoint 唤醒后台线程。但 `flush_batch` 跳过空 Checkpoint（第 170-178 行），唤醒后线程立即退出。如果有非空请求在队列中但未被 `drain_remaining` 处理（因为 drain 只 try_recv），数据可能丢失。
- **分析**: `drain_remaining` 在 shutdown 时被调用，使用 `try_recv` 非阻塞收集。但如果此时通道中还有请求正在被 `collect_batch` 处理（并发窗口），这些请求会被遗漏。
- **修复建议**: Drop 前确保通道完全排空（`while rx.try_recv().is_ok()` + 处理），或使用 `drop(tx)` 关闭通道后 `while let Ok(req) = rx.recv()` 排空。

### Bitcask Index（3 文件）

#### IDX4: slot.rs acquire_write 无限 spin_loop，无退避
- **文件**: src/storage/bitcask/index/slot.rs:83-96
- **代码**:
```rust
loop {
    let s = self.seq.load(Ordering::Acquire);
    if s & 1 == 0 && self.seq.compare_exchange_weak(...).is_ok() {
        return s;
    }
    std::hint::spin_loop();
}
```
- **问题**: 高竞争下（多线程同时写同一 slot），`spin_loop()` 无退避上限，可能浪费大量 CPU。
- **修复建议**: 加 spin 次数上限（如 64 次），超限 `thread::yield_now()` 或退化为 `Mutex`。
- **关联**: 与已发现的 IDX1（hash_index.rs spin loop 无 backoff）同源。

#### IDX5: shard.rs overflow() 和 overflow_mut() 实现完全相同
- **文件**: src/storage/bitcask/index/shard.rs:79-87
- **代码**:
```rust
pub(crate) fn overflow(&self) -> parking_lot::MutexGuard<'_, OverflowTable> {
    self.overflow.lock()
}
pub(crate) fn overflow_mut(&self) -> parking_lot::MutexGuard<'_, OverflowTable> {
    self.overflow.lock()
}
```
- **问题**: 两个函数签名不同但实现完全相同（`parking_lot::Mutex` 的 `lock()` 返回可变 guard）。`overflow()` 的命名暗示只读，实际返回可变引用，误导。
- **修复建议**: 合并为一个 `overflow()` 函数，或使用 `RwLock` 区分读写。

#### IDX6: hash.rs hash_key 对短 key (< 16 字节) 未处理对齐
- **文件**: src/storage/bitcask/index/hash.rs:37-40
- **问题**: 尾部处理 `buf[..len - i].copy_from_slice(&key[i..])` 将剩余字节放在 buf 前部，后部补零。这意味着 key "ab" 和 "ab\0\0\0\0\0\0" 的哈希值不同（正确），但 "ab" 和 "ab\x00" 也不同——对于以 null 结尾的 C 字符串可能不期望。
- **影响**: 低风险，但对 null 结尾字符串的兼容性需注意。

### Bitcask Region（7 文件）

#### REG3: rotate_if_needed 每次 append 都调用 sync_camal_region_size
- **文件**: src/storage/bitcask/region/manager/rotate.rs:16-17
- **问题**: `sync_camal_region_size()` 在每次 `append` 时调用，读取 CAMAL 参数并比较。高频写入场景（9.1M ops/s 声称）下，每条记录都做一次全局参数读取+比较。
- **修复建议**: 用 Atomic 标记 CAMAL 参数版本号，版本不变则跳过。

#### REG4: do_rotate 中 build_sorted_indexes 在写入热路径执行
- **文件**: src/storage/bitcask/region/manager/rotate.rs:61
- **问题**: Region 轮转时调用 `build_sorted_indexes`（REG1 中已发现：全表解码 JSON），阻塞后续写入。Region 越大，轮转延迟越高。
- **修复建议**: 异步后台构建索引，轮转后先标记"索引构建中"，查询时 fallback 到全表扫描。

#### REG5: update_region_meta 中 format::decode_record 失败被忽略
- **文件**: src/storage/bitcask/region/manager/ops.rs:145
- **问题**: `if let Ok(...)` 模式，解码失败时 `key_zone` 不更新。长期运行后 Zone Map 不完整，可能返回不正确的范围查询结果（假阴性：遗漏本应命中的 region）。
- **修复建议**: 解码失败时记录 warning 日志，或用 key 字段（在 record header 中）至少更新 key_zone。

### Bitcask VLog（2 文件）

#### VLG4: VLogSegment.append 每次 sync_data，无批量
- **文件**: src/storage/bitcask/vlog/segment.rs:76-85
- **问题**: 每次 `append` 调用 `self.file.sync_data()`，与 Journal 的 group commit 模式不一致。大 value（>= 4KB）逐个 fsync，性能退化。
- **修复建议**: 提供 `append_batch` 接口，批量写入后单次 fsync。

#### VLG5: VLogSegment.open 对空文件使用 tempfile 作为 mmap 源
- **文件**: src/storage/bitcask/vlog/segment.rs:57-58
- **代码**:
```rust
let empty_file = tempfile::tempfile()?;
unsafe { Mmap::map(&empty_file)? }
```
- **问题**: 空 segment 文件用临时文件创建空 mmap。但 `tempfile::tempfile()` 创建的临时文件在 drop 时删除。虽然 `Mmap` 持有文件描述符不会真正删除，但在 Windows 上可能导致文件锁定问题。
- **修复建议**: 直接用 `MmapOptions::new().len(0).map()` 或内存映射空区域。

### Bitcask Journal Types + Reader

#### JRNL4: JournalWriter.flush_batch 中 eMMC 对齐填充可能跨记录边界
- **文件**: src/storage/bitcask/journal/types.rs:73-78
- **代码**:
```rust
let rem = self.batch_buf.len() % EMMC_PAGE_SIZE;
if rem != 0 {
    let padding = EMMC_PAGE_SIZE - rem;
    self.batch_buf.resize(self.batch_buf.len() + padding, 0);
}
```
- **问题**: 填充字节（全零）追加在 batch_buf 末尾。恢复扫描时 `read_frame` 依赖长度前缀，填充字节可能导致下一次 batch 的第一个字节被误读为新帧的起始（如果上次 batch 的最后一个帧恰好在填充区域）。
- **分析**: 填充在 batch_buf flush 后清空，下一次 batch 从 `write_pos` 开始。但 `write_pos` 包含了填充字节的长度。如果磁盘上的填充字节恰好形成合法帧头，恢复扫描会误解析。
- **修复建议**: 填充使用特殊标记（如 0xFF 前缀），或在帧格式中添加 batch 边界标记。

#### JRNL5: recovery_scan 对 CRC 错误静默停止而非报错
- **文件**: src/storage/bitcask/journal/reader.rs:112-118
- **问题**: CRC 错误或截断尾部时 `break` 停止扫描。如果中间帧损坏（非尾部），后续有效帧全部丢失。
- **修复建议**: CRC 错误时尝试跳过当前帧（按长度前缀），继续扫描后续帧。

### DirectIndex

#### DI1: DirectIndex.append 超出 capacity 时静默返回 key 但不存储 offset
- **文件**: src/storage/bitcask/index/direct_index.rs:59-66
- **代码**:
```rust
pub fn append(&self, offset: u64) -> i64 {
    let key = self.next_key.fetch_add(1, Ordering::AcqRel);
    let idx = key as usize;
    if idx < self.offsets.len() {
        self.offsets[idx].store(offset, Ordering::Release);
    }
    key as i64
}
```
- **问题**: 当 `idx >= self.offsets.len()` 时，key 已分配（next_key 递增）但 offset 未存储。后续 `get(key)` 返回 `None`，数据永久丢失。
- **修复建议**: 超出 capacity 时应扩容或返回错误。

#### DI2: DirectIndex.set 的 CAS 循环无退避
- **文件**: src/storage/bitcask/index/direct_index.rs:78-91
- **问题**: 与 IDX4 同类问题，`compare_exchange_weak` 循环无退避。

### Columnar Ops（2 文件）

#### CO1: columnar_filter 中比较逻辑重复 6 次（$gt/$lt/$gte/$lte）
- **文件**: src/executor/columnar_ops/columnar_read.rs:154-194
- **问题**: 每个比较操作符的 match 分支包含完全相同的 `(Some(a), Some(b)) => a > b` 模式，只是运算符不同。60+ 行重复代码。
- **修复建议**: 提取 `fn compare_values(v: &ColumnValue, target: &ColumnValue, op: &str) -> bool`。

#### CO2: columnar_filter 返回所有匹配行号但不返回实际数据
- **文件**: src/executor/columnar_ops/columnar_read.rs:196-210
- **问题**: `filter_scan` 返回 `matched: Vec<usize>`（行号），但响应中 `"matched_rows": json!(matched)` 只是行号数组。用户期望看到实际行数据。
- **修复建议**: 根据行号读取实际行数据返回。

### Pipeline Parallel（1 文件）

#### PP1: execute_pipeline_parallel 中 h.join().ok() 静默吞掉 panic
- **文件**: src/executor/pipeline/pipeline_parallel.rs:137
- **代码**: `handles.into_iter().flat_map(|h| h.join().ok()).collect()`
- **问题**: 如果某个步骤 panic，`h.join()` 返回 `Err`，`.ok()` 将其转为 `None`，`flat_map` 丢弃。结果中缺少该步骤，但不报错。
- **修复建议**: `join()` 失败时记录错误并添加失败的 `PipelineStepResult`。

---

## 二十、第七轮统计

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 7 | 0 | **7** |
| High | 30 | 5 | **35** |
| Medium | 38 | 9 | **47** |
| Low | 28 | 3 | **31** |
| **总计** | **103** | **17** | **120** |

### 重点新增问题

- **H29**: GPU buffer_mem 使用 std::sync::RwLock + unwrap()（中毒风险）
- **H30**: GPU download_buffer 双重分配内存泄漏
- **H31**: WAL write_record 失败后继续写入不完整数据
- **H32**: DirectIndex.append 超出 capacity 静默丢失数据
- **H33**: WAL Drop 唤醒信号可能导致数据丢失
- **M14**: GPU scan_filter/batch_insert GPU 路径未实现（假路由）
- **M15**: WAL WalReader from_utf8_lossy 篡改表名
- **M16**: Region rotate_if_needed 每次 append 读取 CAMAL 参数
- **M17**: VLog append 每次 fsync，无批量
- **M18**: Journal flush_batch eMMC 填充可能导致恢复扫描误解析
- **M19**: Columnar filter 比较逻辑重复 6 次
- **M20**: Pipeline parallel join().ok() 静默吞掉 panic
- **M21**: GPU filter_value_to_f64 字符串哈希精度丢失
- **L10**: GPU sm_gpu batch_sm2/batch_sm9 169 行重复
- **L11**: shard overflow()/overflow_mut() 完全相同
- **L12**: WAL maybe_rotate_file rename 失败静默忽略

### 覆盖进度更新

| 模块目录 | 已审文件 | 完成度 |
|---------|--------|--------|
| src/executor | 42/52 | **81%** |
| src/protocol | 13/15 | 87% |
| src/storage/gpu | 15/15 | **100%** |
| src/storage/wal | 4/4 | **100%** |
| src/storage/bitcask/journal | 4/4 | **100%** |
| src/storage/bitcask/index | 6/6 | **100%** |
| src/storage/bitcask/region | 8/8 | **100%** |
| src/storage/bitcask/vlog | 3/5 | **60%** |
| src/storage/bitcask | 28/50+ | **56%** |
| src/storage/bitcask_backend | 8/13 | 62% |
| src/storage/pax_backend | 7/15 | 47% |
| src/storage/vector/hnsw | 10/12 | 83% |
| src/storage/vector/ivf_pq | 5/5 | **100%** |
| src/crypto/sm2+sm3+sm4+sm9 | 18/25 | 72% |
| src/entity | 6/7 | 86% |
| src/dsqp | 8/10 | 80% |

### 改进后总可测试性评分: **22/100**（持平）
加分: GPU 模块 trait 抽象合理（+2）, WAL group commit 设计正确（+2）
扣分: GPU buffer 双重分配内存泄漏（-2）

---

# 附录 C: 第七轮审查文件清单

## 本轮新增已审查文件（~30 文件）

### GPU 模块 (15/15 = 100%)
- [✓] src/storage/gpu/mod.rs
- [✓] src/storage/gpu/public_api.rs
- [✓] src/storage/gpu/executor.rs
- [✓] src/storage/gpu/distance_gpu.rs
- [✓] src/storage/gpu/sm3_gpu.rs
- [✓] src/storage/gpu/sm_gpu.rs
- [✓] src/storage/gpu/topk_gpu.rs
- [✓] src/storage/gpu/buffer_ops.rs
- [✓] src/storage/gpu/drop_impl.rs
- [✓] src/storage/gpu/thresholds.rs
- [✓] src/storage/gpu/types.rs
- [✓] src/storage/gpu/context/mod.rs
- [✓] src/storage/gpu/context/init.rs
- [✓] src/storage/gpu/context/pipeline.rs

### WAL 模块 (4/4 = 100%)
- [✓] src/storage/wal/mod.rs
- [✓] src/storage/wal/group_commit.rs
- [✓] src/storage/wal/group_commit_batch.rs
- [✓] src/storage/wal/reader.rs
- [✓] src/storage/wal/types.rs

### Bitcask Index (6/6 = 100%)
- [✓] src/storage/bitcask/index/slot.rs
- [✓] src/storage/bitcask/index/shard.rs
- [✓] src/storage/bitcask/index/hash.rs
- [✓] src/storage/bitcask/index/direct_index.rs

### Bitcask Journal (4/4 = 100%)
- [✓] src/storage/bitcask/journal/reader.rs
- [✓] src/storage/bitcask/journal/types.rs

### Bitcask Region (8/8 = 100%)
- [✓] src/storage/bitcask/region/manager/mod.rs
- [✓] src/storage/bitcask/region/manager/core.rs
- [✓] src/storage/bitcask/region/manager/ops.rs
- [✓] src/storage/bitcask/region/manager/rotate.rs
- [✓] src/storage/bitcask/region/types/mod.rs
- [✓] src/storage/bitcask/region/types/zone_map.rs
- [✓] src/storage/bitcask/region/types/sorted_index.rs
- [✓] src/storage/bitcask/region/types/meta.rs

### Bitcask VLog (3/5 = 60%)
- [✓] src/storage/bitcask/vlog/types.rs
- [✓] src/storage/bitcask/vlog/segment.rs

### Executor 剩余 (4/52)
- [✓] src/executor/columnar_ops/mod.rs
- [✓] src/executor/columnar_ops/columnar_read.rs
- [✓] src/executor/columnar_ops/columnar_write.rs
- [✓] src/executor/pipeline/pipeline_parallel.rs

---

> **最后更新**: 2026-06-17 (第7轮完成) | **问题**: 120 | **轮次**: 7 | **覆盖**: ~52%

---

## 二十一、逐文件深度审查（第八轮 — 向量子系统全模块）

### TranSQL+ 模块（4 文件）

#### VT1: feedback_params 使用 reward 近似延迟，非真实测量值
- **文件**: src/storage/vector/transql/inference.rs:272
- **代码**:
```rust
(1.0 / reward.max(0.001) * 1000.0) as u64, // 近似延迟
```
- **问题**: 延迟被近似为 `1000/reward`，当 reward=0.5 时延迟=2000us，reward=0.9 时延迟=1111us。这个近似值被传给 `self_learning.feedback_query()` 作为真实延迟使用，污染自学习引擎的延迟预测模型。
- **修复建议**: 由调用方传入真实测量延迟（函数签名已有 `latency_us` 参数但在 `feedback_params` 中未使用）。

#### VT2: simple_rand 确定性 PRNG 基于 step 计数，探索行为可预测
- **文件**: src/storage/vector/transql/rl_tuning.rs:119 (通过 inference.rs:230 调用)
- **问题**: `simple_rand(training_steps)` 使用确定性哈希，相同 step 总产生相同随机值。在 epsilon-greedy 中，探索/利用决策完全由 step 数决定，而非查询特征。攻击者可预测何时进入探索阶段。
- **影响**: 低风险（嵌入式场景安全威胁低），但确定性探索可能导致参数空间采样不均匀。
- **修复建议**: 混入查询特征哈希或系统时间戳。

#### VT3: IntentWeights::update 梯度公式简化，非标准 cross-entropy
- **文件**: src/storage/vector/transql/intent.rs:193-199
- **代码**:
```rust
let gradient = prob - target_val;
for (w, &feat) in weight_row.iter_mut().zip(features.0.iter()) {
    *w -= lr * gradient * feat;
}
```
- **问题**: 标准 softmax cross-entropy 梯度为 `(prob - target) * x`，这里实现正确。但 `learning_rate` 默认 0.01 且无梯度裁剪，极端特征值（如 dataset_size=1B → size_norm=1.0）可能导致权重爆炸。
- **修复建议**: 添加梯度裁剪（如 `gradient.clamp(-1.0, 1.0)`）或权重正则化。

### LiTune 模块（4 文件）

#### LT1: state_hash 使用简单哈希，不同参数状态可能碰撞
- **文件**: src/storage/vector/litune/q_learning.rs:94-103
- **代码**:
```rust
fn state_hash(&self) -> u64 {
    let mut h: u64 = 0;
    for (param, &value) in &self.current_params {
        h = h.wrapping_mul(31).wrapping_add(*param as u64).wrapping_add(value as u64);
    }
    h
}
```
- **问题**: HashMap 迭代顺序不确定，相同参数集合可能因迭代顺序不同产生不同哈希值。Q-table 中相同物理状态可能有多个条目，导致学习效率降低。
- **修复建议**: 按参数枚举顺序固定迭代（如 `TunableParam::EfSearch` → `M` → `Nprobe`）。

#### LT2: reward_history.remove(0) 是 O(n) 操作
- **文件**: src/storage/vector/litune/q_learning.rs:184-186
- **代码**:
```rust
self.reward_history.push(reward);
if self.reward_history.len() > 1000 {
    self.reward_history.remove(0);
}
```
- **问题**: `Vec::remove(0)` 需要移动所有后续元素，O(n) 复杂度。在高频调用场景下（每批查询后调用），1000 元素的移动开销累积。
- **修复建议**: 使用 `VecDeque` 替代 `Vec`，`pop_front()` 为 O(1)。

#### LT3: DotKnobSelector::record_observation 同样使用 Vec::remove(0)
- **文件**: src/storage/vector/litune/tuning.rs:67-69
- **问题**: 与 LT2 同类问题，每个参数的观测历史使用 `Vec::remove(0)` 淘汰旧数据。

### HybridOptimizer 模块（4 文件）

#### HO1: record_filter_result 的 selectivity 计算语义反转
- **文件**: src/storage/vector/hybrid_optimizer/optimizer.rs:114
- **代码**:
```rust
let selectivity = 1.0 - (passed_count as f32 / total_candidates as f32);
```
- **问题**: 这计算的是**过滤率**（被过滤掉的比例），而非**选择性**（通过的比例）。后续 `choose_strategy` 中 `selectivity >= 0.7` 判断的是"70% 被过滤"即"30% 通过"，语义混乱。
- **影响**: 策略选择逻辑与论文定义相反——高过滤率（低通过率）时选择 PreFilter，实际应选择 PostFilter。
- **修复建议**: 改为 `selectivity = passed_count as f32 / total_candidates as f32`。

#### HO2: SharedPartitionScan 查询-分区匹配使用 contains() 线性搜索
- **文件**: src/storage/vector/hybrid_optimizer/scan.rs:50
- **代码**:
```rust
.filter(|&q| query_partitions[q].contains(&partition_id))
```
- **问题**: 对每个 (query, partition) 对调用 `Vec::contains()`，O(partitions_per_query)。当查询数和分区数都较大时，总体复杂度 O(Q * P * avg_partitions)。
- **修复建议**: 预构建 `partition → queries` 反向索引。

### Quake Adaptive 模块（4 文件）

#### QA1: QueryWorkloadPredictor::record_query 使用 Vec::remove(0)
- **文件**: src/storage/vector/quake_adaptive/predictor.rs:48-49
- **问题**: 与 LT2 同类问题，O(n) 淘汰旧查询记录。

#### QA2: UTuneIndexSelector::select 探索概率计算使用取模近似
- **文件**: src/storage/vector/quake_adaptive/selector.rs:83
- **代码**:
```rust
let explore = (self.total_selections % 10) < (self.epsilon * 10.0) as u64;
```
- **问题**: 用取模运算近似概率。当 epsilon=0.3 时，`0.3*10=3`，即每 10 次选择中前 3 次探索。这导致探索模式高度规律（每 10 次一个周期），而非随机。
- **修复建议**: 使用与 VT2 相同的伪随机数生成器。

### PDX Layout 模块（3 文件）

#### PDX1: update_dimension_stats 每次 insert_batch 遍历所有 block
- **文件**: src/storage/vector/pdx_layout/layout.rs:133-169
- **问题**: `insert_batch` 调用 `update_dimension_stats()`，后者遍历所有 block 的所有维度计算方差。复杂度 O(blocks * dimensions * vectors_per_block)。高频插入场景下成为瓶颈。
- **修复建议**: 增量更新方差（Welford 算法），仅处理新插入的 block。

#### PDX2: search 方法为所有向量创建 candidates 后再逐维度剪枝
- **文件**: src/storage/vector/pdx_layout/pruning.rs:18-24
- **代码**:
```rust
for block in &self.blocks {
    for &id in &block.ids {
        candidates.push((id, 0.0));
    }
}
```
- **问题**: 初始 candidates 包含所有向量。对于大索引（百万级），初始分配和后续剪枝的内存和计算开销显著。
- **修复建议**: 使用 block 级别的 zone map 预剪枝，跳过整个 block 距离下界已超过阈值的 block。

### ID Compression 模块（4 文件）

#### IDC1: compressor.rs 源文件注释编码损坏
- **文件**: src/storage/vector/id_compression/compressor.rs:1-8
- **问题**: 文件头部注释和行内注释使用乱码编码（疑似 GBK/GB2312 编码被当作 UTF-8 解读），如 `鏍稿績鍘嬬缉缁撴瀯妯″潡`。代码功能正常但注释不可读，影响维护。
- **修复建议**: 重新用 UTF-8 编码写注释。

#### IDC2: CompressedIdList::get_range 的 fallback 路径 O(start) 复杂度
- **文件**: src/storage/vector/id_compression/compressor.rs:166-169
- **代码**:
```rust
let mut prefix = self.base;
for i in 0..start {
    prefix += bitunpack_one(&self.packed, self.bits_per_id, i);
}
```
- **问题**: 当 `prefix_sum` 为 None 时（单元素或 bits_per_id=0），`get_range` 需要从头累加到 start。对于大 start 值，这是 O(start)。
- **修复建议**: `prefix_sum` 应始终构建（即使单元素），或在 `get_range` 中也构建临时前缀和。

### TurboQuant 模块（4 文件）

#### TQ1: generate_rotation 对非 2 幂维度返回缩放单位矩阵
- **文件**: src/storage/vector/turbo_quant/quantizer.rs:83-87
- **代码**:
```rust
if !dim.is_power_of_two() {
    return (0..dim)
        .map(|i| (0..dim).map(|j| if i == j { scale } else { 0.0 }).collect())
        .collect();
}
```
- **问题**: 非 2 幂维度（如 768、1536）使用缩放单位矩阵代替 Hadamard 矩阵。单位矩阵不提供 JL 变换的均匀化效果，量化精度显著下降。768 维是常见嵌入维度，此问题影响面大。
- **修复建议**: 使用随机正交矩阵（QR 分解生成）或补零到最近 2 幂后 Hadamard 变换。

#### TQ2: MultiVectorCompressor::train 仅 5 次 K-Means 迭代
- **文件**: src/storage/vector/turbo_quant/compressor.rs:48
- **问题**: K-Means 仅迭代 5 次，对于 256 个质心和大量 patch 数据，可能远未收敛。质心初始化使用均匀采样（非 k-means++），初始质量无保证。
- **修复建议**: 增加迭代次数或添加收敛检查（质心移动 < 阈值时提前停止）。

### SVFusion 模块（3 文件）

#### SVF1: search 方法创建 PipelineTask 对象但从不使用
- **文件**: src/storage/vector/svfusion/engine.rs:144-223
- **问题**: 每个 pipeline 阶段创建 `PipelineTask` 对象并记录 debug 日志，但 task 对象本身从未被传递或使用。这是纯开销（内存分配 + 字段初始化）。
- **修复建议**: 移除 PipelineTask 创建，仅保留 tracing 日志。

#### SVF2: batch_search GPU 路径与 CPU 路径实现完全相同
- **文件**: src/storage/vector/svfusion/engine.rs:255-269 vs 272-289
- **问题**: GPU 和 CPU 分支的代码完全相同（都使用 `distance()` 函数逐个计算），仅 chunk 大小不同（GPU=1024, CPU=16）。GPU 路径未使用任何 GPU 加速。
- **修复建议**: GPU 路径应调用 `gpu::batch_distance()` 或标记为 TODO。

### HNSW Ops 模块（3 文件）

#### HO3: select_neighbors_heuristic 使用线性搜索查找候选向量
- **文件**: src/storage/vector/hnsw_ops/bitset.rs:257-259
- **代码**:
```rust
let cand_vec = match candidate_vecs.iter().find(|(id, _)| *id == cand.node_id) {
```
- **问题**: 对每个候选调用 `Vec::find()`，O(n) 查找。在 max_conn=16 且候选集较大时，总体 O(n*m)。
- **修复建议**: 使用 HashMap<NodeId, &[f32]> 替代 Vec 查找。

#### HO4: compact() 通过重新 insert 重建索引，性能退化
- **文件**: src/storage/vector/hnsw_ops/compact.rs:44-47
- **代码**:
```rust
for (id, vector) in live {
    self.insert(id, vector);
}
```
- **问题**: `compact()` 对所有存活向量重新执行 `insert()`，包括随机层级分配、邻居搜索、链接等。对于百万级索引，这是 O(n * M * log(n)) 的操作，可能需要数分钟。
- **修复建议**: 直接重建 nodes 数组（压缩空槽位），保留原有图结构，而非重新构建索引。

### Semantic Cache 模块（3 文件）

#### SC1: hash_vector 步长为 4，丢失 75% 维度信息
- **文件**: src/storage/vector/semantic_cache/cache_core.rs:133-137
- **代码**:
```rust
pub(crate) fn hash_vector(&self, v: &[f32]) -> u64 {
    let mut h = self.hash_seed;
    for &x in v.iter().step_by(4) {
        h = h.wrapping_mul(31).wrapping_add(x.to_bits() as u64);
    }
    h
}
```
- **问题**: `step_by(4)` 只采样 25% 的维度。两个不同向量如果每 4 个维度相同就哈希碰撞，导致缓存误命中。在 128 维空间中，仅使用 32 个维度做哈希。
- **修复建议**: 移除 `step_by(4)`，遍历所有维度。或使用更好的哈希策略（如 MinHash）。

#### SC2: evict 的优先级计算中 accept_rate 权重过低
- **文件**: src/storage/vector/semantic_cache/cache_core.rs:197
- **代码**:
```rust
let priority = elapsed + accept_rate * 0.1;
```
- **问题**: `elapsed` 单位是秒（通常 0~300），`accept_rate` 是 0~1 且乘以 0.1。accept_rate 的贡献（0~0.1）相对于 elapsed（0~300）可忽略不计。实际上退化为纯 LRU，vCache 的质量感知淘汰策略被架空。
- **修复建议**: 归一化 elapsed 到 [0,1] 范围，或增大 accept_rate 权重。

#### SC3: rand_epsilon 的归一化可能产生 >= 1.0 的值
- **文件**: src/storage/vector/semantic_cache/rl_rag.rs:22
- **代码**:
```rust
let normalized = ((val >> 32) as f64) / (u32::MAX as f64);
```
- **问题**: `(val >> 32)` 的范围是 0..2^32-1，除以 `u32::MAX`(=2^32-1) 得到 [0.0, 1.0]。但 `u32::MAX as f64` = 4294967295.0，而 `(val >> 32) as f64` 最大也是 4294967295.0，所以 `normalized` 最大 = 1.0。当 normalized == 1.0 时，`1.0 < epsilon` 永远为 false（因为 epsilon <= 1.0），这是正确的。但边界情况值得验证。
- **影响**: 实际影响极低，但代码意图不够清晰。
- **修复建议**: 使用 `(val >> 32) as f64 / (1u64 << 32) as f64` 确保范围为 [0, 1)。

---

## 二十二、第八轮统计

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 7 | 0 | **7** |
| High | 35 | 2 | **37** |
| Medium | 47 | 13 | **60** |
| Low | 31 | 10 | **41** |
| **总计** | **120** | **25** | **145** |

### 重点新增问题

- **H34**: HybridOptimizer `record_filter_result` selectivity 语义反转（策略选择逻辑与论文相反）
- **H35**: TurboQuant `generate_rotation` 对非 2 幂维度返回单位矩阵（768/1536 维量化精度显著下降）
- **M22**: TranSQL `feedback_params` 使用 reward 近似延迟污染自学习引擎
- **M23**: LiTune `state_hash` 迭代顺序不确定导致 Q-table 碰撞
- **M24**: PDX `update_dimension_stats` 每次 insert 遍历全部 block
- **M25**: SVFusion `batch_search` GPU 路径与 CPU 路径完全相同（假 GPU 加速）
- **M26**: SemanticCache `hash_vector` step_by(4) 丢失 75% 维度
- **M27**: HNSW `compact()` 通过重新 insert 重建索引（O(n*M*log(n))）
- **M28**: MultiVectorCompressor K-Means 仅 5 次迭代可能不收敛
- **M29**: UTuneIndexSelector 探索模式高度规律（取模近似）
- **M30**: SemanticCache `evict` 退化为纯 LRU（vCache 质量因子被架空）
- **M31**: compressor.rs 注释编码损坏（GBK 乱码）
- **M32**: TranSQL `IntentWeights::update` 无梯度裁剪
- **L13**: LiTune/HybridOptimizer/Quake 多处 `Vec::remove(0)` O(n) 操作（3 处）
- **L14**: SharedPartitionScan 查询-分区匹配 O(n) 线性搜索
- **L15**: PDX search 初始 candidates 包含所有向量
- **L16**: HNSW `select_neighbors_heuristic` 线性搜索候选向量
- **L17**: SVFusion search 创建无用 PipelineTask 对象
- **L18**: TranSQL simple_rand 确定性 PRNG
- **L19**: rand_epsilon 边界值语义不清

### 覆盖进度更新

| 模块目录 | 已审文件 | 完成度 |
|---------|--------|--------|
| src/executor | 42/52 | **81%** |
| src/protocol | 13/15 | 87% |
| src/storage/gpu | 15/15 | **100%** |
| src/storage/wal | 5/5 | **100%** |
| src/storage/bitcask | 28/50+ | **56%** |
| src/storage/vector/transql | 4/4 | **100%** |
| src/storage/vector/litune | 4/4 | **100%** |
| src/storage/vector/hybrid_optimizer | 4/4 | **100%** |
| src/storage/vector/quake_adaptive | 4/4 | **100%** |
| src/storage/vector/pdx_layout | 3/3 | **100%** |
| src/storage/vector/id_compression | 4/4 | **100%** |
| src/storage/vector/turbo_quant | 4/4 | **100%** |
| src/storage/vector/svfusion | 3/3 | **100%** |
| src/storage/vector/hnsw_ops | 3/3 | **100%** |
| src/storage/vector/semantic_cache | 3/3 | **100%** |
| src/storage/vector/hnsw | 13/13 | **100%** |
| src/storage/vector/ivf_pq | 5/5 | **100%** |
| src/storage/vector/self_learning | 8/8 | **100%** |
| src/storage/vector/store | 7/7 | **100%** |
| src/storage/vector (其他) | ~10/~20 | 50% |
| src/crypto | 18/25 | 72% |
| src/entity | 6/7 | 86% |
| src/dsqp | 8/10 | 80% |

### 改进后总可测试性评分: **24/100**（+2）
加分: 向量子系统模块化设计合理（+2），PDX 列式布局 SIMD 友好（+1）
扣分: selectivity 语义反转影响策略正确性（-1）

---

# 附录 D: 第八轮审查文件清单

## 本轮新增已审查文件（~40 文件）

### Vector — TranSQL+ (4/4 = 100%)
- [✓] src/storage/vector/transql/mod.rs
- [✓] src/storage/vector/transql/inference.rs
- [✓] src/storage/vector/transql/intent.rs
- [✓] src/storage/vector/transql/rl_tuning.rs

### Vector — LiTune (4/4 = 100%)
- [✓] src/storage/vector/litune/mod.rs
- [✓] src/storage/vector/litune/core.rs
- [✓] src/storage/vector/litune/q_learning.rs
- [✓] src/storage/vector/litune/tuning.rs

### Vector — HybridOptimizer (4/4 = 100%)
- [✓] src/storage/vector/hybrid_optimizer/mod.rs
- [✓] src/storage/vector/hybrid_optimizer/optimizer.rs
- [✓] src/storage/vector/hybrid_optimizer/partition.rs
- [✓] src/storage/vector/hybrid_optimizer/scan.rs

### Vector — Quake Adaptive (4/4 = 100%)
- [✓] src/storage/vector/quake_adaptive/mod.rs
- [✓] src/storage/vector/quake_adaptive/partition.rs
- [✓] src/storage/vector/quake_adaptive/predictor.rs
- [✓] src/storage/vector/quake_adaptive/selector.rs

### Vector — PDX Layout (3/3 = 100%)
- [✓] src/storage/vector/pdx_layout/mod.rs
- [✓] src/storage/vector/pdx_layout/layout.rs
- [✓] src/storage/vector/pdx_layout/pruning.rs

### Vector — ID Compression (4/4 = 100%)
- [✓] src/storage/vector/id_compression/mod.rs
- [✓] src/storage/vector/id_compression/compressor.rs
- [✓] src/storage/vector/id_compression/ans.rs
- [✓] src/storage/vector/id_compression/bitpack.rs

### Vector — TurboQuant (4/4 = 100%)
- [✓] src/storage/vector/turbo_quant/mod.rs
- [✓] src/storage/vector/turbo_quant/compressor.rs
- [✓] src/storage/vector/turbo_quant/quantizer.rs
- [✓] src/storage/vector/turbo_quant/scheduler.rs

### Vector — SVFusion (3/3 = 100%)
- [✓] src/storage/vector/svfusion/mod.rs
- [✓] src/storage/vector/svfusion/engine.rs
- [✓] src/storage/vector/svfusion/types.rs

### Vector — HNSW Ops (3/3 = 100%)
- [✓] src/storage/vector/hnsw_ops/mod.rs
- [✓] src/storage/vector/hnsw_ops/bitset.rs
- [✓] src/storage/vector/hnsw_ops/compact.rs

### Vector — Semantic Cache (3/3 = 100%)
- [✓] src/storage/vector/semantic_cache/mod.rs
- [✓] src/storage/vector/semantic_cache/cache_core.rs
- [✓] src/storage/vector/semantic_cache/rl_rag.rs

### Vector — HNSW Search Variants (6/6 = 100%)
- [✓] src/storage/vector/hnsw/search_adaptive.rs
- [✓] src/storage/vector/hnsw/search_budget.rs
- [✓] src/storage/vector/hnsw/search_leann.rs
- [✓] src/storage/vector/hnsw/search_mips.rs — 第9轮
- [✓] src/storage/vector/hnsw/search_navi.rs — 第9轮
- [✓] src/storage/vector/hnsw/search_shg.rs — 第9轮

---

---

## 二十三、逐文件深度审查（第九轮 — 向量剩余 + 存储辅助）

### HNSW Core（8 文件）

#### H36: insert() 对按值传递的 vector 不必要 clone
- **文件**: src/storage/vector/hnsw/insert.rs:26
- **代码**:
```rust
let node = HnswNode {
    id,
    vector: vector.clone(),  // vector 已按值传入，无需 clone
    // ...
};
```
- **问题**: `insert(&self, id: u64, vector: Vec<f32>, ...)` 中 vector 是按值传递的，直接 move 即可，`.clone()` 产生不必要的堆分配和 memcpy。
- **修复建议**: 删除 `.clone()`，直接使用 `vector`。

#### H37: remove() 遍历整个 compressed_neighbor_cache 清理引用
- **文件**: src/storage/vector/hnsw/insert.rs:125-144
- **问题**: 删除节点时遍历 cache 中所有条目的所有层所有邻居，查找并移除被删节点 ID。复杂度 O(cache_size × layers × max_neighbors)，高并发删除场景下成为瓶颈。
- **修复建议**: 维护反向索引（被删节点 → 哪些节点引用了它），或在合并/压缩时惰性清理。

#### H38: merge() 对每个向量逐个调用 self.insert()
- **文件**: src/storage/vector/hnsw/merge.rs:29
- **问题**: `merge()` 遍历源索引所有向量，逐个调用 `self.insert()`。每个 insert 涉及层级选择、邻居搜索、连接建立，总体 O(n × M × log(n))。且 line 29 先将所有向量 clone 到 Vec 中再逐个 insert（M33），双倍内存峰值。
- **修复建议**: 批量构建：先分配节点数组，再并行建立连接；或使用 `bulk_insert` 路径。

#### H39: 四个构造函数共享 30+ 行重复初始化代码
- **文件**: src/storage/vector/store/core.rs (new/new_featured/with_router_config/with_config)
- **问题**: `new()`、`new_featured()`、`with_router_config()`、`with_config()` 四个构造函数各自重复约 30 行组件初始化代码（HNSW 索引创建、缓存初始化、压缩器配置等）。任何组件初始化逻辑变更需要同步修改四处。
- **修复建议**: 提取 `init_components(config) -> Self` 私有方法，所有构造函数委托调用。

#### H40: bloom filter false negative 时静默返回空结果
- **文件**: src/storage/vector/store/search.rs:34
- **代码**:
```rust
if bloom_filter.might_contain(query_hash) == false {
    return Ok(vec![]);  // 静默返回空，无错误指示
}
```
- **问题**: 布隆过滤器只有 false positive 没有 false negative——但这里判断的是查询向量的哈希是否"可能在集合中"。如果实现有 bug 导致 false negative，所有合法查询被静默丢弃，无任何错误日志或指标。
- **修复建议**: 添加 `metrics.bloom_false_negative_suspect` 计数器；或使用布隆过滤器仅作加速（positive 时跳过全表扫描），不用作门控。

#### H41: SIMD cosine distance norm 累积 bug
- **文件**: src/storage/vector/distance.rs:184-189
- **代码**:
```rust
// SIMD pass 后
let mut final_norm_a = hsum256_ps(norm_a_vec); // 已经是 sum of squares
final_norm_a = final_norm_a.sqrt(); // ← 此时已是 L2 norm
// scalar tail（当 dim 不是 8 的倍数时）
for i in (simd_end)..a.len() {
    final_norm_a += a[i] * a[i]; // ← bug: 加的是平方值，不是 sqrt 后的值
}
```
- **问题**: SIMD pass 将 sum-of-squares 存入 norm_a_vec，取出后立即 sqrt 得到 L2 norm。但 scalar tail 继续累加原始平方值（而非已 sqrt 的值），导致最终 norm 错误。对于 768 维（768 % 8 = 0）不受影响，但 1536 维（1536 % 8 = 0）也不受影响——只有非 8 对齐维度（如 128+3=131 维）会触发 bug。
- **修复建议**: scalar tail 累加平方值到临时变量，最后一次性 sqrt：`final_norm_a = (simd_sum + scalar_sum).sqrt()`。

#### H42: train_ivf_pq 双重 clone 所有向量
- **文件**: src/storage/vector/engine_router/router_core.rs:175,181
- **问题**: `train_ivf_pq` 调用 `self.snapshot()` 获取所有向量的克隆副本（line 175），然后又对每个向量再次 clone（line 181）传给 PQ 训练。对于 1M × 768 维数据集，额外 ~3GB 内存开销。
- **修复建议**: snapshot 返回引用或使用 `Cow<Vec<f32>>`；PQ 训练接受 `&[Vec<f32>]` 而非 owned。

#### H43: search() 每次调用获取 utune 写锁
- **文件**: src/storage/vector/engine_router/router_search.rs:13-18
- **代码**:
```rust
pub fn search(&self, query: &[f32], k: usize, ...) -> Result<Vec<...>> {
    let mut utune = self.utune.write().unwrap(); // 每次搜索都写锁
    // ...
}
```
- **问题**: 每次 search 调用获取 `RwLock` 的写锁，串行化所有搜索请求。UTune 仅在更新统计时需要写锁，搜索路径仅需读锁。
- **修复建议**: 分离读写路径：搜索时 `read()` 锁读取策略，搜索完成后 `write()` 锁更新统计。

### Store 模块（6 文件）

#### M38: record_query_latency 使用 Vec::remove(0) O(n) 操作
- **文件**: src/storage/vector/store/core.rs:372
- **问题**: 与 L13 同类问题。`recent_latencies.remove(0)` 在高频查询场景下累积开销。
- **修复建议**: 使用 `VecDeque`。

#### M39: enable_turbo_quant 在空 store 上用合成数据训练压缩器
- **文件**: src/storage/vector/store/features.rs:33-34
- **问题**: 当 store 为空时，生成随机合成数据训练 TurboQuant 压缩器。后续真实数据插入后压缩器参数不匹配，量化精度显著下降。
- **修复建议**: 延迟训练到首次 insert 达到阈值（如 1000 条）后触发；或在 enable 时要求提供训练数据。

#### M40: train_bloom_oracles 特征不足时用确定性负样本
- **文件**: src/storage/vector/store/features.rs:132-146
- **问题**: 当正样本不足时，生成确定性伪随机负样本。这些负样本的分布与真实查询分布不匹配，训练出的布隆过滤器 oracle 准确率低。
- **修复建议**: 要求最低样本数，不足时返回错误而非生成伪数据。

#### M41: QUERY_REGION_QF 全局静态变量，跨实例污染
- **文件**: src/storage/vector/store/search.rs:5-9
- **代码**:
```rust
static QUERY_REGION_QF: Lazy<Mutex<QueryRegionQF>> = Lazy::new(|| ...);
```
- **问题**: 全局单例 Quotient Filter，所有 VectorStore 实例共享。多租户场景下，一个实例的查询模式污染另一个实例的区域统计。
- **修复建议**: 将 QF 移入 VectorStore 实例字段。

#### M42: post_search_feedback 特征第一个元素始终为 0.0
- **文件**: src/storage/vector/store/search.rs:211
- **问题**: 反馈特征向量的第一个元素初始化为 0.0 且从未被赋值。GPTuner 使用该特征向量训练轻量模型，常量零特征引入噪声。
- **修复建议**: 删除该常量零元素，或用有意义的特征（如查询延迟）填充。

#### M43: search_radius accuracy 计算恒为 0.95
- **文件**: src/storage/vector/store/search_extra.rs:46-50
- **代码**:
```rust
let accuracy = if result_count >= result_count.max(1) { 0.95 } else { 0.0 };
```
- **问题**: `result_count >= result_count.max(1)` 恒为 true（任何数 ≥ 自身），accuracy 始终返回 0.95。应与 ground truth 比较。
- **修复建议**: 如果无 ground truth 可比较，删除 accuracy 字段或标记为 `None`。

#### M44: feedback_cache 全局静态 LAST_THRESHOLD，跨实例污染
- **文件**: src/storage/vector/store/search_extra.rs:237
- **问题**: 与 M41 同类。全局 `LAST_THRESHOLD` 静态变量在所有 VectorStore 实例间共享，一个实例的阈值调整影响其他实例。
- **修复建议**: 移入实例字段。

#### M45: utune.write().unwrap() 可能 panic
- **文件**: src/storage/vector/engine_router/router_core.rs:164
- **问题**: 如果任何线程在持锁时 panic，`RwLock` 被 poisoned，后续 `.unwrap()` 直接 panic 导致整个进程崩溃。
- **修复建议**: 使用 `.unwrap_or_else(|e| e.into_inner())` 或记录错误后返回默认值。

#### M46: router_search.rs 整个文件 GBK 编码损坏
- **文件**: src/storage/vector/engine_router/router_search.rs (全文)
- **问题**: 与 M31（compressor.rs）同类问题。文件中多处中文注释显示为 GBK 乱码（如 `ì╗╩²╨┼╡─` 等），影响代码可读性和维护。
- **修复建议**: 将文件编码转换为 UTF-8（`iconv -f GBK -t UTF-8`），或重写注释。

### HNSW Search Variants（3 文件）

#### L33: search_mips.rs `_improved` 变量始终为 false
- **文件**: src/storage/vector/hnsw/search_mips.rs:33-34
- **代码**:
```rust
let mut _improved = false;  // L33
// ... L34 设置为 false，但循环中从未改为 true
```
- **问题**: 上层贪心下降循环的终止条件依赖 `_improved`，但该变量始终为 false，循环体永远不会执行改进逻辑，退化为单次下降。
- **修复建议**: 在找到更近邻居时设置 `_improved = true`。

#### L34: search_navi.rs 选择率采样有偏差
- **文件**: src/storage/vector/hnsw/search_navi.rs:29
- **问题**: 选择率估算仅取前 256 个节点按插入顺序采样，非随机采样。如果数据按相似性顺序插入（常见于批量导入），前 256 个节点可能高度相似，导致选择率估算偏差。
- **修复建议**: 随机采样或使用 reservoir sampling。

#### L35: search_shg.rs patience 硬编码为 5
- **文件**: src/storage/vector/hnsw/search_shg.rs:103
- **问题**: Patience in Proximity 策略的 patience 参数硬编码为 5，不同数据集和查询分布可能需要不同的早停阈值。
- **修复建议**: 移入 HnswConfig 配置。

#### L36: search_shg.rs SHG shortcut 使用 layer 0 邻居
- **文件**: src/storage/vector/hnsw/search_shg.rs:37
- **问题**: SHG（Shortcut Graph）设计意图是层间直连通道加速上层搜索，但实现中 shortcut 邻居来自 layer 0，与标准 HNSW 上层搜索无本质区别。
- **修复建议**: 实现真正的层间 shortcut：在每层维护少量跨层直连指针。

### HNSW Optimize + PQ（2 文件）

#### M34: optimize_fasthnsw 嵌套循环中 clone 邻居向量
- **文件**: src/storage/vector/hnsw/optimize.rs:51
- **问题**: 在优化循环中对每个节点的每个邻居调用 `.clone()` 获取向量副本。优化是离线操作但数据量大时内存峰值显著。
- **修复建议**: 使用引用或索引访问。

#### M35: optimize_revisiting_pg O(m²) 遮挡检测
- **文件**: src/storage/vector/hnsw/optimize.rs:138-161
- **问题**: Revisiting PG Construction 的遮挡检测对每个候选节点与已选邻居计算距离，复杂度 O(m²) per node per layer。当 m=16 时可接受，但 m=64 时退化严重。
- **修复建议**: 使用空间分区树加速遮挡检测。

#### M36: PQ k-means 仅 10 次迭代
- **文件**: src/storage/vector/hnsw/pq.rs:45
- **问题**: 产品量化的 K-Means 训练仅迭代 10 次，对于高维数据（768D）通常需要 50-100 次才能收敛。未收敛的码本导致量化误差增大，搜索召回率下降。
- **修复建议**: 增加迭代次数到 50+，或添加收敛检测（质心移动 < epsilon 时停止）。

#### M37: reencode_all_pq 双 pass 设计
- **文件**: src/storage/vector/hnsw/pq.rs:121-131
- **问题**: 先收集所有需要重编码的 (id, vector) 对到 Vec，再逐个应用新编码。双 pass 设计在大数据集上产生不必要的内存峰值。
- **修复建议**: 单 pass 遍历并就地更新。

#### L20: encode_pq 暴力搜索 256 个质心
- **文件**: src/storage/vector/hnsw/pq.rs:68-86
- **问题**: 每个子空间编码时暴力遍历 256 个质心找最近。256 个质心数量不大，但在批量编码（百万级向量）时累积开销可观。
- **修复建议**: 使用 KD-tree 或 ball-tree 加速质心查找。

### Engine Router（4 文件）

#### M47: try_crack_partition clone 成员 ID
- **文件**: src/storage/vector/crack_ivf/partitioning.rs:22
- **问题**: 分区时 clone 整个成员 ID Vec，分区操作本身已是 O(n) 不会更差，但额外内存分配可避免。
- **修复建议**: 使用 `drain` 或 `split_off` 移动数据。

#### L25: bisect_kmeans 仅用前 20 个向量选初始中心
- **文件**: src/storage/vector/crack_ivf/partitioning.rs:131
- **问题**: K-Means++ 初始化仅采样前 20 个向量，非随机采样。如果数据有序，初始中心不代表整体分布，影响分区质量。
- **修复建议**: 随机采样或使用 reservoir sampling。

### Graph Vector + IVF²（2 文件）

#### M48: semantic_join O(n×m) 暴力搜索
- **文件**: src/storage/vector/graph_vector.rs:387-396
- **问题**: `semantic_join` 对两个图的节点做全配对距离计算，O(n×m) 复杂度。万级节点时退化为亿级操作。
- **修复建议**: 使用 LSH 或 HNSW 索引加速 join。

#### M49: ivf2.rs vectors 使用 HashMap 存储
- **文件**: src/storage/vector/ivf2.rs:73
- **问题**: 向量数据使用 `HashMap<u64, Vec<f32>>` 存储，遍历和距离计算时缓存局部性差（指针追逐）。对于 SIMD 向量化不友好。
- **修复建议**: 使用 `(Vec<u64>, Vec<Vec<f32>>)` 平行数组或 `Vec<(u64, Vec<f32>)>` 连续存储。

#### L26: graph_vector.rs lsh_initialized=false 不触发重建
- **文件**: src/storage/vector/graph_vector.rs:159
- **问题**: `add_node` 设置 `lsh_initialized = false` 但不触发 LSH 哈希表重建。后续搜索使用过时的 LSH 映射，可能遗漏新节点。
- **修复建议**: 添加惰性重建：搜索时检查标志位，必要时重建。

#### L27: ivf2.rs split_threshold 随数据量无限增长
- **文件**: src/storage/vector/ivf2.rs:139
- **问题**: 分裂阈值 = `base_threshold + log2(data_count)`，数据量增长时分区越来越不容易分裂，最终退化为少量大分区。
- **修复建议**: 设置阈值上限，或使用自适应策略（基于分区查询热度）。

### Meta Codec + Persist + RBAC（3 文件）

#### M50: encode_meta_from_json 静默丢弃超大条目
- **文件**: src/storage/vector/meta_codec.rs:19-20
- **问题**: key > 255 字节或 value > 65535 字节的条目被静默跳过，无错误返回。元数据完整性无法保证。
- **修复建议**: 返回错误或记录 warning 日志。

#### M51: decode_meta_to_json 使用 from_utf8_lossy
- **文件**: src/storage/vector/meta_codec.rs:46,56
- **问题**: 与 WAL4 同类。非法 UTF-8 字节被替换为 `�`，元数据被篡改。
- **修复建议**: 使用 `from_utf8` 返回错误。

#### M52: load_store 缺失 PQ 段时静默继续
- **文件**: src/storage/vector/persist.rs:167
- **问题**: PKSV 格式读取时如果 PQ 段缺失，静默跳过。如果文件损坏导致 PQ 段丢失，加载后的索引缺少量化数据，搜索时 panic 或返回错误结果。
- **修复建议**: 如果索引启用了 PQ 但文件无 PQ 段，返回加载错误。

#### L28: rbac.rs get_searchable_vectors 每次分配新 HashSet
- **文件**: src/storage/vector/rbac.rs:177
- **问题**: 每次搜索权限检查都分配新 HashSet 收集可搜索向量 ID。高频查询场景下产生大量短生命周期堆分配。
- **修复建议**: 缓存结果或使用 bitset。

### SQ + VectorStream + Watermark + GPTuner（4 文件）

#### L29: sq.rs encode 使用 assert! 而非返回 Result
- **文件**: src/storage/vector/sq.rs:118
- **问题**: `assert!(input.len() % 4 == 0)` 在维度不匹配时直接 panic，生产环境应返回错误。
- **修复建议**: 改为 `if input.len() % 4 != 0 { return Err(...); }`。

#### M53: vector_stream.rs process 使用 mem::take 临时移除算子
- **文件**: src/storage/vector/vector_stream.rs:134
- **问题**: `std::mem::take` 临时移除处理算子，处理完后放回。如果处理过程中 panic，算子丢失导致流引擎不可用。
- **修复建议**: 使用 `as_mut()` 或 `get_mut()` 就地处理，避免移除。

#### L30: TopK 使用 buffer.first() 作参考向量
- **文件**: src/storage/vector/vector_stream.rs:185
- **问题**: TopK 算子使用 buffer 中第一个向量作为距离参考，但 buffer 顺序取决于上游插入顺序，行为不一致且不可预测。
- **修复建议**: 允许用户显式指定参考向量。

#### M54: watermark verify 依赖内存中的 original_neighbor_pairs
- **文件**: src/storage/vector/watermark.rs:206
- **问题**: 水印验证依赖 `original_neighbor_pairs`（插入时保存的邻居排列），但该数据仅在内存中，进程重启后丢失。持久化水印无法验证。
- **修复建议**: 将 original_neighbor_pairs 持久化到独立文件或元数据段。

#### M55: gptuner recommend() 首次调用触发 RL warmup
- **文件**: src/storage/vector/gptuner.rs:175-194
- **问题**: 首次调用 `recommend()` 时触发 RL warmup（运行多轮模拟搜索），可能增加首次搜索延迟数秒。
- **修复建议**: 异步后台 warmup，首次调用返回规则引擎默认值。

### 其他模块

#### L21: store/core.rs insert() 克隆 vector 3 次
- **文件**: src/storage/vector/store/core.rs:224,244,247
- **问题**: `insert()` 方法中 vector 被 clone 3 次分别传给 PDX、IVF²、SVFusion 引擎。对于 768 维 float32，每次 clone ~3KB，百万级插入时额外 ~9GB 数据复制。
- **修复建议**: 使用 `Arc<Vec<f32>>` 共享，或按引擎需求切分子集引用。

#### L22: store/search.rs recent_query_features.remove(0) O(n)
- **文件**: src/storage/vector/store/search.rs:238
- **问题**: 与 L13/LT2/M38 同类。`Vec::remove(0)` 移动所有后续元素。
- **修复建议**: 使用 `VecDeque`。

#### L24: router_search.rs quake_stats 仅用于 debug 日志
- **文件**: src/storage/vector/engine_router/router_search.rs:33-59
- **问题**: 每次搜索计算 quake_stats（多轮统计聚合），结果仅用于 debug 级别日志。Release 模式下 debug 日志被编译器优化掉，但计算仍执行。
- **修复建议**: 用 `#[cfg(debug_assertions)]` 包裹，或使用 `log_enabled!(Level::Debug)` 短路。

#### L23: store/meta.rs selectivity 语义与 H34/HO1 同类
- **文件**: src/storage/vector/store/meta.rs:39
- **问题**: `estimated_selectivity = 1.0 - sample_passed / sample_total` 与 H34 发现的 selectivity 语义反转相同。HybridOptimizer 使用此值选择策略时，语义反转导致策略选择与预期相反。
- **修复建议**: 统一 selectivity 定义为 `passed / total`（高选择率 = 更多数据通过过滤）。

---

## 二十四、第九轮统计

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 7 | 0 | **7** |
| High | 37 | 8 | **45** |
| Medium | 60 | 14 | **74** |
| Low | 41 | 8 | **49** |
| **总计** | **145** | **30** | **175** |

### 重点新增问题

- **H36**: insert.rs 不必要 vector.clone()（按值传递已 owned）
- **H37**: insert.rs remove() O(cache×layers×neighbors) 缓存清理
- **H38**: merge.rs 逐个 insert O(n×M×log(n)) + 双倍内存
- **H39**: core.rs 四个构造函数 30+ 行重复初始化
- **H40**: search.rs bloom false negative 静默返回空结果
- **H41**: distance.rs SIMD cosine norm 累积 bug（非 8 对齐维度）
- **H42**: router_core.rs train_ivf_pq 双重 clone 向量
- **H43**: router_search.rs 每次 search 获取写锁串行化
- **M38**: core.rs Vec::remove(0) O(n) 延迟记录
- **M39**: features.rs 空 store 合成数据训练压缩器
- **M41**: search.rs QUERY_REGION_QF 全局静态跨实例污染
- **M43**: search_extra.rs accuracy 恒为 0.95（逻辑错误）
- **M46**: router_search.rs GBK 编码损坏
- **M50**: meta_codec.rs 静默丢弃超大元数据条目
- **M54**: watermark.rs verify 依赖内存数据，重启后失效
- **M55**: gptuner.rs 首次 recommend 触发同步 RL warmup

### 覆盖进度更新

| 模块目录 | 已审文件 | 完成度 |
|---------|--------|--------|
| src/executor | 42/52 | **81%** |
| src/protocol | 13/15 | 87% |
| src/storage/gpu | 15/15 | **100%** |
| src/storage/wal | 5/5 | **100%** |
| src/storage/bitcask | 28/50+ | **56%** |
| src/storage/vector/transql | 4/4 | **100%** |
| src/storage/vector/litune | 4/4 | **100%** |
| src/storage/vector/hybrid_optimizer | 4/4 | **100%** |
| src/storage/vector/quake_adaptive | 4/4 | **100%** |
| src/storage/vector/pdx_layout | 3/3 | **100%** |
| src/storage/vector/id_compression | 4/4 | **100%** |
| src/storage/vector/turbo_quant | 4/4 | **100%** |
| src/storage/vector/svfusion | 3/3 | **100%** |
| src/storage/vector/hnsw_ops | 3/3 | **100%** |
| src/storage/vector/semantic_cache | 3/3 | **100%** |
| src/storage/vector/hnsw | 13/13 | **100%** |
| src/storage/vector/ivf_pq | 5/5 | **100%** |
| src/storage/vector/self_learning | 8/8 | **100%** |
| src/storage/vector/store | 7/7 | **100%** |
| src/storage/vector/engine_router | 4/4 | **100%** |
| src/storage/vector/crack_ivf | 4/4 | **100%** |
| src/storage/vector (其他) | ~20/~20 | **100%** |
| src/crypto | 18/25 | 72% |
| src/entity | 6/7 | 86% |
| src/dsqp | 8/10 | 80% |

### 改进后总可测试性评分: **24/100**（持平）
加分: SIMD 距离计算模块化设计合理（+2），向量子系统 100% 覆盖（+2）
扣分: SIMD cosine norm bug 影响正确性（-1），全局静态变量跨实例污染（-1）

---

# 附录 E: 第九轮审查文件清单

## 本轮新增已审查文件（~35 文件）

### Vector — HNSW Search + Core (8/8 = 100%)
- [✓] src/storage/vector/hnsw/search_mips.rs
- [✓] src/storage/vector/hnsw/search_navi.rs
- [✓] src/storage/vector/hnsw/search_shg.rs
- [✓] src/storage/vector/hnsw/insert.rs
- [✓] src/storage/vector/hnsw/merge.rs
- [✓] src/storage/vector/hnsw/optimize.rs
- [✓] src/storage/vector/hnsw/pq.rs
- [✓] src/storage/vector/hnsw/types.rs

### Vector — Store (6/6 = 100%)
- [✓] src/storage/vector/store/core.rs
- [✓] src/storage/vector/store/features.rs
- [✓] src/storage/vector/store/meta.rs
- [✓] src/storage/vector/store/search.rs
- [✓] src/storage/vector/store/search_alt.rs
- [✓] src/storage/vector/store/search_extra.rs

### Vector — Engine Router (4/4 = 100%)
- [✓] src/storage/vector/engine_router/mod.rs
- [✓] src/storage/vector/engine_router/adaptive.rs
- [✓] src/storage/vector/engine_router/router_core.rs
- [✓] src/storage/vector/engine_router/router_search.rs

### Vector — CrackIVF (4/4 = 100%)
- [✓] src/storage/vector/crack_ivf/mod.rs
- [✓] src/storage/vector/crack_ivf/core.rs
- [✓] src/storage/vector/crack_ivf/partitioning.rs
- [✓] src/storage/vector/crack_ivf/search.rs

### Vector — Other Modules (13/13 = 100%)
- [✓] src/storage/vector/distance.rs
- [✓] src/storage/vector/graph_vector.rs
- [✓] src/storage/vector/ivf2.rs
- [✓] src/storage/vector/meta_codec.rs
- [✓] src/storage/vector/persist.rs
- [✓] src/storage/vector/rbac.rs
- [✓] src/storage/vector/sq.rs
- [✓] src/storage/vector/vector_stream.rs
- [✓] src/storage/vector/watermark.rs
- [✓] src/storage/vector/gptuner.rs
- [✓] src/storage/vector/mod.rs
- [✓] src/storage/vector/ensemble_bloom/mod.rs
- [✓] src/storage/vector/graph_gnn_rag/mod.rs

---

> **最后更新**: 2026-06-17 (第9轮完成) | **问题**: 175 | **轮次**: 9 | **覆盖**: ~72%

---

## 二十五、逐文件深度审查（第十轮 — crypto 全模块）

### 大整数模块（4 文件）

#### H44: U256/U512 构造函数使用 assert! 而非返回 Result
- **文件**: src/crypto/big_int/u256.rs:37,80,96; u512.rs:85
- **代码**:
```rust
assert!(bytes.len() <= 32, "U256: input too long");
assert!(input.len() >= 8, "U256::from_u32_slice: need at least 8 u32");
```
- **问题**: `from_bytes_be`、`from_u32_slice`、`to_u32_slice` 使用 `assert!` 验证输入长度，非法输入直接 panic。生产环境应返回 `PksResult<Self>`。
- **修复建议**: 改为 `if bytes.len() > 32 { return Err(...); }`。

#### H45: EC scalar_mul 非常量时间执行
- **文件**: src/crypto/ec.rs:134-147
- **代码**:
```rust
while !exp.is_zero() {
    if exp.is_odd() {
        result = self.add(&result, &base);
    }
    base = self.double(&base);
    exp = exp.shr1();
}
```
- **问题**: 标准 double-and-add 算法根据指数位值有条件地执行加法，执行时间与标量值相关，存在时序侧信道攻击风险。SM2/SM9 用于数字签名，标量泄漏可恢复私钥。
- **修复建议**: 使用 Montgomery ladder 或窗口法（always perform both add and double，conditional swap）。

#### H46: hex_to_bytes 对奇数长度字符串 panic
- **文件**: src/crypto/ec.rs:215-223
- **代码**:
```rust
fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .filter_map(|i| {
            let byte_str = &hex[i..i + 2.min(hex.len() - i)];
            // ...
```
- **问题**: 当 hex 字符串长度为奇数时，最后一个迭代 `i + 2 > hex.len()`，`2.min(hex.len() - i)` = 1，只取 1 个字符。`u8::from_str_radix` 对单字符成功但语义错误（"0" 被解析为 0x0 而非 0x00）。
- **影响**: 当前所有调用使用固定偶数长度字符串，暂无实际 bug。
- **修复建议**: 添加 `assert!(hex.len() % 2 == 0)` 或返回 Result。

#### L31: U256::pow_mod 总是迭代 256 位
- **文件**: src/crypto/big_int/u256.rs:246-258
- **问题**: 无论指数实际位数，总是循环 256 次。对于小指数（如 2、3），浪费约 250 次无用的平方运算。
- **修复建议**: 先计算指数有效位数 `exp.bit_len()`，只循环到最高位。

#### L32: U512::sub 假设 self >= other 但无检查
- **文件**: src/crypto/big_int/u512.rs:65-81
- **问题**: 注释说明 "假设 self >= other"，但如果假设不满足，结果静默回绕。`mod_reduce` 中的减法依赖此假设但无 debug_assert。
- **修复建议**: 添加 `debug_assert!(self.compare(other) >= std::cmp::Ordering::Equal)`。

### 有限域模块（5 文件）

#### M56: Fp 每个实例存储模数 p（32 字节冗余）
- **文件**: src/crypto/field/fp.rs:14-17
- **代码**:
```rust
pub struct Fp {
    pub v: U256,
    pub p: U256,  // 每个元素都存储模数
}
```
- **问题**: Fp 元素每个 64 字节（v + p），但 p 在同一批运算中恒定。百万级 Fp 元素时，p 字段浪费 ~32MB 内存。
- **修复建议**: 使用泛型参数 `Fp<const P: U256>` 或 trait-based 模数传递。

#### M57: Fp::inv / U256::inv_mod 使用费马小定理 O(256) 次乘法
- **文件**: src/crypto/field/fp.rs:73-78; big_int/u256.rs:241-243
- **问题**: 求逆使用 `a^(p-2) mod p`，需要 256 次 mul_mod。扩展欧几里得算法只需 O(log p) ≈ 256 次加减法（远快于乘法）。
- **修复建议**: 实现扩展欧几里得求逆，性能提升约 10-20 倍。

#### M58: Fp6::sqr 使用通用乘法实现
- **文件**: src/crypto/field/fp6.rs:90-107
- **问题**: 平方运算复用通用乘法逻辑。Fp6 平方可通过减少乘法次数优化（6 次 mul → 3 次 sqr + 3 次 mul），约节省 30% 运算。
- **修复建议**: 实现专用平方公式。

#### M59: Fp6::inv 存在未使用变量
- **文件**: src/crypto/field/fp6.rs:112-113
- **代码**:
```rust
let _zero = Fp2::zero(p);
let _one = Fp2::one(p);
```
- **问题**: `_zero` 和 `_one` 声明后从未使用，占用栈空间且增加编译时间。
- **修复建议**: 删除未使用变量。

#### M60: Fp12::sqr 注释声称 "Chung-Hasan SQR3" 但实现为基本算法
- **文件**: src/crypto/field/fp12.rs:95-110
- **问题**: 注释说 "Chung-Hasan SQR3 算法"，但实现是 `(a² + b²·v, 2ab)`，即基本 Fp12 平方。Chung-Hasan SQR3 使用 3 次 Fp6 平方而非 1 次 Fp6 平方 + 1 次 Fp6 乘法，可节省 ~25% 运算。
- **修复建议**: 实现真正的 SQR3 算法或修正注释。

### SM4 模块（1 文件）

#### H47: SM4 decrypt_block 每次调用分配新 [u32; 32] 数组
- **文件**: src/crypto/sm4.rs:117-123
- **代码**:
```rust
pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
    let mut rk_rev = [0u32; 32]; // 每次解密都重新反转轮密钥
    for (i, r) in rk_rev.iter_mut().enumerate() {
        *r = self.rk[31 - i];
    }
    self.crypt(block, &rk_rev)
}
```
- **问题**: 解密时每次调用都反转 32 个轮密钥。批量解密场景（如 CBC 解密整个文件）浪费大量 CPU。
- **修复建议**: 在构造函数中同时生成 `rk_rev`，存储在 Sm4Cipher 字段中。

#### M61: pkcs7_unpad 在 truncate 后 clone 整个 Vec
- **文件**: src/crypto/sm4.rs:296-297
- **代码**:
```rust
data.truncate(data.len() - pad_len);
Some(data.clone())  // clone 已 truncate 的 Vec
```
- **问题**: `data` 已经被 truncate 到正确长度，直接返回即可。`clone()` 创建不必要的堆副本。
- **修复建议**: 改为 `Some(std::mem::take(data))` 或调整签名返回 `&[u8]`。

#### M62: ghash_mul 逐位循环，无查表优化
- **文件**: src/crypto/sm4.rs:311-337
- **问题**: GF(2^128) 乘法逐位处理 128 次，每次做条件异或和移位。标准优化使用 4-bit 或 8-bit 查表，性能提升 4-16 倍。
- **修复建议**: 实现 Shoup's 查表乘法或 CLMUL 指令（如果目标平台支持）。

#### L33: SM4 encrypt_with_random_nonce 不含 AAD
- **文件**: src/crypto/sm4.rs:225-253
- **问题**: GCM 认证标签计算中 GHASH 仅处理密文，不含 AAD（附加认证数据）。函数名暗示完整 GCM，但缺少 AAD 支持。
- **影响**: 当前用例（纯加密）可接受，但扩展到认证加密时需添加 AAD 参数。

### SM3 模块（3 文件）

#### M63: SM3 pad 总是返回 2 个块
- **文件**: src/crypto/sm3/core.rs:138-161
- **问题**: `pad()` 返回 `[[u8; 64]; 2]`，即使尾部 < 56 字节只需 1 个块。多分配 64 字节且调用方需判断是否使用第二块。
- **修复建议**: 返回 `(usize, [[u8; 64]; 2])` 表示实际块数，或返回 Vec。

#### L34: SM3 gpu_batch_hash pad_message 潜在溢出
- **文件**: src/crypto/sm3/hash.rs:182
- **代码**:
```rust
let mut padded = Vec::with_capacity((msg_len + padding_len + 8) as usize);
```
- **问题**: 对于接近 `usize::MAX` 的消息长度，加法可能溢出。虽然实际场景不可能有如此大的单条消息。
- **影响**: 极低风险。

### SM2 模块（4 文件）

#### H48: SM2 sign/encrypt 无限重试循环
- **文件**: src/crypto/sm2/sign.rs:41-76; encrypt.rs:18-59
- **问题**: 签名和加密的随机数生成循环无最大迭代限制。如果 CSPRNG 持续产生 k=0 或 k≥n（理论上概率 ~2^-256），循环永不终止。更现实的风险是 CSPRNG 故障时的无限循环。
- **修复建议**: 添加最大重试次数（如 100），超限返回错误。

#### H49: SM9 全部操作因 sm9_pairing_available 返回 false 而被阻断
- **文件**: src/crypto/sm9/pairing.rs:77-79
- **代码**:
```rust
pub fn sm9_pairing_available() -> bool {
    false  // 硬编码返回 false
}
```
- **问题**: 所有 SM9 签名、验签、密钥封装、解封操作在入口处检查此函数，返回 false 时直接返回错误。SM9 模块完全不可用。
- **修复建议**: 实现 G2/Fp2 点模型（twist map）后启用，或添加 feature flag 控制。

#### H50: SM2/SM9 KDF 函数重复实现
- **文件**: src/crypto/sm2/encrypt.rs:111-124; src/crypto/sm9/key.rs:113-126
- **问题**: 两个文件中的 `kdf()` 函数实现完全相同（基于 SM3 的密钥派生函数），违反 DRY 原则。修改一处需同步另一处。
- **修复建议**: 提取到 `crypto/kdf.rs` 共享模块。

#### H51: SM2 from_private_key 不验证私钥范围
- **文件**: src/crypto/sm2/key.rs:40-48
- **问题**: `from_private_key` 直接从字节构造密钥对，不验证私钥 d ∈ [1, n-1]。如果传入 d=0 或 d≥n，后续签名/加密行为未定义。
- **修复建议**: 添加范围检查 `if d.is_zero() || !d.lt(&curve.n) { return Err(...); }`。

#### L35: SM2 DEFAULT_ID 硬编码
- **文件**: src/crypto/sm2/key.rs:66
- **代码**:
```rust
pub const DEFAULT_ID: &[u8] = b"1234567890ABCDEF";
```
- **问题**: SM2 标准默认 ID 应为 `"1234567812345678"`（128 bit），这里使用 16 字节 ASCII 字符串，与标准不一致。
- **修复建议**: 确认标准默认值并修正。

#### L36: SM2 sm2_decrypt 返回 Option 而非 PksResult
- **文件**: src/crypto/sm2/encrypt.rs:63
- **问题**: 解密失败返回 `None`，丢失错误原因（格式错误 vs C3 验证失败）。调用方无法区分错误类型。
- **修复建议**: 返回 `PksResult<Vec<u8>>`，使用不同错误变体。

#### L37: SM2 verify 每次重新计算 ZA
- **文件**: src/crypto/sm2/sign.rs:85-133
- **问题**: 批量验签同一 ID 的多条消息时，每次都重新计算 `compute_za`（包含 SM3 哈希）。对于 1000 条消息的批量验证，额外 ~999 次无用的 ZA 计算。
- **修复建议**: 提供 `verify_with_za` 接口，允许预计算 ZA。

### SM9 模块（5 文件）

#### H52: SM9 fp12_to_bytes 仅取最低层 Fp 值
- **文件**: src/crypto/sm9/key.rs:129-131
- **代码**:
```rust
pub(crate) fn fp12_to_bytes(f: &Fp12) -> Vec<u8> {
    f.a.a.a.v.to_bytes_be().to_vec()  // 只取 32 字节
}
```
- **问题**: Fp12 包含 12 个 Fp 元素（共 384 字节），但序列化时只取最底层的 1 个 Fp 值（32 字节）。签名验签中 `w = g^r` 的大部分信息丢失，安全性降低。
- **修复建议**: 序列化所有 12 个 Fp 分量（384 字节），或使用压缩表示。

#### H53: SM9 sign/wrap 无限重试循环
- **文件**: src/crypto/sm9/sign.rs:41-71; wrap.rs:37-63
- **问题**: 与 H48 同类。SM9 签名和密钥封装的随机数生成循环无最大迭代限制。
- **修复建议**: 添加最大重试次数。

#### M64: SM9 hash_to_scalar 使用不必要的 512 位乘法
- **文件**: src/crypto/sm9/key.rs:109
- **代码**:
```rust
h.mul_wide(&U256::ONE).mod_reduce(n)
```
- **问题**: `h * 1` 再 `mod_reduce` 等价于 `h mod n`。`mul_wide` 做 256×256→512 位乘法，然后 512 位模约简。直接用 `U512::from_u256(U256::ZERO, h).mod_reduce(n)` 即可。
- **修复建议**: 避免乘法，直接构造 U512 后模约简。

#### M65: SM9 bits_of 每次 Miller Loop 分配 Vec
- **文件**: src/crypto/sm9/pairing.rs:193-209
- **问题**: Miller Loop 调用 `bits_of(n)` 将 U256 展开为 `Vec<bool>`（最多 256 个元素）。每次配对计算都分配+释放堆内存。
- **修复建议**: 使用位迭代器直接遍历，避免 Vec 分配。

#### M66: SM9 sm9_unwrap 返回 Option 与 sm9_wrap 返回 PksResult 不一致
- **文件**: src/crypto/sm9/wrap.rs:72-95 vs 21-63
- **问题**: `sm9_wrap` 返回 `PksResult<(Vec<u8>, Vec<u8>)>`，但 `sm9_unwrap` 返回 `Option<Vec<u8>>`。错误信息不一致。
- **修复建议**: 统一为 `PksResult`。

#### M67: SM9 final_exponentiation 减法/加法 borrow/carry 逻辑复杂
- **文件**: src/crypto/sm9/pairing.rs:121-142
- **问题**: 计算 `p^4 - p^2 + 1` 时使用了条件 borrow/carry 检测（lines 121-142），逻辑复杂且容易出错。`p4_lo.compare(&p2)` 判断是否需要 borrow，但 `p4_lo.sub(&p2)` 在需要 borrow 时静默回绕。
- **修复建议**: 使用 1024 位整数类型统一处理，或简化为 `(p4_hi, p4_lo).sub(p2).add(1)`。

### RNG 模块（1 文件）

#### L38: BCryptGenRandom 不检查具体错误码
- **文件**: src/crypto/rng.rs:32-34
- **问题**: 仅检查 `status == 0`（成功），不区分不同失败原因（如参数错误、权限不足）。
- **影响**: 低风险，错误信息已通过返回值传递。

### EC 模块（1 文件）

#### L39: EC add 中 p1.y == zero 检查冗余
- **文件**: src/crypto/ec.rs:89
- **代码**:
```rust
if p1.y == zero || p2.y == zero || p1.y.v.add_mod(&p2.y.v, &self.p) == U256::ZERO {
```
- **问题**: `p1.y == zero` 已被 `p1.y.v.add_mod(&p2.y.v, ...).is_zero()` 涵盖（当 p2.y 也为零时）。但 p1.y=0 且 p2.y≠0 时，点加法的 λ 分母为零（dx 可能非零），需要特殊处理。
- **分析**: 实际上当 p1.y=0 且 p1.x=p2.x 时，该点是 2-torsion 点，`p1.y.v.add_mod(&p2.y.v, ...)` = p2.y ≠ 0，会进入倍点分支。这是正确的。冗余检查无害但增加分支。
- **修复建议**: 简化为 `if p1.y.v.add_mod(&p2.y.v, &self.p).is_zero()`。

---

## 二十六、第十轮统计

| 严重程度 | 原数量 | 本轮新增 | **累计** |
|---------|-------|----------|----------|
| Critical | 7 | 0 | **7** |
| High | 45 | 10 | **55** |
| Medium | 74 | 12 | **86** |
| Low | 49 | 8 | **57** |
| **总计** | **175** | **30** | **205** |

### 重点新增问题

- **H44**: U256/U512 构造函数使用 assert! 而非 Result
- **H45**: EC scalar_mul 非常量时间（时序侧信道攻击风险）
- **H48**: SM2 sign/encrypt 无限重试循环
- **H49**: SM9 pairing_available 硬编码 false，SM9 模块完全不可用
- **H50**: SM2/SM9 KDF 函数重复实现
- **H51**: SM2 from_private_key 不验证私钥范围
- **H52**: SM9 fp12_to_bytes 仅取 32/384 字节，安全性降低
- **M56**: Fp 每实例存储模数 p，32MB/百万元素
- **M57**: 求逆使用费马 O(256) 次乘法 vs 欧几里得 O(log p)
- **M62**: ghash_mul 逐位循环，无查表优化

### 覆盖进度更新

| 模块目录 | 已审文件 | 完成度 |
|---------|--------|--------|
| src/executor | 42/52 | **81%** |
| src/protocol | 13/15 | 87% |
| src/storage/gpu | 15/15 | **100%** |
| src/storage/wal | 5/5 | **100%** |
| src/storage/bitcask | 28/50+ | **56%** |
| src/storage/vector | ~60/~60 | **100%** |
| src/crypto/big_int | 4/4 | **100%** |
| src/crypto/field | 5/5 | **100%** |
| src/crypto/ec | 1/1 | **100%** |
| src/crypto/rng | 1/1 | **100%** |
| src/crypto/sm2 | 4/4 | **100%** |
| src/crypto/sm3 | 3/3 | **100%** |
| src/crypto/sm4 | 1/1 | **100%** |
| src/crypto/sm9 | 5/5 | **100%** |
| src/crypto | **24/24** | **100%** |
| src/entity | 6/7 | 86% |
| src/dsqp | 8/10 | 80% |

### 改进后总可测试性评分: **28/100**（+4）
加分: crypto 模块全自研零依赖（+3），SM3/SM4 测试覆盖完整（+2），SM9 配对实现完整架构（+1）
扣分: 时序侧信道风险（-1），SM9 模块不可用（-1），assert! panic（-1）

---

# 附录 F: 第十轮审查文件清单

## 本轮新增已审查文件（~24 文件）

### Crypto — Big Int (4/4 = 100%)
- [✓] src/crypto/big_int/mod.rs
- [✓] src/crypto/big_int/u256.rs
- [✓] src/crypto/big_int/u512.rs
- [✓] src/crypto/big_int/u512_div.rs

### Crypto — Finite Field (5/5 = 100%)
- [✓] src/crypto/field/mod.rs
- [✓] src/crypto/field/fp.rs
- [✓] src/crypto/field/fp4.rs
- [✓] src/crypto/field/fp6.rs
- [✓] src/crypto/field/fp12.rs

### Crypto — EC + RNG (2/2 = 100%)
- [✓] src/crypto/ec.rs
- [✓] src/crypto/rng.rs

### Crypto — SM2 (4/4 = 100%)
- [✓] src/crypto/sm2/mod.rs
- [✓] src/crypto/sm2/key.rs
- [✓] src/crypto/sm2/sign.rs
- [✓] src/crypto/sm2/encrypt.rs

### Crypto — SM3 (3/3 = 100%)
- [✓] src/crypto/sm3/mod.rs
- [✓] src/crypto/sm3/core.rs
- [✓] src/crypto/sm3/hash.rs

### Crypto — SM4 (1/1 = 100%)
- [✓] src/crypto/sm4.rs

### Crypto — SM9 (5/5 = 100%)
- [✓] src/crypto/sm9/mod.rs
- [✓] src/crypto/sm9/key.rs
- [✓] src/crypto/sm9/pairing.rs
- [✓] src/crypto/sm9/sign.rs
- [✓] src/crypto/sm9/wrap.rs

### Crypto — Root (1/1 = 100%)
- [✓] src/crypto/mod.rs

---

> **最后更新**: 2026-06-17 (第11轮完成) | **问题**: 230 | **轮次**: 11 | **覆盖**: ~88%
> **续篇**: 第12轮起的新发现记录在 [CODE_REVIEW_FINDINGS_PART2.md](./CODE_REVIEW_FINDINGS_PART2.md)

---

# 附录 G: 第十一轮审查 — 存储辅助模块

## 本轮新增已审查文件（~55 文件）

### DiskANN — 磁盘向量索引 (8/8 = 100%)
- [✓] src/storage/diskann/mod.rs
- [✓] src/storage/diskann/index.rs
- [✓] src/storage/diskann/helpers.rs
- [✓] src/storage/diskann/vamana/mod.rs
- [✓] src/storage/diskann/vamana/config.rs
- [✓] src/storage/diskann/vamana/graph.rs
- [✓] src/storage/diskann/pq/mod.rs
- [✓] src/storage/diskann/pq/config.rs
- [✓] src/storage/diskann/pq/codec.rs
- [✓] src/storage/diskann/pq/kmeans.rs

### Tiered Store — 分层存储 (7/7 = 100%)
- [✓] src/storage/tiered_store/mod.rs
- [✓] src/storage/tiered_store/config.rs
- [✓] src/storage/tiered_store/warm_block.rs
- [✓] src/storage/tiered_store/store/mod.rs
- [✓] src/storage/tiered_store/store/core.rs
- [✓] src/storage/tiered_store/store/tier_ops.rs
- [✓] src/storage/tiered_store/store/stats.rs

### BM25 — 全文检索 (9/9 = 100%)
- [✓] src/storage/bm25/mod.rs
- [✓] src/storage/bm25/predictor.rs
- [✓] src/storage/bm25/rrf.rs
- [✓] src/storage/bm25/hybrid.rs
- [✓] src/storage/bm25/bench.rs
- [✓] src/storage/bm25/index/mod.rs
- [✓] src/storage/bm25/index/types.rs
- [✓] src/storage/bm25/index/index_ops.rs
- [✓] src/storage/bm25/index/search.rs

### Filter Optimizer — 过滤优化器 (6/6 = 100%)
- [✓] src/storage/filter_optimizer/mod.rs
- [✓] src/storage/filter_optimizer/context.rs
- [✓] src/storage/filter_optimizer/conditions.rs
- [✓] src/storage/filter_optimizer/optimizer.rs
- [✓] src/storage/filter_optimizer/scalar.rs
- [✓] src/storage/filter_optimizer/stats.rs

### CAMAL Tuner — 自适应调优器 (4/4 = 100%)
- [✓] src/storage/camal_tuner/mod.rs
- [✓] src/storage/camal_tuner/params.rs
- [✓] src/storage/camal_tuner/cost_model.rs
- [✓] src/storage/camal_tuner/tuner.rs

### Storage 根目录独立文件 (22/22 = 100%)
- [✓] src/storage/aeris_filter.rs
- [✓] src/storage/bloom.rs
- [✓] src/storage/ttl.rs
- [✓] src/storage/learned_index.rs
- [✓] src/storage/crdt.rs
- [✓] src/storage/observer.rs
- [✓] src/storage/observe.rs
- [✓] src/storage/materialized_view.rs
- [✓] src/storage/value_compress.rs
- [✓] src/storage/text_dedup.rs
- [✓] src/storage/quotient_filter.rs
- [✓] src/storage/sandbox.rs
- [✓] src/storage/pipeline_condition.rs
- [✓] src/storage/pipeline.rs
- [✓] src/storage/pax_parallel.rs
- [✓] src/storage/pax_double_buffer.rs
- [✓] src/storage/column_chunk_secure.rs
- [✓] src/storage/agent_memory.rs
- [✓] src/storage/adaptive_cache.rs
- [✓] src/storage/hnsw_persist.rs
- [✓] src/storage/auto_embed_remote.rs
- [✓] src/storage/mod.rs

---

## 二十七、DiskANN 磁盘向量索引审查（10 文件）

### H53: VamanaGraph build 时 clone 全部向量，双倍内存峰值
- **文件**: src/storage/diskann/vamana/graph.rs:44
- **代码**: `let all_vectors: Vec<(u64, Vec<f32>)> = vectors.to_vec();`
- **问题**: build() 将所有向量 clone 一份到本地变量。对于 100 万 × 128 维向量，这额外消耗 ~500MB 内存。Vamana 图构建是离线操作，但嵌入式场景内存紧张。
- **修复建议**: 使用引用 `&[(u64, Vec<f32>)]` 避免 clone，或使用 `Rc<Vec<f32>>` 共享所有权。

### H54: random_init_neighbors 用 Vec::contains 去重，O(degree) 每次
- **文件**: src/storage/diskann/vamana/graph.rs:71
- **代码**: `if !neighbors.contains(&neighbor_id)`
- **问题**: 对每个候选邻居做 O(degree) 线性搜索去重。degree=64 时每次插入需 64 次比较。构建 M=16 的图时影响显著。
- **修复建议**: 使用 `HashSet<u32>` 做去重，构建完成后转为 `Vec<u32>`。

### H55: optimize_neighbors 仅 2 轮迭代，可能不收敛
- **文件**: src/storage/diskann/vamana/graph.rs:82
- **代码**: `for _ in 0..2`
- **问题**: Vamana 论文推荐 1-2 轮，但对高维数据（>100 维）或聚集分布的数据，2 轮可能不足以收敛到局部最优邻居集。影响图质量和搜索召回率。
- **修复建议**: 使迭代次数可配置（通过 VamanaConfig），默认 2 轮，高维场景可调高。

### H56: PQ encode 只用 L2 距离，与 metric_code 不一致
- **文件**: src/storage/diskann/pq/codec.rs:41-44
- **代码**: `let dist: f32 = sub_vec.iter().zip(centroid.iter()).map(|(a, b)| (a - b) * (a - b)).sum();`
- **问题**: encode() 始终用 L2 距离查找最近质心，不区分 metric_code。但 asymmetric_distance() 会根据 metric_code 分派 L2/IP。当用户选择 IP 度量时，PQ 编码用 L2 距离量化，解码用 IP 距离估算，数学上不一致，会导致搜索质量下降。
- **修复建议**: encode() 应根据 self.config.metric_code 选择对应距离函数（L2/IP/Cosine）。

### H57: K-Means 初始质心取前 k 个数据点，k>n 时重复
- **文件**: src/storage/diskann/pq/kmeans.rs:11
- **代码**: `let mut centroids: Vec<Vec<f32>> = (0..k).map(|i| data[i % n].to_vec()).collect();`
- **问题**: 当 k > n 时（如 256 个质心但只有 50 个训练向量），初始质心包含大量重复点。虽然后续迭代会移动质心，但初始质量差会导致收敛慢或陷入局部最优。
- **修复建议**: k > n 时添加随机扰动：`data[i % n] + small_random_noise`。

---

## 二十八、Tiered Store 分层存储审查（7 文件）

### H58: promote_block 双重 clone keys/deleted
- **文件**: src/storage/tiered_store/store/tier_ops.rs:70-71
- **代码**:
```rust
let keys = warm.keys.clone();
let deleted = warm.deleted.clone();
```
- **问题**: 晋升操作先 clone keys 和 deleted，然后 warm 被消费（decompress）。实际上 warm 的 keys/deleted 可以直接 move 出来，不需要 clone。
- **修复建议**: 先 `let keys = std::mem::take(&mut warm.keys);` 再 decompress，避免一次 clone。

### H59: remove_block 用 Vec::retain 清理 cold_blocks，O(n)
- **文件**: src/storage/tiered_store/store/stats.rs:48
- **代码**: `self.cold_blocks.retain(|&x| x != block_idx);`
- **问题**: cold_blocks 是 Vec<usize>，retain 需要遍历全部元素。如果 cold 层有大量块（如 10000+），每次删除都是 O(n)。
- **修复建议**: 使用 `HashSet<usize>` 替代 `Vec<usize>`，O(1) 删除。

---

## 二十九、BM25 全文检索引擎审查（9 文件）

### H60: 全局 QUERY_PREDICTOR 锁竞争瓶颈
- **文件**: src/storage/bm25/index/search.rs:11
- **代码**: `static QUERY_PREDICTOR: once_cell::sync::Lazy<Mutex<QueryPredictor>>`
- **问题**: 每次 BM25 查询都要获取全局 Mutex 锁记录 term。在高并发场景（如 100+ QPS），锁竞争会成为瓶颈。且 search() 签名是 `&self`（设计为可并发读），但内部有 Mutex 写操作。
- **修复建议**: 使用 `RwLock` 替代 `Mutex`，或使用无锁方案（如 crossbeam SkipMap）记录 term 频率。

### H61: auto_tune 的 k1 只增不减，单调递增
- **文件**: src/storage/bm25/index/search.rs:203
- **代码**: `self.data.params.k1 = (self.data.params.k1 * 1.05).min(2.0);`
- **问题**: 当查询历史超过 100 条时，k1 每次调用 auto_tune 都乘以 1.05（单调递增），最终稳定在 2.0。没有对应的"降低 k1"逻辑。如果初始 k1 已经偏高，这个自适应无意义。
- **修复建议**: 根据实际查询性能（如平均响应时间）决定 k1 增减方向，而非仅看历史长度。

---

## 三十、Filter Optimizer 过滤优化器审查（6 文件）

### H62: select_strategy 只检查第一个 block 的索引
- **文件**: src/storage/filter_optimizer/stats.rs:88-98
- **代码**: `ctx.block_metas.first().and_then(|m| m.bloom.as_ref())...`
- **问题**: 判断是否存在 Bloom/ZoneMap 索引时只检查第一个块。如果第一个块没有索引但其他块有，会错误地选择 FullScan 策略，浪费已有的索引优化。
- **修复建议**: 使用 `ctx.block_metas.iter().any(|m| m.bloom.is_some())` 检查任意块。

### H63: numeric_range 对 Gt/Gte 只支持 i64，浮点精度丢失
- **文件**: src/storage/filter_optimizer/conditions.rs:72-75
- **代码**: `FilterCondition::Gt { value, .. } => value.as_i64().map(|v| (v + 1, i64::MAX)),`
- **问题**: 当 value 是 Float64（如 3.14）时，`as_i64()` 返回 None，导致整个条件失效。Gt/Gte/Lt/Lte 的 numeric_range 都有此问题。只有 Between 有 f64 回退。
- **修复建议**: Gt/Gte/Lt/Lte 也应先尝试 `as_f64()` 回退，或统一转换为 i64（乘以精度因子）。

---

## 三十一、CAMAL Tuner 自适应调优器审查（4 文件）

### H64: get_latest_camal_params 返回不确定结果
- **文件**: src/storage/camal_tuner/mod.rs:58
- **代码**: `cache.values().last().cloned()`
- **问题**: `HashMap::values()` 的迭代顺序是不确定的（取决于哈希种子和插入顺序）。`last()` 返回的是迭代器最后一次 yield 的值，而非"最新写入"的值。不同进程或重启后可能返回不同结果。
- **修复建议**: 使用 `BTreeMap` 或维护一个 `latest_key: String` 字段跟踪最后写入的表名。

---

## 三十二、存储根目录独立文件审查（22 文件）

### H65: CRDT OrSet tombstones 无限增长
- **文件**: src/storage/crdt.rs:167
- **代码**: `pub tombstones: Vec<String>,`
- **问题**: OR-Set 的 tombstones（墓碑）只增不减。每次 remove 操作都向 tombstones 添加 tag，merge 时也合并墓碑。长时间运行后 tombstones 可能耗尽内存。
- **修复建议**: 添加 tombstone 过期机制（如基于 LSN 或时间戳裁剪），或使用 LRU 限制 tombstones 最大数量。

### H66: CRDT merge_data 递归无深度限制
- **文件**: src/storage/crdt.rs:243
- **代码**: `pub fn merge_data(local: &mut Value, remote: &Value, replica_id: &str) -> Value`
- **问题**: 对嵌套 JSON 对象递归调用 merge_data，无深度限制。恶意或畸形的嵌套 JSON（如 1000 层深）会导致栈溢出。
- **修复建议**: 添加 `max_depth` 参数，超过阈值返回错误或直接用 remote 覆盖。

### H67: TTL cleanup_worker 线程无法优雅关闭
- **文件**: src/storage/ttl.rs:106-111
- **代码**: `std::thread::spawn(|| loop { std::thread::sleep(Duration::from_secs(60)); cleanup_expired(); });`
- **问题**: Once 创建的清理线程是无限循环，没有退出条件。进程退出时线程可能被强杀。在测试场景中，每个测试进程都会创建一个新线程（Once 是进程级的），不会累积。
- **修复建议**: 使用 `AtomicBool` 作为停止信号，或使用 `std::thread::park` 在空闲时阻塞。

### H68: materialized_view 内部使用 serde_json::Value 违反二进制优先
- **文件**: src/storage/materialized_view.rs:59
- **代码**: `Rows(Vec<HashMap<String, Value>>)`
- **问题**: 物化视图的内部数据存储使用 `serde_json::Value`，违反项目铁律一（二进制优先）。每行数据都是 JSON Value，内存开销比 CompactValue 大 3-5 倍。
- **修复建议**: 内部存储使用 `CompactValue` 或 `Vec<u8>` 二进制格式，仅在 DSQP 接口边界转为 JSON。

### H69: pipeline_condition eval_legacy 缺少边界检查
- **文件**: src/storage/pipeline_condition.rs:182
- **代码**: `let rest = condition[end + 1..].trim();`
- **问题**: 当 `}` 是最后一个字符时，`end + 1` 可能越界（虽然 Rust 的 slice 会 panic 而非 UB）。应先检查 `end + 1 < condition.len()`。
- **修复建议**: 添加边界检查：`if end + 1 >= condition.len() { return false; }`。

### H70: sandbox QPS 窗口边界不准确
- **文件**: src/storage/sandbox.rs:126-129
- **代码**: `if elapsed >= 1 { state.window_start = Instant::now(); state.window_count = 0; }`
- **问题**: QPS 窗口以秒为单位重置。在 1.99 秒时重置后，0.01 秒后的请求会开始新窗口。这意味着在 2 秒内可能通过 2 × max_qps 个请求（重置前最后 0.01 秒 + 重置后第一个完整秒）。
- **修复建议**: 使用滑动窗口（如每 100ms 一个桶）或令牌桶算法替代秒级重置。

### H71: TextDedup densify 填充伪值可能影响准确性
- **文件**: src/storage/text_dedup.rs:120
- **代码**: `self.bins[i] = seed_val.wrapping_add(fnv1a_hash(&i.to_le_bytes()));`
- **问题**: densify 用 seed + hash(i) 填充空 bin。这些伪值在两个 sketch 比较时如果碰巧相等，会产生假阳性。Li et al. 2012 的 densification 有更严格的理论保证。
- **修复建议**: 使用标准 densification 算法（取非空邻居 bin 的最小值），而非自定义伪值生成。

### H72: adaptive_cache heat_score 频率项权重溢出
- **文件**: src/storage/adaptive_cache.rs:104
- **代码**: `pattern.heat_score = hit_ratio * 0.7 + frequency * 100.0 * 0.3;`
- **问题**: frequency = pattern_total / total_queries。当 total_queries 很小（如 10）且 pattern_total=10 时，frequency=1.0，heat_score = 0.7×1.0 + 1.0×100×0.3 = 30.7。远超 [0,1] 范围。后续 `avg_heat > 0.5` 的判断会被这个异常值影响。
- **修复建议**: 将 frequency 映射到 [0,1] 范围，如 `frequency.min(1.0)` 或使用对数缩放。

---

## 第十一轮模块覆盖率更新

| 模块 | 已审/总文件 | 覆盖率 |
|------|------------|--------|
| src/executor | 42/52 | 81% |
| src/protocol | 13/15 | 87% |
| src/storage/gpu | 15/15 | 100% |
| src/storage/wal | 5/5 | 100% |
| src/storage/bitcask | 28/50+ | 56% |
| src/storage/vector | ~60/~60 | 100% |
| src/storage/diskann | 10/10 | **100%** |
| src/storage/tiered_store | 7/7 | **100%** |
| src/storage/bm25 | 9/9 | **100%** |
| src/storage/filter_optimizer | 6/6 | **100%** |
| src/storage/camal_tuner | 4/4 | **100%** |
| src/storage (根目录) | 22/22 | **100%** |
| src/crypto | 24/24 | 100% |
| src/entity | 6/7 | 86% |
| src/dsqp | 8/10 | 80% |

### 第十一轮总可测试性评分: **30/100**（+2）
加分: 存储辅助模块全覆盖（+2），FilterOptimizer 四级瀑布架构设计良好（+1）
扣分: BM25 全局锁瓶颈（-1），CRDT tombstones 无限增长（-1），encode/metric 不一致（-1）
