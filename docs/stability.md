# API 稳定性与 SemVer 策略

> **本文档定义 PKS-DB 从 0.x 到 1.0+ 的 API 稳定性承诺。**
>
> 一旦发布 1.0.0，以下规则对**所有标记为 Stable 的公开 API** 生效。

---

## 1. 版本号语义（Semantic Versioning 2.0.0）

PKS-DB 遵循 [SemVer 2.0.0](https://semver.org/lang/zh-CN/)：

```
MAJOR.MINOR.PATCH
```

| 版本段 | 递增条件 | 示例 |
|:---|:---|:---|
| **MAJOR** | 不兼容的 API 变更（删除/重命名/签名变更公开 API） | `1.0.0` → `2.0.0` |
| **MINOR** | 向后兼容的功能新增（新 API / 新 feature） | `1.0.0` → `1.1.0` |
| **PATCH** | 向后兼容的缺陷修复（bug fix / 性能优化 / 文档） | `1.1.0` → `1.1.1` |

### 0.x 阶段特殊规则

在 `0.x.y` 阶段（当前 `0.x`），**任何 MINOR 版本都可能包含不兼容变更**。这是 SemVer 对 0.x 的官方约定：

> "主版本号零 (0.y.z) 用于初始开发。任何内容都可能随时更改。此公共 API 不应被视为稳定。"

因此：
- `0.6.0` → `0.7.0`：**允许**破坏性变更（但我们尽量通过废弃迁移路径减少冲击）
- `0.6.0` → `0.6.1`：**仅** bug fix / 性能优化，不改变 API

### 从 0.x 到 1.0 的路径

1.0.0 发布意味着**核心公开 API 冻结**。触发 1.0 的条件：
- `PksDb` / `DsqpRequest` / `DsqpResponse` / `PksError` / `PksResult` 签名稳定 ≥ 1 个 MINOR 周期
- C ABI（FFI 层）签名稳定
- `cargo-semver-checks` CI 连续通过
- 至少 1 次第三方安全审计完成

---

## 2. API 稳定性分级

PKS-DB 公开 API 分为三个稳定性层级：

### Stable（稳定）

**承诺**：1.0.0 后，仅在 MAJOR 版本升级时才允许不兼容变更。

| API | 位置 | 说明 |
|:---|:---|:---|
| `PksDb` | `engine::PksDb` | 数据库主入口（open/open_memory/execute/create_table） |
| `PksError` / `PksResult` | `error::*` | 错误类型与 Result 别名 |
| `DsqpRequest` / `DsqpResponse` / `DsqpOperation` | `protocol::*` | DSQP 协议请求/响应结构 |
| `EntityDef` / `FieldDef` / `FieldType` | `entity::*` | Schema 定义结构 |
| `PKS_DB_VERSION` | `lib.rs` | 版本号常量 |
| `memory_db()` | `lib.rs` | 内存库便捷构造 |
| C ABI 函数 | `lib.rs` / `ffi.rs` | `pks_db_open` / `pks_db_execute` / `pks_db_close` / `dsqp_init` / `dsqp_execute` |

### Beta（测试中）

**承诺**：API 签名可能在小版本间调整，但至少提前 1 个 MINOR 版本废弃旧签名。

| API | 位置 | 说明 |
|:---|:---|:---|
| 插件 trait (`Plugin` / `PluginRegistry`) | `plugin::*` | 插件化架构仍在演进（Plan 18） |
| HTTP Server API | `mcp::http` | HTTP 服务接口（`http-server` feature） |
| 远程嵌入 API | `remote-embed` feature | 远程向量嵌入 |
| 事务 API | `executor` 事务相关 | Saga 事务仍在迭代 |

### Internal（内部）

**承诺**：随时可能变更，不提供任何稳定性保证。

| API | 说明 |
|:---|:---|
| `pub(crate)` 项 | 仅 crate 内部可见 |
| `#[doc(hidden)] pub` 项 | 实现细节，不对外暴露 |
| `storage::*` 内部模块 | 存储引擎内部实现（Bitcask/PAX） |
| `crypto::*` 内部模块 | 密码学算法内部实现 |

---

## 3. 废弃策略（Deprecation Policy）

当需要移除或变更 Stable API 时：

1. **提前通知**：在对应 MINOR 版本中将旧 API 标记 `#[deprecated]`，并附迁移说明
2. **保留 2 个 MINOR 周期**：被废弃的 API 在此后至少 2 个 MINOR 版本中保持可用
3. **CI 强制提醒**：`#[deprecated]` 属性触发 clippy warning，CI 不阻断但会持续提醒
4. **最终移除**：在 MAJOR 版本升级时移除

示例：
```rust
// 1.0.0 — 原始 API
pub fn old_api() -> Result { ... }

// 1.1.0 — 标记废弃
#[deprecated(
    since = "1.1.0",
    note = "使用 new_api() 替代，old_api() 将在 2.0.0 移除"
)]
pub fn old_api() -> Result { ... }
pub fn new_api() -> Result { ... }

// 2.0.0 — 移除
// old_api() 已删除
```

---

## 4. CI 自动化保障（铁律 18）

### cargo-semver-checks

每次 PR 自动运行 [`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks)，检测：
- 公开 API 签名变更（参数/返回值/泛型约束）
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

## 5. 兼容性范围

### 保证兼容的

- Rust MSRV（Minimum Supported Rust Version）：在 `rust-toolchain.toml` 中声明，MINOR 版本不提升 MSRV
- Cargo feature flags：已发布的 feature 不会在 MINOR 版本中移除
- 序列化格式：Bitcask/PAX 磁盘格式向后兼容（新版本可读旧版本数据文件）

### 不保证兼容的

- 内部实现细节（即使标记为 `pub`，只要在 Internal 层级）
- benchmark 结果（性能优化可能导致特定场景性能变化）
- 第三方依赖的内部行为

---

## 6. 安全补丁策略

安全漏洞修复（CVE / RUSTSEC）按以下策略发布：

| 严重性 | 发布方式 | 兼容性 |
|:---|:---|:---|
| Critical (RCE / 数据泄露) | 紧急 PATCH 版本 | 保证 API 兼容 |
| High (逻辑漏洞) | PATCH 版本 | 保证 API 兼容 |
| Medium / Low | 下一个常规版本 | 保证 API 兼容 |

安全补丁**绝不**包含 API 破坏性变更。

---

## 7. 变更日志要求

所有 API 变更必须在 `CHANGELOG.md` 中记录：

```markdown
## [1.2.0] - 2026-XX-XX

### Added
- `PksDb::batch_query()` — 批量查询 API（Stable）

### Changed
- `PksDb::execute()` 返回类型增加 `DsqpResponse::warnings` 字段（向后兼容，可选字段）

### Deprecated
- `PksDb::old_search()` — 废弃，使用 `PksDb::hybrid_search()` 替代

### Removed
- 无

### Security
- 修复 SM4-GCM nonce 重用风险 (CVE-XXXX-XXXX)
```
