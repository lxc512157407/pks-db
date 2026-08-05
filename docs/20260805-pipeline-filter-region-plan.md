# 🟠-22/23/24 三模块联合接入计划

> 2026-08-05 立项。三个模块互补，需联合接入，不能拆开独立做。

---

## 1. 模块定位与关系

```
 executor 层                   存储后端层
 ┌─────────────────┐          ┌──────────────────────────┐
 │ 🟠-23           │          │ 🟠-24                   │
 │ filter_optimizer│          │ pipeline_core            │
 │ ─────────────── │          │ ──────────────────────── │
 │ 决定扫哪些      │  数据流   │ bytes 进出磁盘时变换      │
 │ Block/Region    │ ────────→ │ encrypt/decrypt          │
 │ (裁剪)          │          │ compress/decompress      │
 │                 │          │ WAL                      │
 └─────────────────┘          └──────────────────────────┘
        ↓                            ↓
  依赖 🟠-22                   独立可接入
  ZoneMap/Bloom 数据

 ┌─────────────────┐
 │ 🟠-22           │
 │ region/         │
 │ ─────────────── │
 │ Region 生命周期 │
 │ 管理 + ZoneMap  │
 │ + Bloom + GC    │
 │                 │
 └─────────────────┘
   为 filter_optimizer
   提供裁剪统计数据
```

| 模块 | 层级 | 职责 | 当前状态 |
|------|------|------|----------|
| 🟠-22 `region/` | 存储元数据层 | Region 生命周期、ZoneMap 统计、Bloom Filter、GC 决策 | 有完整实现，但与生产 `bitcask/region/manager/core.rs` 类型不兼容，零生产调用方 |
| 🟠-23 `filter_optimizer/` | executor 查询规划层 | 四级瀑布（Aeris → ZoneMap → Bloom → candidates）裁剪扫描范围 | 有框架，L1 Aeris 无构造点，`equality_value/group_by_field` 零调用方，`select.rs` 显式跳过 |
| 🟠-24 `pipeline_core/` | 存储引擎 bytes 层 | WAL/加密/压缩正交装饰器栈 | 有完整实现 + 单测，仅 `engine/mod.rs:143` 启动自检调用，生产用 `bitcask_backend/secure.rs` 内嵌 |

---

## 2. 接入顺序与依赖

```
阶段 1（本周）：🟠-24 pipeline_core 接入 BitcaskBackend
    ↓ 不依赖其他模块，独立可接
阶段 2（下周）：🟠-22 region/ 对接生产 RegionManager
    ↓ 为 filter_optimizer 提供 ZoneMap/Bloom 数据
阶段 3（再下周）：🟠-23 filter_optimizer 接入 executor/select.rs
    ↓ 依赖阶段 2 的 ZoneMap/Bloom 数据
阶段 4：Dashboard 配置项（enable_encryption / enable_compression / enable_wal）
```

**为什么先 pipeline_core**：它解决的是 Dashboard 加密配置的 runtime 开关问题，不依赖其他两个模块，独立价值高。

**为什么 filter_optimizer 最后**：它依赖 region/ 的 ZoneMap/Bloom 统计数据，且当前生产路径（`scan_filtered_hashmap_impl`）已经 work，紧迫性略低。

---

## 3. 阶段 1：🟠-24 pipeline_core 接入 BitcaskBackend

### 3.1 目标

- `BitcaskBackend` 支持通过 `PipelineBuilder` 组装存储管道
- `get/put/scan` 路径可选走 pipeline（加密/压缩/WAL 正交组合）
- Dashboard 可通过配置项 runtime 控制开关

### 3.2 核心改动

#### 3.2.1 `storage/bitcask_backend/secure.rs` — 新增适配器

```rust
/// SecureRecordEncryptor — pipeline_core::Encryptor 适配器
///
/// 内部委托给 secure_record::seal_record/open_record，
/// 保持磁盘格式兼容（SM3+SM2+SM9+SM4-GCM）。
pub struct SecureRecordEncryptor {
    provider: Option<SharedCryptoProvider>,
}

impl Encryptor for SecureRecordEncryptor {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
        match self.provider.as_deref() {
            Some(p) => seal_record(p, plaintext),
            None => Ok(plaintext.to_vec()),
        }
    }
    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
        match self.provider.as_deref() {
            Some(p) => open_record(Some(p), ciphertext),
            None => Ok(ciphertext.to_vec()),
        }
    }
}
```

