# API 稳定性承诺（API Stability）

> **本文档定义 PKS-DB 的公开 API 稳定性等级、SemVer 承诺与破坏性变更迁移指南。**
>
> 关联文档：[stability.md](stability.md)（SemVer 与废弃策略细节）、[changelog.md](changelog.md)（版本变更记录）。

---

## 1. 版本号语义（Semantic Versioning 2.0.0）

PKS-DB 遵循 [SemVer 2.0.0](https://semver.org/lang/zh-CN/) 规则：

```
MAJOR.MINOR.PATCH
```

| 版本段 | 递增条件 | 示例 |
|:---|:---|:---|
| **MAJOR** | 不兼容的 API 变更（删除/重命名/变更公开 API 签名） | `1.0.0` → `2.0.0` |
| **MINOR** | 向后兼容的功能新增（新 API / 新 feature） | `1.0.0` → `1.1.0` |
| **PATCH** | 向后兼容的缺陷修复（bug fix / 性能优化 / 文档） | `1.1.0` → `1.1.1` |

---

## 2. 当前 0.x 阶段的稳定性承诺

当前版本 `0.8.3`（见 `Cargo.toml`）。在 `0.y.z` 阶段，SemVer 2.0 官方约定如下：

> "主版本号零 (0.y.z) 用于初始开发。任何内容都可能随时更改。此公共 API 不应被视为稳定。"

因此本阶段的具体承诺：

| 变更类型 | `0.6.0` → `0.6.1`（PATCH） | `0.6.0` → `0.7.0`（MINOR） |
|:---|:---|:---|
| bug fix / 性能优化 | ✅ 允许 | ✅ 允许 |
| 新增公开 API | ✅ 允许 | ✅ 允许 |
| 破坏性 API 变更 | ❌ 禁止 | ⚠️ 允许（但提供迁移路径） |

**0.x 阶段的额外保证**（高于 SemVer 最低要求）：

- 标记为 **Stable** 的核心 API（见下文第 3 节），即使在 MINOR 升级时也尽量保持兼容；如必须变更，提前一个版本标记 `#[deprecated]` 并提供迁移路径。
- PATCH 版本（`0.6.0` → `0.6.1`）**绝不**包含任何破坏性 API 变更。
- 磁盘格式（Bitcask / PAX）向后兼容：新版本可读旧版本数据文件。

### 触发 1.0.0 的条件

1.0.0 发布意味着**核心公开 API 冻结**。触发条件：

- `PksDb` / `DsqpRequest` / `DsqpResponse` / `PksError` / `PksResult` 签名稳定 ≥ 1 个 MINOR 周期
- C ABI（FFI 层）签名稳定
- `cargo-semver-checks` CI 连续通过
- 至少 1 次第三方安全审计完成

---

## 3. 公开 API 稳定性分级

PKS-DB 公开 API 分为三个稳定性层级。

### 3.1 Stable（稳定）

**承诺**：1.0.0 后，仅在 MAJOR 版本升级时才允许不兼容变更；0.x 阶段尽量保持兼容。

#### 数据库引擎 API

| API | 模块 | 说明 |
|:---|:---|:---|
| `PksDb` | `engine::PksDb`（`pub use engine::PksDb`） | 数据库主入口：`open_memory` / `open_path` / `execute` / `create_table` |
| `PksError` / `PksResult` | `error::*`（`pub use error::{PksError, PksResult}`） | 错误类型与 `Result` 别名 |
| `memory_db()` | `lib.rs` | 内存库便捷构造 |
| `PKS_DB_VERSION` | `lib.rs` | 版本号常量（`env!("CARGO_PKG_VERSION")`） |

#### DSQP 协议 API

| API | 模块 | 说明 |
|:---|:---|:---|
| `DsqpRequest` | `protocol::request`（`pub use protocol::DsqpRequest`） | DSQP 请求结构 |
| `DsqpResponse` | `protocol::response`（`pub use protocol::DsqpResponse`） | DSQP 响应结构 |
| `DsqpOperation` | `protocol::operation`（`pub use protocol::DsqpOperation`） | 操作类型枚举（select/insert/update/delete 等） |
| `DsqpBatchTransaction` / `DsqpInteractiveTransaction` | `protocol::response_batch` | 事务批次结构 |
| `DsqpError` / `DsqpSuggestion` / `DsqpErrorCode` | `protocol::response_error*` | 错误码与修正建议 |
| `FilterOp` / `parse_filter` | `protocol::filter` | 过滤运算符与解析 |
| `validate_request` / `validate_request_default` | `protocol::validate` | 请求校验 |

#### Entity / Schema API

| API | 模块 | 说明 |
|:---|:---|:---|
| `EntityDef` / `FieldDef` / `FieldType` | `entity::*` | Schema 定义结构 |

#### 国密算法 API（crypto）

| API | 模块 | 说明 |
|:---|:---|:---|
| `Sm2KeyPair` | `crypto::sm2`（`pub use sm2::Sm2KeyPair`） | SM2 密钥对（GB/T 32918 非对称加密 / 数字签名） |
| `Sm3Hash` | `crypto::sm3`（`pub use sm3::Sm3Hash`） | SM3 哈希（GB/T 32905-2016） |
| `Sm4Cipher` | `crypto::sm4`（`pub use sm4::Sm4Cipher`） | SM4 对称加密（GB/T 32907-2016，GCM 模式） |
| `Sm9MasterKey` | `crypto::sm9`（`pub use sm9::Sm9MasterKey`） | SM9 标识密码主密钥（GM/T 0044-2025） |

> **密码学 API 稳定性说明**：国密算法遵循公开国家标准（GB/T 32905 / 32907 / 32918 / GM/T 0044），
> 算法本身不会变更。公开类型（`Sm2KeyPair` / `Sm3Hash` / `Sm4Cipher` / `Sm9MasterKey`）的
> 构造与核心方法签名保持稳定；内部实现（Montgomery 域、pairing 配对）属于 Internal 层级。

#### C ABI（FFI 层）

| API | 位置 | 说明 |
|:---|:---|:---|
| `pks_db_open` / `pks_db_execute` / `pks_db_close` | `ffi.rs` | Handle 模式（推荐） |
| `dsqp_init` / `dsqp_execute` / `dsqp_result_len` / `dsqp_create_table` | `lib.rs` | 遗留单实例模式（向后兼容） |

### 3.2 Beta（测试中）

**承诺**：API 签名可能在小版本间调整，但至少提前 1 个 MINOR 版本废弃旧签名。

| API | 说明 |
|:---|:---|
| 插件 trait（`Plugin` / `PluginRegistry`） | 插件化架构仍在演进（Plan 18） |
| HTTP Server API（`mcp::http`） | HTTP 服务接口（`http-server` feature） |
| 远程嵌入 API | `remote-embed` feature，远程向量嵌入 |
| Saga 事务 API | `executor` 事务相关，仍在迭代 |
| 观测 / 事件订阅（`observe` / `watch`） | AI Agent 事件监听，仍在迭代 |

### 3.3 Internal（内部）

**承诺**：随时可能变更，不提供任何稳定性保证。

---

## 4. 内部 API 标记规则

PKS-DB 使用以下机制区分公开 API 与内部 API：

### 4.1 `pub(crate)` —— 仅 crate 内部可见

标记为 `pub(crate)` 的项仅在本 crate 内部可见，**不会**出现在 `cargo doc` 公开文档中，
外部代码无法引用。这是隐藏实现细节的首选方式。

```rust
// 示例：net_guard 模块仅内部使用
pub(crate) mod net_guard;
```

### 4.2 `#[doc(hidden)]` —— 公开但不暴露文档

对于必须为 `pub`（如跨模块复用、宏展开需要）但不希望外部依赖的项，使用 `#[doc(hidden)]`
标记。这些项**不会**出现在生成的 API 文档中，但仍可被引用（不保证稳定性）。

```rust
/// 内部辅助函数，不对外暴露文档
#[doc(hidden)]
pub fn internal_helper(...) { ... }
```

### 4.3 判定原则

| 情况 | 标记 | 稳定性 |
|:---|:---|:---|
| 外部用户应依赖的 API | `pub` + 文档注释 + Stable/Beta 标注 | 受 SemVer 保护 |
| 仅 crate 内部复用 | `pub(crate)` | 无保证 |
| 必须公开但不鼓励依赖 | `pub` + `#[doc(hidden)]` | 无保证 |
| 实现细节（storage / crypto 内部模块） | 模块内部 `pub`，不重导出 | 无保证 |

> **铁律 11**：外部用户应仅依赖文档中明确列出的 Stable / Beta API。任何 `#[doc(hidden)]`
> 或 `pub(crate)` 项均不受稳定性承诺保护，直接引用可能在任何版本失效。

---

## 5. 破坏性变更迁移指南

### 5.1 废弃流程（Deprecation）

当需要移除或变更 Stable API 时，遵循以下流程：

1. **提前通知**：在对应 MINOR 版本中将旧 API 标记 `#[deprecated]`，并附迁移说明
2. **保留 2 个 MINOR 周期**：被废弃的 API 在此后至少 2 个 MINOR 版本中保持可用
3. **CI 提醒**：`#[deprecated]` 属性触发 clippy warning，持续提醒用户迁移
4. **最终移除**：在 MAJOR 版本升级（或 0.x 阶段的 MINOR 升级）时移除

```rust
// 0.6.0 — 原始 API
pub fn old_api() -> PksResult<()> { ... }

// 0.7.0 — 标记废弃
#[deprecated(
    since = "0.7.0",
    note = "使用 new_api() 替代，old_api() 将在 0.9.0 移除"
)]
pub fn old_api() -> PksResult<()> { ... }
pub fn new_api() -> PksResult<()> { ... }

// 0.9.0 — 移除
// old_api() 已删除
```

### 5.2 常见破坏性变更与迁移

| 变更类型 | 示例 | 迁移方式 |
|:---|:---|:---|
| 函数签名变更（参数/返回值） | `execute(&str)` → `execute(&DsqpRequest)` | 参考 CHANGELOG，更新调用处 |
| 枚举 variant 重命名 | `DsqpOperation::Query` → `Select` | 全局替换枚举值 |
| struct 字段重命名 | `req.table_name` → `req.table` | 更新字段访问 |
| 模块路径调整 | `crypto::sm3::Sm3Hash` → `crypto::Sm3Hash` | 更新 `use` 语句（重导出保持兼容） |
| feature flag 变更 | `metrics` feature 移除 | 移除 `Cargo.toml` 中对应 feature |

### 5.3 迁移检查清单

升级 PKS-DB 版本后若遇到编译错误，按以下步骤排查：

1. **查阅 CHANGELOG**：确认当前版本是否有破坏性变更标注
2. **检查 `#[deprecated]` 警告**：`cargo build` 的 warning 会提示替代 API
3. **运行 `cargo semver-checks`**：检测 API 兼容性差异
4. **参考本文档第 3 节**：确认使用的 API 属于 Stable / Beta / Internal 哪一层级
5. **提交 Issue**：如迁移路径不清晰，在仓库提交 Issue 标注 `migration-help`

---

## 6. CI 自动化保障（铁律 18）

### cargo-semver-checks

每次 PR 自动运行 [`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks)，检测：

- 公开 API 签名变更（参数 / 返回值 / 泛型约束）
- 公开 trait 变更（新增必需方法 / 删除方法）
- 公开类型变更（枚举 variant 增删 / struct 字段增删）

```bash
# 本地预检
cargo semver-checks check-release
```

### 公开 API 文档覆盖

CI 检查所有 `pub` 项是否有 `///` 文档注释（`cargo doc --no-deps` 零 warning）。

### 版本号一致性

CI 检查 `Cargo.toml version` == `CHANGELOG latest` == `PKS_DB_VERSION` 常量。

---

## 7. 兼容性范围

### 保证兼容的

- Rust MSRV：在 `rust-toolchain.toml` 中声明（`stable`），MINOR 版本不提升 MSRV
- Cargo feature flags：已发布的 feature 不会在 MINOR 版本中移除（已废弃的除外，如 `metrics`）
- 序列化格式：Bitcask / PAX 磁盘格式向后兼容（新版本可读旧版本数据文件）
- 国密算法：遵循 GB/T 国家标准，算法行为不会变更

### 不保证兼容的

- 内部实现细节（即使标记为 `pub`，只要在 Internal 层级）
- benchmark 结果（性能优化可能导致特定场景性能变化）
- 第三方依赖的内部行为

---

## 8. 安全补丁策略

安全漏洞修复（CVE / RUSTSEC）按以下策略发布：

| 严重性 | 发布方式 | 兼容性 |
|:---|:---|:---|
| Critical（RCE / 数据泄露） | 紧急 PATCH 版本 | 保证 API 兼容 |
| High（逻辑漏洞） | PATCH 版本 | 保证 API 兼容 |
| Medium / Low | 下一个常规版本 | 保证 API 兼容 |

安全补丁**绝不**包含 API 破坏性变更。

---

## 9. 变更日志要求

所有 API 变更必须在 `CHANGELOG.md` 中记录，使用以下分类：

- **Added**：新增公开 API
- **Changed**：变更已有 API（向后兼容）
- **Deprecated**：标记废弃的 API
- **Removed**：移除的 API（仅 MAJOR 或 0.x MINOR）
- **Security**：安全修复
