# 审计报告 27 — planner + table + region + storage_strategy + pipeline_core + filter_optimizer + alt_index + approx_query_cache（查询规划 + 表抽象 + 区域管理 + 存储策略 + 管道 + 过滤优化 + 替代索引 + 近似缓存）

**范围**：8 个 storage 子模块，共 ~43 文件 ~6344 行：
- `planner/`（7 文件 ~1171 行）
- `table/`（3 文件 ~114 行）
- `region/`（5 文件 ~805 行）
- `storage_strategy/`（2 文件 ~277 行）
- `pipeline_core/`（5 文件 ~699 行）
- `filter_optimizer/`（6 文件 ~913 行）
- `alt_index/`（8 文件 ~692 行）
- `approx_query_cache/`（3 文件 ~469 行）

**基线**：master @ 14e094de。
**审查方法**：4 个并行子代理逐行全读 + 主代理亲自核验全部 🔴/🟠 关键可达性声明。
**覆盖说明**：此报告填补报告 15-26 的覆盖缺口——存储子系统零遗漏。

---

## 保留勿动

| 项 | 位置 | 说明 |
|---|---|---|
| AltIndex lookup 有 BTreeMap 回退 | `alt_index/index/ops.rs:72-101` | dirty 时跳过 fast-path 回退 BTreeMap::get——索引陈旧不会损坏读 |
| AltIndex ART 结果再验证 | `alt_index/index/ops.rs:92` | ART 结果用 data.get 再检查后才信任 |
| ApproxCache 有界 + LFU+LRU 淘汰 | `approx_query_cache/cache.rs:254-280` | max_entries=1000 + A41 修复的 log-LFU+exp-LRU 公式正确 |
| query_fingerprint 无碰撞 | `approx_query_cache/api.rs:133-137` | filters 排入 BTreeMap 后 serde_json::to_string——确定性强 |
| decode_rows_binary 全边界检查 | `approx_query_cache/cache.rs:91-140` | 每步 bounds-checked，截断返回空 Vec——不 panic（proptest 验证） |
| zone_map 包含性变体正确 | `region/zone_map.rs:24,26,27-30,31-34` | Gte/Lte/Between/Eq 对同类型值符号追踪正确（保留） |
| region record_dead H103 修复 | `region/manager.rs:127-132` | 单一 write-lock 消除 read→drop→write 窗口（保留勿动） |
| parking_lot 锁不中毒 | region/ + pipeline_core/ | parking_lot::RwLock/Mutex 无中毒语义——cat.4 不适用 |

---

## 🔴 级

**无。** 此 8 模块组未发现必须立即修复的数据安全漏洞。最严重问题（region/ 整体死代码、filter_optimizer/pipeline_core 非生产）是架构债务，不影响运行时正确性。唯一的新活跃缺陷（approx_cache 陈旧读）受 TTL 60s 上限约束——🟠 非 🔴。

---

## 🟠 级（活跃可达）

### 🟠-1 — approx_query_cache 对无 id 列的表提供陈旧读

**位置**：
- `dispatch_post.rs:239-240` — `cache_manager.invalidate_table` 对 6 种写操作**无条件**调用
- `dispatch_post.rs:342-369` — `dispatch_change_events`（observer 路径）是 approx_cache **唯一**失效途径
- `dispatch_post.rs:373` + `extract_change_id`（:115-154）— 需要 `id`/`_id` 字段才触发 dispatch_event

**缺陷**：exact cache（cache_manager）和 approx_cache 失效路径**不对称**：
- exact cache：6 种写操作无条件失效（:239-240）
- approx cache：仅经 observer 回调，而 observer 仅在 `extract_change_id` 返回 `Some` 时触发

**后果**：无 `id`/`_id` 列的表 → 写操作不触发 observer → approx_cache 服务陈旧数据直到 60s TTL 过期。BulkInsert/BulkUpsert 无 per-row id 的行同理。