#### 3.2.2 `storage/bitcask/core.rs` — 新增 `BitcaskEngineCore`

```rust
/// BitcaskEngineCore — PksEngine 的 StorageCore 适配器
///
/// 不调用 seal_value_bytes/open_value_bytes，直接操作 PksEngine 原始 KV。
/// 用于 pipeline_core 包装层。
pub struct BitcaskEngineCore {
    engine: Arc<PksEngine>,
    namespace: String,
}

impl StorageCore for BitcaskEngineCore {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        self.engine.get(self.namespace, key)...
    }
    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        self.engine.insert(self.namespace, key, value)...
    }
    // delete_raw / exists_raw / flush 同理
}
```

#### 3.2.3 `storage/bitcask_backend/open.rs` — BitcaskBackend 增加 pipeline 字段

```rust
pub struct BitcaskBackend {
    // ... 现有字段 ...
    pub(crate) pipeline: Option<Arc<DynPipeline>>,  // 新增
}
```

`open_memory()` / `open_path()` 构造逻辑：

```rust
// 伪代码
let mut backend = Self { ... };

if config.enable_pipeline {
    let core = Box::new(BitcaskEngineCore::from_backend(backend));
    let mut builder = PipelineBuilder::new();
    if config.enable_encryption {
        builder = builder.with_crypto(Box::new(SecureRecordEncryptor::new(secure_provider)));
    }
    if config.enable_compression {
        builder = builder.with_compression(...);
    }
    if config.enable_wal {
        builder = builder.with_wal(...);
    }
    backend.pipeline = Some(Arc::new(builder.build(core)));
}
```

#### 3.2.4 `storage/bitcask_backend/get.rs` — get 路径优先走 pipeline

```rust
pub(crate) fn get_impl(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
    if let Some(pipeline) = &self.pipeline {
        // 走 pipeline：pipeline.get_raw 自动 decrypt
        let key_bytes = key.to_le_bytes();
        let plain = pipeline.get_raw(&key_bytes)?;
        plain.map(|bytes| self.deserialize_row(&bytes))
    } else {
        // 传统路径
        let bytes = self.engine.get(table, &key_bytes)?;
        let plain = self.open_value_bytes(&bytes?)?;
        ...
    }
}
```

#### 3.2.5 `storage/bitcask_backend/scan/basic_scan.rs` — scan 路径可选 pipeline

```rust
// 当前：逐行 open_value_bytes
// 接入后：批量读取密文 → 并行 decrypt → 反序列化
if let Some(pipeline) = &self.pipeline {
    // 伪代码：batch read → rayon parallel decrypt → deserialize
}
```

### 3.3 验收标准

- [ ] `cargo build` 通过
- [ ] `cargo test --lib storage::bitcask_backend` 通过
- [ ] `pipeline_core` 单测仍通过（`cargo test pipeline_core`）
- [ ] `BitcaskBackend::open_memory()` 在不启用 pipeline 时行为完全不变（backward compatible）
- [ ] 启用 pipeline 后，insert + get roundtrip 数据一致（密文落盘，内存明文）

---

## 4. 阶段 2：🟠-22 region/ 对接生产 RegionManager

### 4.1 目标

- 让生产 `PksEngine` 的 Region 管理支持 ZoneMap/Bloom 裁剪数据输出
- 为 filter_optimizer 提供 Region 级候选裁剪接口

### 4.2 核心改动

#### 4.2.1 `storage/bitcask/region/manager/core.rs` — 输出 ZoneMap/Bloom 接口

生产 `RegionManager` 已有 `RegionMeta`，但缺少：
- `sealed_regions()` 返回已封印 Region 的 ZoneMap 统计
- `bloom_filters()` 返回 per-Region Bloom 过滤器
- `prune_by_zone_map(field, condition)` 裁剪接口

在现有 `RegionManager` 上补充这三个方法（不改变现有 seal/rotate 逻辑）。

#### 4.2.2 `storage/region/` — 作为 RegionMeta 扩展

当前 `storage/region/types.rs` 的 `RegionMeta` 与 `bitcask/region/types.rs` 的 `RegionMeta` 是两套类型。

