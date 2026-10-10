# config/ 子系统审核报告：env_override + hierarchy + override

> 审核日期：2026-08-07
> 审核人：ZCode
> 依据：AUDIT-SOP.md
> 范围：`src/config/env_override.rs` + `src/config/hierarchy.rs` + `src/config/override.rs`
> 前置：`config-override_types-gpu_diag.md` 覆盖 `override_types.rs` + `gpu_diag.rs`；`misc-config-cache-cli.md` 覆盖 `cluster.rs` + `merge.rs` + `subconfigs.rs`。本报告补齐 config/ 剩余 3 个生产文件。

---

## 1. 模块概况

| 文件 | 行数 | 核心职责 | 生产接线 |
|------|------|----------|----------|
| `env_override.rs` | 286 | `EnvReader` trait + `PKS_<SEC>_<FIELD>` 环境变量覆盖 | `PksConfig::load()` → `apply_env_overrides()` |
| `hierarchy.rs` | 87 | 三级配置查找（table > instance > global）+ 二进制持久化 | `PksDb` 启动时加载分层配置 |
| `override.rs` | 177 | `ConfigOverride` 结构体 + `apply()` 宏生成 | `hierarchy.rs:get()` + 实例级覆盖 |

---

## 2. 保留勿动（经典设计）

| 组件 | file:line | 为什么是对的 |
|------|-----------|-------------|
| `EnvReader` trait + `StdEnv`/`MockEnv` | `env_override.rs:23-35` | 可注入 trait 让测试完全不碰全局环境变量，无需 `serial_test` |
| `read_env` 泛型函数 | `env_override.rs:65-80` | `format!("PKS_{}_{}", section, field)` + `val.parse::<T>()` 错误传播完整 |
| `ConfigHierarchy::get` 三级覆盖 | `hierarchy.rs:52-62` | `table > instance > global` 优先级正确，`Option::and_then` + `unwrap_or_else` 无歧义 |
| `save_binary` 用 `pks_atomic_write` | `hierarchy.rs:69-75` | tmp→fsync→rename→fsync 父目录，断电安全 |
| `impl_override_apply!` 宏 | `override.rs:103-114` | 消除 7 个子配置的重复 `apply` 样板代码 |

---

## 3. 审计发现

### 无 🔴 发现

三文件均无数据修改/持久化/路由类安全漏洞。

### 无 🟠 发现

所有错误路径均有 `PksError::ConfigError` 包装，无静默回退。

### 🟡-1 `ConfigOverride::apply` 硬编码可覆盖字段列表，维护风险

**file:line**: `override.rs:50-96`

```rust
pub fn apply(&self, base: &super::PksConfig) -> super::PksConfig {
    super::PksConfig {
        version: base.version,
        bitcask: self.bitcask.as_ref().map(...).unwrap_or_else(|| base.bitcask.clone()),
        ...
        // 以下字段不支持覆盖，硬编码跳过
        embed: base.embed.clone(),
        audit: base.audit.clone(),
        cluster: base.cluster.clone(),
        storage: base.storage.clone(),
    }
}
```

**现象**：若未来向 `PksConfig` 新增字段（如 `feature_flags`），必须手动同步修改 `ConfigOverride::apply` 和 `ConfigOverride` 结构体。漏改 → 新字段无法通过实例级覆盖配置，且无编译错误。

**验证门**：grep `PksConfig {` 全仓 → 仅 `override.rs:51` 一处完整构造（`Default` 实现逐字段初始化不依赖 `apply`）。

**影响面**：🟡 低。当前字段集稳定，但属于"隐式不变量"类别（category 9 注释欺骗的变体）。

**修复方向**：方案 A（推荐）—— 用宏生成 `ConfigOverride` 字段 + `apply` 体，确保编译期同步；方案 B —— 在 `apply` 末尾加 `#[deny(unfulfilled_lint_expectations)]` 或测试断言 `std::mem::size_of::<ConfigOverride>()` 与字段数匹配。

---

### 🟡-2 `apply_*_env` 函数族样板重复，可宏化

**file:line**: `env_override.rs:82-285`（7 个函数，共 ~200 行）

```rust
fn apply_bitcask_env<R: EnvReader>(cfg: &mut BitcaskConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "bitcask", "region_size_mb")? { cfg.region_size_mb = v; }
    if let Some(v) = read_env::<_, R>(env, "bitcask", "flush_interval_ms")? { cfg.flush_interval_ms = v; }
    // ... 每字段 3 行
}
```