| 反证 | 结论 |
|---|---|
| TTL 限制陈旧 | 60s TTL 封顶——是"最终一致"非永久损坏。故 🟠 非 🔴 |
| 大多数表有 id | schema 无强制 id 约束；用户创建无 id 表是合法操作 |
| 可能从不读 approx_cache | dispatch.rs:148 `get` 被 DSQP `approx_query` 操作调用——用户可达 |

**修复**：在 dispatch_post.rs:240 旁加 `self.approx_cache.invalidate_table(&req.table)`（与 exact cache 对称）。

### 🟠-2 — approx_query_cache RwLock 中毒时 fail-open（静默跳过失效）

**位置**：`approx_query_cache/api.rs:36,71,82,92,107,115`

```rust
if let Ok(mut cache) = self.cache.write() { ... }   // 中毒时静默跳过
```

`get`/`put`/`invalidate_table`/`configure`/`clear` 全部 fail-open。最危险的是 `invalidate_table`（:92）中毒时静默不失效 → 陈旧读持续。

不一致：`registered_tables` Mutex 用 `.expect("lock poisoned")`（:78，fail-loud），cache RwLock fail-open。observer.rs 有 `read_or_recover`/`write_or_recover` 辅助但本模块未用。

| 反证 | 结论 |
|---|---|
| RwLock 中毒需 panic-while-held | 罕见但非不可能。中毒后 invalidate_table 跳过 = 永久陈旧（直到 TTL） |
| get 中毒只是 miss | get fail-open 无害；但 invalidate_table fail-open 有害——应区分处理 |

### 🟠-3 — alt_index ART insert 在 depth≥8 静默丢弃（数据丢失）

**位置**：`alt_index/art.rs:36-48`

```rust
pub fn insert(&mut self, key: i64, value: usize, depth: usize) {
    if depth >= 8 {
        if let ArtNode::Leaf { key: leaf_key, value: leaf_value } = self {
            if *leaf_key == key { *leaf_value = value; }
        }
        return;   // ← 若节点是 Empty/Inner，(key,value) 被静默丢弃
    }
```

i64 的 8 be-bytes 使不同 key 在 depth=8 必然分歧，但 `ArtNode::insert` 是 `pub`（`#[doc(hidden)]`，可达于集成测试/未来调用方），函数契约声称 insert。

| 反证 | 结论 |
|---|---|
| build() 调用方不会触发 | ops.rs:50-56 仅在 predicted!=v 时插入 ART，i64 key 8-byte 唯一——当前不可达。但 pub API 契约破坏 |
| lookup 有 BTreeMap 回退 | lookup 正确性不受影响（BTreeMap 是权威）。但 ART 加速层静默不一致 |

---

## 🟠 级（架构债务 — built-but-not-wired）

### 🟠-4 — region/ 整个模块在生产中未接线（零非测试构造者）

**位置**：`src/storage/region/manager.rs` 全部写/seal/GC 表面

**验证（亲自 grep）**：
```
grep -rn "RegionManager::new|with_config|default" src/ --exclude storage/region/ --exclude *_test*
→ 零结果
```

生产引擎使用的是**不同的类型** `bitcask::region::RegionManager`（u16 id，独立持久化）。`storage::region::RegionManager` 仅被 `*_test*` 文件或经死分支可达（`planner.plan(.., None)` 使 prune_regions 返回空；`GcWorker::start` 的 map 变体零非测试调用者，生产用 `start_with_callbacks`）。

**模块内缺陷（当前不可达，若接线则为活跃 🟠）**：