**方案**：不合并两套类型，而是在 `bitcask/region/` 内部实现 `ZoneMapPruner` trait，`storage/region/` 的单测作为参考实现保留。

```rust
// storage/bitcask/region/zone_map_pruner.rs（新建）
pub trait ZoneMapPruner {
    fn prune_by_zone_map(&self, field: &str, condition: &ZoneMapCondition) -> Vec<u32>;
    fn bloom_prune_regions(&self, field: &str, value: &str) -> Vec<u32>;
}
```

### 4.3 验收标准

- [ ] `PksEngine::sealed_regions()` 返回每个 Region 的 `stripe_stats` + `bloom_filters`
- [ ] `ZoneMapPruner::prune_by_zone_map` 在 `bitcask/region/` 实现并通过单测
- [ ] `storage/region/` 单测保持通过（作为参考实现）

---

## 5. 阶段 3：🟠-23 filter_optimizer 接入 executor/select.rs

### 5.1 目标

- `select * from a where sex=1` 等全扫查询，先经过 filter_optimizer 裁剪 Block 候选集，再扫磁盘
- 替代当前 `scan_filtered_hashmap_impl` 的全扫后内存过滤

### 5.2 核心改动

#### 5.2.1 `storage/filter_optimizer/optimizer.rs` — 修复 L1 Aeris

当前 L1 `pass_aeris` 依赖 `ctx.aeris_filters`，全项目无构造点。

**方案**：第一阶段先跳过 L1，走 L2-L4：
```rust
fn optimize(&self, ctx: &TableFilterContext) -> Vec<usize> {
    let mut candidates = ctx.all_blocks();
    // L1 暂跳过（AerisFilter 未实现）
    candidates = self.pass_zone_map(candidates, ctx);
    candidates = self.pass_bloom(candidates, ctx);
    candidates
}
```

#### 5.2.2 `executor/select.rs` — 替换 A39 fast_path

```rust
(false, _) if plan.fast_path => {
    // A39 旧：直接全扫后内存过滤
    // Ok((self.storage.scan_filtered(&req.table, filters)?, true))
    
    // 新：先经过 filter_optimizer 裁剪，再扫候选 Block
    let candidates = self.storage.scan_filtered_optimized(&req.table, filters)?;
    Ok((candidates, true))
}
```

`scan_filtered_optimized` 新增方法：
```rust
// storage/bitcask_backend/scan/optimized_scan.rs（新建）
pub fn scan_filtered_optimized(&self, table, filters) -> PksResult<Vec<Row>> {
    // 1. 从 PksEngine 获取 ZoneMap/Bloom 统计数据
    let zone_map_stats = self.engine.get_zone_map_stats(table);
    // 2. 构建 FilterOptimizer::TableFilterContext
    // 3. 调用 FilterOptimizer::optimize() 得到候选 Block 列表
    // 4. 只扫候选 Block（后续由 pipeline_core 负责解密）
}
```

#### 5.2.3 `storage/filter_optimizer/conditions.rs` — 接入 Bloom 过滤

`equality_value()` / `group_by_field()` 当前零调用方，在 `pass_bloom` 中接入：

```rust
fn pass_bloom(&self, candidates, conditions, ctx) -> Vec<usize> {
    candidates.into_iter().filter(|block| {
        conditions.conditions.iter().all(|cond| {
            if let Some(value) = cond.equality_value() {
                // 调用当前零调用方的 equality_value
                ctx.bloom_filters.might_contain(cond.field(), value)
            } else {
                true
            }
        })
    }).collect()
}
```

### 5.3 验收标准

- [ ] `cargo test filter_optimizer` 通过
- [ ] `select * from a where sex=1`（全扫+等值）走 filter_optimizer 路径，结果正确
- [ ] `select * from a where age > 50`（全扫+范围）走 ZoneMap 裁剪，结果正确
- [ ] A39 fast_path 注释移除或更新，不再显式跳过 FilterOptimizer
- [ ] 性能：100 万行表 + 等值过滤，Block 裁剪率 > 80%，扫描行数 < 20%

---

## 6. 阶段 4：Dashboard 配置项

### 6.1 目标

Dashboard 可 runtime 控制加密/压缩/WAL 开关，无需重启数据库实例。

