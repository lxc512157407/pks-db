# cov_r9_cache + cli/main + config/cluster + config/merge + config/subconfigs 模块审核报告

**日期**: 2026-08-07  
**审核者**: ZCode  
**基线 commit**: `master`（2a0f4de6）  
**范围**:
- `src/cache/cov_r9_cache.rs`（156 行）— 第9轮 Cache 层回归测试
- `src/cli/main.rs`（7 行）— pks-cli 二进制入口
- `src/config/cluster.rs`（134 行）— `[cluster]` TOML 配置段
- `src/config/merge.rs`（16 行）— PksConfig 默认值填充
- `src/config/subconfigs.rs`（382 行）— 所有子配置结构体定义

**排除**：`src/cli/mod.rs` 已在 `docs/audit-reports/10-config-consistency-execution-cli.md` 完整覆盖，不重复审核。

**核验方式**: 逐文件 Read + grep 确认 audit-reports 覆盖状态

---

## 0. 范围与基线

| 文件 | 行数 | 职责 | 关键类型 |
|------|------|------|----------|
| `cov_r9_cache.rs` | 156 | 指纹/CacheManager/TTL/Row/CompactValue 回归测试 | 20+ #[test] |
| `cli/main.rs` | 7 | pks-cli 二进制入口，薄包装 | `main()` |
| `config/cluster.rs` | 134 | 集群部署配置（coupled/disaggregated） | `ClusterConfigSection`、`NodeConfigEntry` |
| `config/merge.rs` | 16 | PksConfig 默认值填充（仅 version） | `fill_defaults()` |
| `config/subconfigs.rs` | 382 | 所有子配置结构体（Bitcask/HNSW/BM25/SemanticCache/Learning/Security/Plugin/Audit/Storage） | 10+ config structs |

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `cli/main.rs` 薄包装 | `cli/main.rs:5-7` | 7 行，逻辑全在 lib，便于集成测试 |
| `ClusterConfigSection::to_cluster_config` 地址解析容错 | `cluster.rs:80-91` | `rpc_addr.parse()` 失败 → tracing::warn + continue，不 panic |
| `internal_addr` 自动派生 | `cluster.rs:96-101` | `rpc_addr.port() + 1`，用户只需配一个端口 |
| `fill_defaults` 最小化 | `merge.rs:12-16` | 仅补 version（子配置靠 `#[serde(default)]` 自动填充） |
| `AuditConfig` 废弃字段标记 | `subconfigs.rs:267-271` | `#[deprecated(note = "...")]` 正确标记 dir 和 fsync_interval_secs |
| `BitcaskConfig` 字段类型安全 | `subconfigs.rs:14-46` | 全部 `u64`/`usize`，无 `u32` 溢出风险（注释 S1.23 说明） |
| `ObjectStoreConfig` 凭据不硬编码 | `subconfigs.rs:320-326` | access_key/secret_key 注释建议走环境变量/IAM role |

---

## 2. 必须修（🔴）

**无。** 本批模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1：`cluster.rs` `NodeConfigEntry` 结构体缩进误导

**位置**：`cluster.rs:54-63`

```rust
impl ClusterConfigSection {
    ...
}  // ← 这里 impl 结束

    /// 单个节点配置项
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
    pub struct NodeConfigEntry {  // ← 缩进像在 impl 内，实际是 top-level
```

`NodeConfigEntry` 是 top-level struct（不是 `ClusterConfigSection` 的关联类型），但缩进与前面的 `impl ClusterConfigSection` 块相同，**视觉上暗示它是 impl 内部定义**。

**影响面**：🟡 低。代码行为完全正确（Rust 不 care 缩进），但维护者可能误以为 `NodeConfigEntry` 是关联类型而尝试 `ClusterConfigSection::NodeConfigEntry` 访问，编译报错后才能发现。

**修复方向**：将 `NodeConfigEntry` 移到 `ClusterConfigSection` 定义之后、`impl ClusterConfigSection` 之前，顶格书写。

---

## 4. 可以修（🟡）

### 🟡-1：`cov_r9_cache.rs` 全局静态 CacheManager 跨测试共享状态

**位置**：`cov_r9_cache.rs:11-12`

```rust
static RC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
```

所有 20 个测试共享同一个 `CacheManager` 实例。测试 `test_cache_clear_smoke`（`:121-123`）调 `clear()` 会清空其他测试可能依赖的缓存条目。

**影响面**：🟡 低。当前测试是独立的 smoke test，不依赖跨测试缓存一致性。但若未来添加有状态的缓存测试（如验证 TTL 失效），全局共享会引入隐式依赖。

**修复方向**：无需修复。当前测试集是" correctness smoke test"非"行为隔离 test"。

### 🟡-2：`subconfigs.rs` `HnswConfig::level_mult` 浮点默认值精度

**位置**：`subconfigs.rs:93`

```rust
level_mult: 1.0 / (16.0f64).ln(),
```

`16.0f64.ln()` = `2.772588722239781`，`1.0 / 2.772588722239781` = `0.360674...`

HNSW 论文推荐 `1/ln(M)` 其中 M 是每层最大邻居数（此处 M=16）。计算正确，但 f64 精度在极端 M 值下可能引入微小偏差。当前 M=16 无问题。

**影响面**：🟡 理论级。不影响实际效果。

---

## 5. 系统性观察

### 观察 1：配置模块架构清晰，serde default 覆盖完整

所有子配置都正确使用 `#[serde(default)]`，使得 `fill_defaults` 只需处理顶层 version（`merge.rs`）。这是 Rust 配置系统的推荐模式。

### 观察 2：废弃字段通过 `#[deprecated]` 而非删除来保持向后兼容

`subconfigs.rs:267-271` 对 `AuditConfig.dir` 和 `fsync_interval_secs` 标记 `#[deprecated]`。这允许旧 TOML 配置继续工作（不会报错），同时编译器对新代码引用发出警告。比硬删除更安全。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|---------|------|
| 🟠-1 | `cluster.rs:54-63` | Read 确认 NodeConfigEntry 是 top-level struct（无 impl 包裹），但缩进与上方 impl 块相同 | 推翻失败 → 保留 |
| 🟡-1 | `cov_r9_cache.rs:11-12` | grep 测试函数体确认所有测试仅用 CacheManager 做 smoke test（clear/stats/insert），无跨测试状态依赖 | 推翻失败 → 保留 |
| 🟡-2 | `subconfigs.rs:93` | 手动计算 1/ln(16) 确认 f64 精度足够 | 推翻失败 → 保留 |
