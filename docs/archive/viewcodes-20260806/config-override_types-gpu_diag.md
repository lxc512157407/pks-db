# config/override_types + storage/gpu_diag 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/config/override_types.rs`（137 行）+ `src/storage/gpu_diag.rs`（187 行）
> 基线：master @ 2a0f4de6
> 方法：逐文件精读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `src/config/override_types.rs`（137 行）— 配置覆盖层的数据结构定义（8 个 `*ConfigOverride` struct）
- `src/storage/gpu_diag.rs`（187 行）— GPU 流水线正确性诊断测试（`#[cfg(feature = "gpu")]`，全部 `#[ignore]`）

**没审什么**：无（两文件均为独立小模块）。

**前置说明**：audit-reports/10-config.md 覆盖了 `config/` 主模块但未提及 `override_types.rs`；audit-reports/26-gpu.md 覆盖了 GPU 主模块但未提及 `gpu_diag.rs`。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

### 1.1 override_types.rs

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `BitcaskConfigOverride` | `override_types.rs:16-38` | 7 字段覆盖 bitcask 核心参数（region_size/gc/flush/buffer/encryption/compression） |
| `HnswConfigOverride` | `override_types.rs:41-61` | 10 字段覆盖 HNSW 全参数（m/m0/ef/level_mult/metric/dim/pq/patience） |
| `Bm25ConfigOverride` | `override_types.rs:64-74` | 4 字段覆盖 BM25 核心参数（k1/b/delta/variant） |
| `SemanticCacheConfigOverride` | `override_types.rs:77-97` | 9 字段覆盖语义缓存全参数（similarity/ttl/learning/epsilon/reward/metric） |
| `LearningConfigOverride` | `override_types.rs:100-112` | 5 字段覆盖自学习全路径（unified/litune/transql/gnn/cache） |
| `SecurityConfigOverride` | `override_types.rs:115-123` | 3 字段覆盖安全核心（tls/actuate_whitelist/key_zeroize） |
| `PluginConfigOverride` | `override_types.rs:126-136` | 4 字段覆盖插件开关（dsqp/bitcask/pax/crypto） |
| 全部 `#[serde(default)]` | `override_types.rs:18-136` | Option<T> 字段缺省为 None，符合"未设置"语义 |

### 1.2 gpu_diag.rs

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `#[cfg(feature = "gpu")]` | `gpu_diag.rs:2` | 测试代码不污染默认编译 |
| 全部 `#[ignore]` | `gpu_diag.rs:33,55,65,91,109,133,155,177` | GPU 硬件依赖测试，CI 不强制运行 |
| `cpu_l2` 参考实现 | `gpu_diag.rs:7-20` | 逐元素 sqrt((a-b)^2) 求和，数学正确 |

---

## 2. 必须修（🔴）

**无。** 两文件均为数据结构定义 / 测试代码，无直接数据写入面、无持久化、无网络 IO、无可达数据安全风险。

---

## 3. 应该修（🟠）

### 🟠-1 — `override_types.rs` 中 `BitcaskConfigOverride.crypto_provider` 为 `Option<String>` 无白名单校验

**位置**：`override_types.rs:34`

```rust
pub crypto_provider: Option<String>,
```

**现象**：`crypto_provider` 是用户可配置的字符串，但 `override_types.rs` 是纯数据结构，不做校验。校验责任落在 `config/merge.rs` 或 `crypto_guard/guard.rs`。

grep 确认：
- `config/merge.rs` 仅做字段级 merge（`self.crypto_provider.clone().unwrap_or_else(|| base.crypto_provider.clone())`），无白名单
- `crypto_guard/guard.rs` 通过 `CryptoProvider::from_name(name: &str)` 解析，内部 match 仅接受 `"aes256-gcm"` / `"sm4-gcm"` 等已知值，未知值返回 `Err`

**验证门**：
- 🔍 `grep -rn "crypto_provider" src/` → `override_types.rs:34` + `merge.rs` + `crypto_guard/guard.rs`
- 🔍 `crypto_guard/guard.rs` 确认 `from_name` 对未知值返回 `Err`

**结论**：当前**不构成漏洞**——`CryptoProvider::from_name` 已做白名单校验。但风险在于：如果未来新增 `CryptoProvider` 变体，`override_types.rs` 的注释未提示需要在 `merge` 层同步更新白名单逻辑。属于架构卫生问题，非紧急 bug。

**修复方向**：
- 选项 A（推荐）：在 `override_types.rs` 加注释 `/// 仅接受 CryptoProvider::from_name() 识别的值`，明确校验责任归属
- 选项 B：在 `merge.rs` 加运行时校验（`CryptoProvider::from_name(&v).ok()` 拒绝未知值提前报错）

---

## 4. 可以修（🟡）

### 🟡-1 — `gpu_diag.rs` 全部测试 `#[ignore]`，生产环境无任何验证保障

**位置**：`gpu_diag.rs:33,55,65,91,109,133,155,177`

**现象**：8 个 GPU 正确性测试全部标记 `#[ignore]`，意味着：
- `cargo test` 永远不会运行它们
- GPU 代码路径（`batch_distance_l2_pipelined` / `batch_distance_cosine`）的正确性依赖人工审查或专项测试

**影响面**：低。GPU 模块有独立的 `gpu_pipeline_tests`（不 ignore），但 `gpu_diag` 作为补充验证渠道形同虚设。

---

## 5. 系统性观察

### 5.1 override_types.rs 与 merge.rs 的职责分工

| 层 | 文件 | 职责 | 校验 |
|----|------|------|------|
| 数据结构 | `override_types.rs` | Option<T> 精确表达"设置/未设置" | 无（纯数据） |
| 应用逻辑 | `override.rs` + `merge.rs` | `apply()` 宏生成字段级 merge | Some→覆盖, None→保留 |
| 语义校验 | 各领域模块（如 `crypto_guard`） | 值合法性白名单 | `CryptoProvider::from_name` |

三层分工清晰，`override_types.rs` 本身无逻辑无需校验。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 crypto_provider 白名单归属注释 | 中 | < 10 分钟 | 低（文档性质） | 无 |
| 🟡-1 gpu_diag 测试全部 ignore | 低 | ~30 分钟（移除 ignore + CI 条件运行） | 低（GPU 硬件依赖） | GPU CI 节点 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `override_types.rs:34` | grep `CryptoProvider::from_name` 实现 → match 白名单完整 | **反证成功** → 当前有白名单，风险仅为文档缺失 |
| 🟡-1 | `gpu_diag.rs:33-187` | 逐行确认 8 个 test 均有 `#[ignore]` | **反证成功** → 确实全部跳过 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块无数据修改，不适用

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路，不适用

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> gpu_diag.rs 全部 #[ignore]，但属于"有意图跳过"非死代码

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> override_types.rs 无 SQL/路径拼接；gpu_diag.rs 无用户输入

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> override_types.rs:3-7 注释与宏生成 apply() 一致；gpu_diag.rs 注释与 #[ignore] 一致

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