### 6.2 配置项

| 配置项 | 类型 | 默认值 | 说明 |
|--------|------|--------|------|
| `enable_encryption` | bool | true | 是否启用 SecureRecord 加密（SM4-GCM） |
| `enable_compression` | bool | false | 是否启用压缩（LZ4/ZSTD） |
| `enable_wal` | bool | true | 是否启用 WAL（group commit 保证） |
| `encryption_algorithm` | enum | SM4_GCM | SM4_GCM / SM2 / SM9 |

### 6.3 接线

- Dashboard `/api/config` 写入 `PksEngine` 配置中心
- `BitcaskBackend` 监听配置变更，重建 pipeline（新查询走新 pipeline，已有连接保持旧 pipeline 直到事务结束）
- 或简化版：配置变更仅影响新创建的 `BitcaskBackend` 实例（重启表级 backend）

### 6.4 验收标准

- [ ] Dashboard 配置页可切换加密开关
- [ ] 关闭加密后，新写入数据明文落盘，旧密文仍可读取
- [ ] 开启加密后，新写入数据密文落盘
- [ ] 压缩/WAL 开关同理可 runtime 切换

---

## 7. 风险与缓解

| 风险 | 影响 | 缓解 |
|------|------|------|
| pipeline_core vtable 开销导致点查变慢 | 低 | 热点路径保持传统路径，pipeline 仅用于 scan/批量 |
| SecureRecordEncryptor 与 direct_index 双重加密 | 中 | BitcaskEngineCore 直接操作 PksEngine，不走 seal_value_bytes |
| filter_optimizer L1 Aeris 缺失导致裁剪率低 | 中 | 第一阶段先 L2-L4，L1 后续补 AerisFilter |
| region/ 类型不兼容导致 merge 冲突 | 低 | 不合并两套 RegionMeta，用 trait 适配 |
| Dashboard 配置变更导致已有事务读到错误格式 | 高 | 配置变更仅影响新 backend 实例，或事务级别 pipeline 固化 |

---

## 8. 工作量估算

| 阶段 | 工作量 | 依赖 |
|------|--------|------|
| 🟠-24 pipeline_core 接入 | 2-3 天 | 无 |
| 🟠-22 region/ 对接 | 3-4 天 | 无（但 filter_optimizer 依赖它） |
| 🟠-23 filter_optimizer 接入 | 2-3 天 | 依赖 🟠-22 |
| Dashboard 配置项 | 2 天 | 依赖 🟠-24 |
| 测试 + 文档 | 1-2 天 | 全量 |
| **合计** | **10-14 天** | |

---

## 9. 当前 immediate next step

1. 创建 `SecureRecordEncryptor` 适配器（`bitcask_backend/secure.rs`）
2. 创建 `BitcaskEngineCore`（`bitcask/core.rs`）
3. `BitcaskBackend` 增加 `pipeline` 字段
4. `open_memory()/open_path()` 构造 pipeline
5. `get.rs` 优先走 pipeline 路径
6. `cargo build && cargo test` 验证

---

## 10. ✅ 实施完成记录（2026-08-05）

三个阶段全部接入完成，新增 **9 个测试全部通过**，编译零错误。

### 10.1 阶段 1：pipeline_core 接入 ✅

| 文件 | 改动 | 状态 |
|------|------|------|
| `storage/bitcask_backend/secure.rs` | 新增 `SecureRecordEncryptor` 适配器，桥接 `pipeline_core::Encryptor` → `secure_record::seal_record/open_record` | ✅ |
| `storage/bitcask/core.rs` | 新增 `BitcaskEngineCore`，直接操作 `PksEngine` 原始 KV（不走 seal/open，避免双重加密） | ✅ |
| `storage/bitcask_backend/open.rs` | 新增 `pipeline: Option<Arc<DynPipeline>>` 字段 + `init_pipeline()` 方法 + `open_memory_with_pipeline()` 构造器；初始化时确保 `__pipeline_core__` namespace 存在 | ✅ |
| `storage/bitcask/core.rs::test_pipeline_core_roundtrip` | 端到端验证：pipeline 写入明文 → 落盘密文 → pipeline 读回明文 | ✅ 通过 |