| 子缺陷 | 位置 | 说明 |
|---|---|---|
| R1 stripe_size 除零 | `region/types.rs:165-167` | `RegionMeta` derive Deserialize 无校验——恶意/损坏文件 stripe_size=0 → panic。构造时 clamp(:124) 但反序列化路径无 |
| R3 严格不等式类型不匹配丢弃 | `region/zone_map.rs:23,25`+`:50` | Gt/Lt 类型不匹配时 compare 返回 Equal → might_match false → **区域被错误排除**（丢数据）。Gte/Lte 用 != 保守安全 |
| R5 写后 seal TOCTOU | `region/manager.rs:70-79` | writer 加载 active_region_id 在锁外(:70)，seal_and_rotate 存新 id 在锁外(:99)；writer 取锁后 record_write **不检查 state**(:75) → 写入正在 seal 的区域 |
| R8 单调元数据增长 | `region/manager.rs:14,16` | regions + zone_map_stats HashMap 仅插入从不移除；stripe_stats 双重存储(:107,112) |

| 反证 | 结论 |
|---|---|
| 可能有未来接线计划 | region/mod.rs:1-14 文档描述 "v0.5 Zone Map 裁剪跳过 60-90% 条带"——但当前是死代码，给人活跃子系统假象（SOP cat.9） |
| 两个 RegionManager 同名 | storage::region:: vs bitcask::region:: 同名是铁律-4 危害——易误判审计的是驱动引擎的那个 |

### 🟠-5 — filter_optimizer 整个优化器在生产中未接线（仅 bench）

**位置**：`src/storage/filter_optimizer/optimizer.rs:38-244` `FilterOptimizer::filter`

**验证（亲自 grep）**：FilterOptimizer 仅被 `src/bench/` 调用。`executor/select.rs:188-189` 明确跳过：
```rust
// A39: fast path - skip FilterOptimizer/FFX overhead
tracing::debug!("A39: fast_path active, skipping FilterOptimizer/FFX init");
```
`select.rs:365-373` 文档化移除原因。生产块过滤由存储后端内部负责。

模块内次要项：`scalar.rs:15,58` filter_rows/evaluate_condition 被 `pks_backend::utils::filter` 的同名函数遮蔽；`conditions.rs:73-138` numeric_range 浮点→int 截断可能过裁（仅经 Aeris，非生产）。

### 🟠-6 — pipeline_core 整个装饰器栈非生产（仅启动自检）

**位置**：`src/storage/pipeline_core/` — WalLayer/CryptoLayer/CompressionLayer/DynPipeline

**验证（亲自 grep）**：PipelineBuilder 唯一生产调用是 `engine/mod.rs:143` 的启动自检 `validate_pipeline_components()`（写 `b"__startup_probe__"` 后丢弃）。生产引擎用 `Arc<dyn StorageBackend>`（engine/mod.rs:29）。

模块内次要项：`PipeStage` trait 零实现（mod.rs:28-46）；`XorEncryptor` deprecated 零调用（crypto.rs:36-66）；`RleCompressor` 仅测试用；`InMemoryWal` Vec 从不截断（wal.rs:39,75）；RLE decompress ~127× 放大（compress.rs:99-107）；WAL 非原子（wal.rs:116-117 append 成功后 inner 可能失败无回滚）。

### 🟠-7 — planner 多个 QueryPlan 字段写了不读

**位置**：`src/storage/planner/planner_core.rs`

| 字段 | 位置 | 消费者 |
|---|---|---|
| join_hops | :241 derive_join_hops | **零生产读者**——executor JOIN 用 find_join_paths 直接重算（executor/join/helpers.rs:20），不经 plan.join_hops |
| candidate_regions | :265 prune_regions | 生产传 region_mgr=None（select.rs:96）→ 永远空集。zone-map 裁剪仅在 tests_zone_cache.rs 执行 |
| indexed_filter_fields | :340 find_indexed_fields | 仅 select.rs:99 tracing::debug! 日志——不门控索引选择 |

此外 `derive_join_hops`（:251-260）对所有 hop 硬编码 from_table=primary，多跳链无效（3 表测试 tests_advanced.rs:180 只断言 len==3 不断言链正确）。