**现象**：每个子配置函数重复"读 env → 赋值"模式，仅 section/field/类型不同。

**影响面**：🟡 低。维护性issue，不影响运行时正确性。

**修复方向**：用宏 `apply_env_fields!(cfg, env, "section", [(field, type), ...])` 生成。

---

### 🟡-3 `hierarchy.load_binary` 读路径无 fsync

**file:line**: `hierarchy.rs:81-85`

```rust
pub fn load_binary<P: AsRef<Path>>(path: P) -> PksResult<Self> {
    let bytes = std::fs::read(path.as_ref())?;  // 无 O_SYNC / read_with_fsync
    let hierarchy: ConfigHierarchy = pks_codec::deserialize(&bytes)?;
    Ok(hierarchy)
}
```

**现象**：`std::fs::read` 不保证数据已落盘。若 `save_binary` 的 rename 后、父目录 fsync 前发生崩溃，`load_binary` 可能读到空文件或旧文件。

**验证门**：`save_binary` 使用 `pks_atomic_write`（tmp→fsync→rename），Linux/Windows 上 rename 是原子操作。极端时间窗口：rename 后、父目录 fsync 前崩溃 → 新文件存在但可能丢失（父目录未更新）。实际概率极低。

**影响面**：🟡 理论风险。配置丢失 → 启动回退默认值，不涉及数据损坏。

**修复方向**：若需严格保证，可在 `load_binary` 失败时回退到 `global` 默认配置 + 日志告警。

---

## 4. 系统性观察

1. **config/ 模块已完整覆盖**：本报告补齐后，`src/config/` 全部 7 个生产文件（mod.rs/cluster.rs/env_override.rs/hierarchy.rs/merge.rs/override.rs/override_types.rs）均已审核。
2. **`PksConfig` 字段演化受 `ConfigOverride` 隐性约束**：当前 12 个字段中，7 个可覆盖（bitcask/hnsw/bm25/semantic_cache/learning/security/plugins）、5 个不可覆盖（version/embed/audit/cluster/storage）。若需动态化（如运行时切换 cluster 模式），需修改 `apply` 硬编码逻辑。

---

## 5. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟡-1 ConfigOverride::apply 硬编码 | 低 | 中（宏化 + 全量测试） | 中 | 确认所有覆盖场景 |
| 🟡-2 apply_*_env 样板重复 | 低 | 低（宏化 30 分钟） | 低 | 无 |
| 🟡-3 load_binary 无 fsync | 低 | 低（加注释或回退逻辑） | 低 | 评估是否需要严格保证 |

---

## 6. 反证尝试记录

| 结论 | file:line | 反证动作 | 结果 |
|------|-----------|----------|------|
| 无 🔴 | `env_override.rs:40-60` | grep `apply_env_overrides` 调用点 → 仅 `PksConfig::load` | 反证成功，仅入口调用 |
| 无 🔴 | `hierarchy.rs:52-62` | `get()` 返回 `PksConfig` clone，无 interior mutability | 反证成功，纯函数 |
| 🟡-1 | `override.rs:50-96` vs `mod.rs:34-58` | `PksConfig` 实际 12 字段；`apply` 显式写死 12 行；`ConfigOverride` 仅 8 字段（7 子配置 Override + embed）。硬编码维护风险成立，但原报告"14 字段/10 可覆盖"数字错误。 | 反证失败 → 保留（修正数字） |
| 🟡-2 | `env_override.rs:82-285` | grep `fn apply_.*_env` → 7 处（bitcask/hnsw/bm25/semantic_cache/security/learning/plugin），非报告声称的 6 处。 | 反证失败 → 保留（修正数字） |
| 🟡-3 | `hierarchy.rs:81-85` | `pks_atomic_write` 使用 tmp→sync→rename→sync_parent（`io_util.rs:41-56`），rename 后确实紧跟父目录 fsync，窗口极小。 | 反证部分成功 → 窗口存在但已最小化 |

---

## 7. AUDIT-SOP 快速核查

```
[✓] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块无数据修改（纯配置读写）

[✓] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> save_binary 有 fsync；load_binary 无（🟡-3）

[✓] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路

[✓] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[✓] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[✓] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[✓] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 三文件均有生产调用方

[✓] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> env_override.rs 注释"铁律 20"与 apply_env_overrides 调用链一致
```