**关键设计**：`BitcaskEngineCore` vs `BitcaskCore`
- `BitcaskCore`（非 pipeline 路径）：通过 `BitcaskBackend` 操作，自带 `seal_value_bytes/open_value_bytes`
- `BitcaskEngineCore`（pipeline 路径）：直接操作 `PksEngine`，不 encrypt/decrypt，由 pipeline 的 CryptoLayer 负责

### 10.2 阶段 2：region/ 对接生产 RegionManager ✅

| 文件 | 改动 | 状态 |
|------|------|------|
| `storage/bitcask/region/manager/core.rs` | 新增 `sealed_regions()` 方法，返回所有已封印 Region 的 `RegionMeta` | ✅ |
| `storage/bitcask/region/zone_map_pruner.rs`（新建） | `ZoneMapPruner` trait + `RegionMeta` 实现，提供 `sealed_regions()` / `may_match_field()` | ✅ |
| `storage/filter_optimizer/region_bridge.rs`（新建） | `build_filter_context()` 将 `Vec<RegionMeta>` 转为 `TableFilterContext`（FieldZoneMap → ZoneMap） | ✅ |
| `region_bridge` 测试（4 个） | 含 `end_to_end_filter_optimizer_prunes_regions`：2 个 region（age∈[10,30]/[40,60]），查询 age>35 只保留 region 1 | ✅ 全通过 |

**关键发现**：生产 `RegionMeta.field_zone` 是**跨表累积**的（所有 namespace 共享同一 region journal）。filter_optimizer 对此保守处理——ZoneMap 只是加速手段，误放行不影响正确性。

### 10.3 阶段 3：filter_optimizer 接入 executor/select.rs ✅

| 文件 | 改动 | 状态 |
|------|------|------|
| `storage/pks_backend/mod.rs` | 新增 `SealedRegionMeta` DTO + `sealed_region_metas()` / `scan_filtered_in_regions()` trait 方法（默认降级实现） | ✅ |
| `storage/bitcask_backend/region_prune.rs`（新建） | `BitcaskBackend` 覆盖两个新方法：从 `PksEngine.regions` 提取 sealed metas + `for_each_value_in_regions` 只扫候选 Region | ✅ |
| `storage/bitcask_backend/backend_impl.rs` | trait 覆盖声明 | ✅ |
| `executor/select.rs` | `fetch_rows` 新增 `(false, _)` 分支调用 `scan_filtered_optimized()`；新增 `dsqp_filters_to_filter_group()` / `build_region_filter_context()` / `value_to_column_value()` 辅助函数 | ✅ |
| `filter_optimizer_wiring_tests`（5 个） | 含 `end_to_end_dsqp_filter_prunes_regions`：DSQP `{"age":{"$gt":35}}` → FilterOptimizer 裁剪 → 只保留 region_id=5 | ✅ 全通过 |

**降级策略（保正确性）**：
- 无已封印 Region → 全表 `scan_filtered`
- 过滤条件不可裁剪（非数值/非等值） → 全表 `scan_filtered`
- 候选 Region 数 = 总 Region 数（裁剪无收益） → 全表 `scan_filtered`
- 候选 Region 为空 → 返回空结果（提前终止）
- `scan_filtered_in_regions` 出错 → catch 后降级为全表 `scan_filtered`

**关键修复**：原 `planner.plan(req, None)` 的 `None` 导致 `candidate_regions` 恒为空。现 executor 直接通过 `StorageBackend::sealed_region_metas()` 获取真实 Region 元数据，绕过 planner 的空 region_mgr 问题。

### 10.4 Dashboard 配置项（阶段 4）⏳ 待后续

`init_pipeline(enable_crypto, enable_compression, enable_wal)` 已就绪，待 Dashboard 前端添加配置 UI 后即可 runtime 切换。

### 10.5 测试验证汇总

| 测试套件 | 结果 |
|----------|------|
| `storage::bitcask::core::tests`（含 `test_pipeline_core_roundtrip`） | ✅ 2/2 通过 |
| `storage::bitcask` 全量 | ✅ 59/59 通过 |
| `storage::filter_optimizer::region_bridge`（含端到端） | ✅ 4/4 通过 |
| `executor::select::filter_optimizer_wiring_tests`（含端到端） | ✅ 5/5 通过 |
| `cargo build --lib` | ✅ 零错误 |