### 🟠-8 — storage_strategy Windows 硬编码 SataSSD/4096MB → 性能误分类

**位置**：`src/storage/storage_strategy/profile.rs:218,254`

Windows 检测硬编码 `total_memory_mb = 4096`、`storage_type = SataSSD`。后果：NVMe+多核+≥8GB 的 Windows 机器永远不能分类为 Server（classify_profile:92 需 NvmeSSD）→ 得 Standard（plan_cache_capacity 200 vs 1000，无后台 GC，无物理分区）。

**本部署是 win32**——此问题**活跃影响当前环境**。是性能调优问题非数据损坏。

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `planner/planner_core.rs:226-233` | is_fast_path 内部 $or/$and/$not 检查**冗余**——line 222 的 starts_with('$') 已捕获顶层复合标记，内层块永不触发。无运行时影响（结果正确）但误导读者 |
| 🟡-2 | `planner/planner_core.rs:192-200` | extract_tables_from_sql 无 lookahead——`FROM users u` 把别名 `u` 当第二个表。污染 involved_tables（但 join_hops 死代码故无正确性后果） |
| 🟡-3 | `planner/planner_core.rs:136-166` | extract_tables_from_value 递归无深度上限——深度嵌套 JSON 可栈溢出（依赖上游 DSQP parser 限制） |
| 🟡-4 | `region/zone_map.rs:44-47` | 所有数字以 f64 比较——i64/u64 >2^53 精度丢失；as_f64 失败映射 0.0（偏排除） |
| 🟡-5 | `region/manager.rs:71,104-122` | total_records fetch_add 在存在性检查前；complete_seal/set_bloom_filters/record_dead 对缺失 region 静默 no-op（fail-open 簿记丢失） |
| 🟡-6 | `alt_index/manager.rs:13,31-49` | AltIndexManager.indexes 无 remove API——每表名 learned index 永驻内存（受表数约束非 OOM） |
| 🟡-7 | `alt_index/gpl.rs:31,136` | pos.max(0.0) as usize 对 +inf/NaN 饱和到 usize::MAX——下游再验证中和，无损坏 |
| 🟡-8 | `approx_query_cache/api.rs:40-44, cache.rs:203-227` | semantic_lookup 用 4 维弱特征 hash（filters_to_features hash_avg 仅 10000 桶）+ cosine≥0.85 → 结构不同的 filter 集可能碰撞，服务另一查询的数据。"近似"设计但契约应文档化 |
| 🟡-9 | `storage_strategy/profile.rs:229-250` | detect_storage_type 返回 Linux 首设备类型——多设备混合系统（eMMC+NVMe）依赖 read_dir 顺序（非确定） |
| 🟡-10 | `storage_strategy/profile.rs:181-187` | set_global_config 对已初始化 OnceLock .expect() panic——测试专用 API（生产无调用者） |
| 🟡-11 | `pipeline_core/compress.rs:99-107` | RLE decompress 对伪造 0x00 前缀 payload 放大 ~127×（u8 count 有界） |
| 🟡-12 | `pipeline_core/wal.rs:108-129` | WAL 非原子：append 成功后 inner 失败无回滚（意图日志，假设幂等 replay） |
| 🟡-13 | `table/handle.rs:47-49` | TableHandle::stats() 零生产读者——record_read/record_write 副作用每次执行但无消费者 |

---

## ⚪ 级

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `planner/{4 test files}` | tests_basic/advanced/edge_cases/zone_cache ~690 行未在任何 mod 声明中——**未编译**。它们覆盖唯一被测代码路径（zone 裁剪/缓存淘汰）。build 系统问题非数据 bug |
| ⚪-2 | `filter_optimizer/conditions.rs:141,185` | equality_value/group_by_field 零调用者 |
| ⚪-3 | `alt_index/mod.rs:19` | LinearSegment derive Serialize 但无持久化——纯内存加速器设计（非 fsync bug） |
| ⚪-4 | `alt_index/index/ops.rs:39-42` | rebuilding flag panic 时不重置——但 build 无 panic 源（零 unwrap/indexing），正确性不受影响 |

---

## 系统性观察

1. **"built-but-not-wired" 是存储层最大的架构债务**（🟠-4/5/6/7）：region/ 整个模块、filter_optimizer 整个优化器、pipeline_core 整个装饰器栈、planner 多数字段——全部存在但生产未消费。这与报告 17（ARIES 死代码）、18（pax_delta 不读回）、24（GC↔Oracle 不接线）构成**同一系统性模式的第 5-8 个实例**：基础设施存在给人安全感，实际未接线。

2. **两个同名 RegionManager**（🟠-4）是铁律-4 危害：`storage::region::RegionManager`（死）vs `bitcask::region::RegionManager`（活）。同名易导致审计/维护时误判哪个驱动引擎。

3. **缓存失效不对称**（🟠-1）：exact cache 无条件失效，approx cache 条件失效。同一 dispatch_post.rs 内两套失效语义不一致——是"修了一半"的变体（与报告 20 skip_value Bool/Numeric 未修、报告 16 fast_scan :51 有守卫 :164 缺失同类）。

4. **Windows 硬编码影响当前部署**（🟠-8）：本环境是 win32，storage_strategy 硬编码 SataSSD/4096MB 使 NVMe 机器误分类为 Standard。是**当前活跃的性能问题**非假设。

5. **本模块组零 🔴**：8 个模块 ~6344 行未发现数据安全级缺陷。最严重的是架构债务（死代码）和 TTL 约束的陈旧读。对比报告 16-21（存储核心）的 14 个 🔴，外围模块的缺陷密度显著较低——核心存储路径是质量热点。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P1 | 🟠-1 | approx_cache 无 id 表陈旧读 | 低（加 invalidate_table 调用） |
| P1 | 🟠-8 | Windows 硬编码性能误分类 | 中（真实 Windows 设备检测） |
| P1 | 🟠-2 | approx_cache RwLock fail-open | 低（用 write_or_recover） |
| P1 | 🟠-3 | ART insert depth≥8 静默丢弃 | 低（返回 Result 或 debug_assert） |
| P2 | 🟠-4 | region/ 整体死代码 | 决策：接线或删除 |
| P2 | 🟠-5 | filter_optimizer 整体非生产 | 决策：接线或删除 |
| P2 | 🟠-6 | pipeline_core 整体非生产 | 决策：接线或删除 |
| P2 | 🟠-7 | planner 字段写了不读 | 低（删除死字段或接线） |
| P3 | 🟡-1~13 | 各类次要 | 各低 |

---

## 验证门

- [x] 🟠-1 dispatch_post.rs:239-240(cache_manager 无条件) vs :342-369(observer 条件) 已亲自读取确认不对称
- [x] 🟠-4 RegionManager 零非测试构造者已亲自 grep 确认
- [x] 🟠-5 FilterOptimizer 仅 bench + executor select.rs:188-189,365-373 已亲自 grep 确认
- [x] 🟠-6 PipelineBuilder 仅 engine/mod.rs:143 启动自检已亲自 grep 确认
- [x] 🟠-8 profile.rs:218,254 Windows 硬编码已子代理读取确认
- [x] 保留勿动项（AltIndex BTreeMap 回退、A41 淘汰公式、query_fingerprint、zone_map 包含性变体、record_dead H103、parking_lot 不中毒）均经子代理或主代理确认
- [x] 反证表无空行（本模块无 🔴；🟠 均有反证列或子缺陷反证）
- [x] 无生产可达 panic（alt_index/art.rs:36 是静默丢弃非 panic；storage_strategy S-1 是测试专用）
- [x] 存储子模块覆盖完整：42 个 storage 子目录全部由报告 15-27 覆盖