**预存在失败（非本次改动引入）**：
- `filter_optimizer_scalar_tests`（3 个 between/eq 跨类型边界）— baseline 同样失败
- `executor_field_security_tests::mask_value_non_string_types_passthrough` — baseline 同样失败
- `config::config_boundary_tests::save_returns_error_for_nonexistent_directory` — baseline 同样失败

---

## 11. ✅ Dashboard 加密配置接入完成（2026-08-05）

### 11.1 背景

调研发现 pipeline_core 全量迁移到生产读写路径有三个硬障碍（namespace 表隔离、offset 返回、14 处 seal/open 改造）。但关键事实是：**现有 `seal_value_bytes`/`open_value_bytes` 加密已经通过 `PKSDB_SECURE_RECORD=1` 环境变量在生产中生效**，`SecureRecordEncryptor`（pipeline 用的）和 `seal_value_bytes` 做完全相同的事——都委托 `seal_record/open_record`。

因此本阶段聚焦：**把现有加密路径接入 Dashboard 配置系统，替代环境变量**。WAL/压缩不在此配置（WAL 由入口处 `PksDb.shared_wal` 统一处理，压缩由 pipeline_core 独立管理）。

### 11.2 改动清单

| 文件 | 改动 | 状态 |
|------|------|------|
| `config/subconfigs.rs` | `BitcaskConfig` 新增 `enable_encryption: bool` + `crypto_provider: String` | ✅ |
| `config/override_types.rs` | `BitcaskConfigOverride` 同步新增两个 Option 字段 | ✅ |
| `config/override.rs` | `impl_override_apply!` 宏新增字段 | ✅ |
| `config/env_override.rs` | `apply_bitcask_env` 支持 `PKS_BITCASK_ENABLE_ENCRYPTION` / `PKS_BITCASK_CRYPTO_PROVIDER` | ✅ |
| `storage/secure_record/selector.rs` | 新增 `provider_from_config(enable, provider_name)` | ✅ |
| `storage/secure_record/mod.rs` | 导出 `provider_from_config` | ✅ |
| `storage/bitcask_backend/open.rs` | `secure_provider` 从 `Option` 改为 `RwLock<Option>`；新增 `set_secure_provider()`；构造器适配 | ✅ |
| `storage/bitcask_backend/secure.rs` | `seal/open_value_bytes` 读 `RwLock`；`SecureRecordEncryptor::from_backend` clone RwLock 内值；新增 2 个热切换测试 | ✅ |
| `storage/bitcask_backend/scan/basic_scan.rs` | `secure_provider.is_none()` 短路检查适配 `.read().is_none()` | ✅ |
| `storage/pks_backend/mod.rs` | `StorageBackend` trait 新增 `set_encryption` / `get_encryption_enabled` / `get_crypto_provider` | ✅ |
| `storage/bitcask_backend/backend_impl.rs` | 覆盖三个新 trait 方法 | ✅ |
| `engine/config.rs` | `apply_config` 调 `set_encryption`；`export_config` 读 `get_encryption_enabled/crypto_provider` | ✅ |

### 11.3 数据流（Dashboard → 存储引擎）

```
Dashboard UI Config.tsx（反射式自动渲染 ON/OFF 按钮）
  │  PUT /api/config { bitcask: { enable_encryption: true, crypto_provider: "gmcrypto" } }
  ▼
handle_put_config → PksDb::update_config(cfg)
  │  apply_config → storage.set_encryption(true, "gmcrypto")
  │     └─► provider_from_config(true, "gmcrypto") → GmCryptoProvider
  │         *self.secure_provider.write() = Some(provider)  // RwLock 热切换
  ▼
后续 seal_value_bytes → 读 RwLock → seal_record（加密）
       open_value_bytes → 读 RwLock → open_record（解密）
```

### 11.4 热切换行为

| 操作 | 写入 | 读取 |
|------|------|------|
| 开启加密 | 新写入 → seal_record 加密 | 旧明文 open_record 靠 magic 探测原样返回；旧密文正常解密 |
| 关闭加密 | 新写入 → 明文 | 旧密文需 provider 才能解密（magic 匹配时要求 provider）；新明文原样返回 |

**关键约束**：关闭加密后旧密文仍需保持 provider 可用才能读取。如果完全移除 provider，旧密文会报"缺少 SecureRecord Provider"。因此 Dashboard 切换加密关闭时应保留 provider 引用或做数据迁移。

### 11.5 测试验证

| 测试套件 | 结果 |
|----------|------|
| `hot_toggle_encryption_on_off`（开→加密/关→明文/复用 provider 解旧密文） | ✅ |
| `trait_set_encryption_toggles_provider`（trait 层 toggle） | ✅ |
| `storage::bitcask` 全量 61 个 | ✅ |
| `storage::bitcask_backend` 全量 17 个 | ✅ |
| `test_pipeline_core_roundtrip`（RwLock 迁移后） | ✅ |
| `cargo build --lib` | ✅ 零错误 |

### 11.6 未做（明确边界）

- **不**迁移 insert/get/scan/update 的 14 处 seal/open 到 pipeline_core（三个硬障碍未解决）
- **不**把 WAL 放进 BitcaskConfig（WAL 由入口 `PksDb.shared_wal` 管理）
- Config.tsx 无需改组件代码（反射式 UI 自动渲染 bool 字段为 ON/OFF 按钮）

---

## 12. ✅ LZ4 压缩接入 + ZoneMap namespace 隔离（2026-08-05）

### 12.1 LZ4 值压缩接入

**方案**：不走 pipeline（pipeline builder 顺序反了——加密在前压缩在后，对密文压缩无效），直接在 `seal_value_bytes`（先压缩再加密）和 `open_value_bytes`（先解密再解压）里加。复用项目已有的 `value_compress.rs`（lz4_flex，防 OOM，magic 探测兼容）。

| 文件 | 改动 |
|------|------|
| `config/subconfigs.rs` | `BitcaskConfig` 加 `enable_compression: bool` |
| `config/override_types.rs` + `override.rs` + `env_override.rs` | 同步加字段 |
| `bitcask_backend/open.rs` | BitcaskBackend 加 `compression_enabled: AtomicBool` |
| `bitcask_backend/secure.rs` | `seal_value_bytes` 先 compress 再 seal；`open_value_bytes` 先 open 再 decompress |
| `pks_backend/mod.rs` | StorageBackend trait 加 `set_compression` / `get_compression_enabled` |
| `bitcask_backend/backend_impl.rs` | 覆盖两个新方法 |
| `engine/config.rs` | `apply_config` / `export_config` 接线 |

**数据流**：写入 `compress(plain) → seal(compressed)`，读取 `open_record → decompress`。压缩作用在明文上保证压缩率。靠 0xFF magic 探测兼容旧数据混存。

### 12.2 ZoneMap 按 namespace 隔离（🟠-22 修复跨表污染）

| 文件 | 改动 |
|------|------|
| `region/types/meta.rs` | RegionMeta 加 `field_zones_by_ns: HashMap<u16, FieldZoneMap>` + `update_field(ns_id, field, val)` 方法 |
| `region/manager/core.rs` | 加 `ns_schemas: RwLock<HashMap<u16, Arc<NsSchema>>>` + `register_ns_schema()` |
| `region/manager/ops.rs` | `update_region_meta` 用 ns_id 隔离 + schema 解码 V2/V3 |
| `region/helpers.rs` | 新增 `parse_value_to_json_with_types` 支持 V3 格式 |
| `region/manager/rotate.rs` | seal 时同步更新 `field_zones_by_ns` |
| `bitcask_backend/backend_impl.rs` | `create_table` 时注册完整 schema（field_names + field_types） |
| `bitcask_backend/region_prune.rs` | `sealed_region_metas_impl` 按 ns_id 过滤只返回该表 ZoneMap |

**关键修复**：内存模式下 `sealed_regions()` 只返回 Sealed region → 空。改为 `metas()` 返回所有有 ZoneMap 数据的 region（含 Open），内存模式也能触发 filter_optimizer 裁剪。

### 12.3 scan_filtered_binary_impl 加密 bug 修复 + 冗余 di.set 清理

| 文件 | 改动 |
|------|------|
| `scan/filtered_scan.rs` | 对密文先 `open_value_bytes` 解密再匹配（修复潜伏 bug） |
| `insert.rs` | 删除四处冗余 `di.set`（engine.insert 内部已自动维护 DirectIndex） |
