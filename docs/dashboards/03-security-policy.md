# 03 — 安全策略配置（Dashboard 缺口）

> ✅ **已实现（2026-08-21 复核关闭）**：`Crypto.tsx` 安全策略 Tab 已落地（tls_min_version/key_zeroize/actuate_whitelist/加密三件套，经 PUT /api/config）。本文转为历史规格参考。**原两个断点已修复**（2026-08-22 复核）：`PUT /api/crypto/sign`·`GET /api/crypto/env` 已路由（plan26 阶段 0.3/0.4 完成）；B 类管控（权限门/变更审计/二次确认）已随 plan26 阶段 1.3/1.4/2d 上线。crypto-gm feature 关闭时整组端点 404、页面提示"编译期决定"（plan26 4.4）。
>
> **优先级**：🟠 P1　|　**对应后端**：`crates/pks-config/src/subconfigs.rs` (`SecurityConfig`) + `crates/pks-bitcask/src/secure_record` + `crates/pks-bitcask/src/crypto_guard`
> **前端现状（2026-08-09 初版）**：`Crypto.tsx` **只读展示**安全信息 + 自检工具，**无配置入口**。

---

## 1. 后端能力

### 1.1 安全段 `[security]`（`subconfigs.rs:210-217`）

| 配置项 | file:line | 类型 | 默认值 | 简述 |
|:---|:---|:---|:---|:---|
| `tls_min_version` | `subconfigs.rs:212` | `String` | `"1.3"` | TLS 最小版本 |
| `actuate_whitelist` | `subconfigs.rs:214` | `String` | `""` | Actuate 白名单（逗号分隔，仅允许字母数字/_-.）|
| `key_zeroize` | `subconfigs.rs:216` | `bool` | `true` | SM2/SM9 私钥零化 |

ENV 覆盖：`PKS_SECURITY_TLS_MIN_VERSION` / `PKS_SECURITY_ACTUATE_WHITELIST` / `PKS_SECURITY_KEY_ZEROIZE`（`env_override.rs:220-248`）。

### 1.2 存储加密 `[bitcask]`（`subconfigs.rs:36-45`）

| 配置项 | file:line | 类型 | 默认值 | 简述 |
|:---|:---|:---|:---|:---|
| `enable_encryption` | `subconfigs.rs:36` | `bool` | `false` | 存储加密开关（SecureRecord 国密套件）|
| `crypto_provider` | `subconfigs.rs:40` | `gmcrypto`/`internal` | `"gmcrypto"` | 加密 provider |
| `enable_compression` | `subconfigs.rs:45` | `bool` | `false` | LZ4 值压缩 |

ENV：`PKS_BITCASK_ENABLE_ENCRYPTION` / `PKS_BITCASK_CRYPTO_PROVIDER` / `PKS_BITCASK_ENABLE_COMPRESSION`（`env_override.rs:82-106`）。

### 1.3 加密凭据（散落 ENV，非 config 系统 — dashboard 无法热配）

| 环境变量 | file:line | 简述 |
|:---|:---|:---|
| `PKSDB_SM9_MASTER_KEY` | `secure_record/gmcrypto_provider.rs:104` | SM9 主密钥（hex）|
| `PKSDB_SM9_USER_ID` | `secure_record/gmcrypto_provider.rs:118` | SM9 用户 ID |
| `PKSDB_SM4_KEY` | `secure_record/provider_utils.rs:26` | SM4 密钥（hex）|
| `PKSDB_CRYPTO_PROVIDER` | `secure_record/selector.rs:84` | crypto provider 选择（默认 gmcrypto）|
| `PKSDB_SECURE_RECORD` | `secure_record/selector.rs:26` | 旧版加密总开关（=1）|
| `PKSDB_SECURE_PAX` | `column_chunk_secure.rs:42` | PAX 列块加密（=1）|
| `PKSDB_CRYPTO_GUARD` | `crypto_guard/guard.rs:120` | CryptoGuard 开关（=1）|
| `PKS_SM9_MASTER_PUBLIC` | `mcp/http.rs:138` | SM9 主公钥（HTTP 验签）|

### 1.4 运行时可调

| 方法 | file:line | 功能 |
|:---|:---|:---|
| `set_sign_enabled` | `crypto_guard/guard.rs:347` | CryptoGuard 签名开关 |

### 1.5 状态查询 API（已实现）

| 端点 | file:line | 功能 |
|:---|:---|:---|
| `GET /api/crypto` | `http.rs:631` | 加密状态 |
| `GET /api/crypto/sm9` | `http.rs:692` | SM9 状态 |

---

## 2. 前端现状

`Crypto.tsx` 现有功能：
- ✅ SM3/SM4/SM2 **自检工具**（计算验证）
- ✅ **只读展示**：SM9 pairing 可用性、密钥零化状态、TLS 最低版本
- ❌ `tls_min_version` / `key_zeroize` / `enable_encryption` / `crypto_provider` **只读，无编辑入口**（要改需绕到 `Config.tsx` 的 security/bitcask 段）
- ❌ 加密凭据（SM9 master key/SM4 key 等）无任何展示或配置指引

---

## 3. 缺口描述

1. **安全策略无配置入口** — TLS 版本、密钥零化、Actuate 白名单只能去通用 Config 编辑器
2. **存储加密开关分散** — `enable_encryption`/`crypto_provider` 在 `[bitcask]` 段，与安全策略分离，用户难找
3. **加密凭据无指引** — 8 个加密相关 ENV 变量，dashboard 完全不提及，用户不知道怎么配密钥
4. **CryptoGuard 签名开关** — `set_sign_enabled` 可运行时切，无 UI

---

## 4. 建议 UI 设计

在 `Crypto.tsx` 页面**新增「安全策略」Tab**（现有自检功能保留为 Tab 1）。

### Tab 2 — 安全策略配置

**区域 1 — 传输安全**
- `tls_min_version` 下拉（1.2 / 1.3）
- 保存 → `PUT /api/config`（`{config: {security: {tls_min_version: "1.3"}}}`）

**区域 2 — 密钥安全**
- `key_zeroize` 开关（SM2/SM9 私钥使用后零化）
- 保存 → `PUT /api/config`

**区域 3 — 存储加密**
- `enable_encryption` 开关（bitcask.enable_encryption）
- `crypto_provider` 下拉（gmcrypto / internal）
- `enable_compression` 开关
- 保存 → `PUT /api/config`（`{config: {bitcask: {...}}}`）

**区域 4 — Actuate 白名单**
- `actuate_whitelist` 文本输入（逗号分隔操作名）
- 保存 → `PUT /api/config`

**区域 5 — 加密凭据指引（只读 + 文档）**
- 表格列出 8 个 ENV 变量（名 / 用途 / 当前是否设置）
- 标注：「凭据为启动期环境变量，无法热改，请在 `pks.toml` 同级环境或 systemd unit 中配置」
- 可选：展示 `GET /api/crypto` 返回的当前 provider 状态

---

## 5. API 对接

```
// 状态读取（已有）
GET /api/crypto      → { sm2/sm3/sm4/sm9 可用性, provider, ... }
GET /api/crypto/sm9  → { pairing 可用, ... }

// 配置修改
PUT /api/config  ← { config: { security: { tls_min_version, key_zeroize, actuate_whitelist },
                                bitcask: { enable_encryption, crypto_provider, enable_compression } },
                      persist: true }
```

---

## 6. 注意事项

- **凭据不可热配**：8 个加密凭据 ENV 是启动期读取，dashboard 只能**展示是否已设置 + 文档指引**，不能提供编辑（安全考虑，密钥不应经 HTTP 传输/回显）。
- **`enable_encryption` 切换风险**：开启/关闭存储加密涉及全量数据重写，不应随意热切——UI 需强风险提示 + 二次确认。
- **crypto-gm feature**：国密 SM2/3/4/9 依赖 Cargo feature `crypto-gm`，关掉时降级为 API Key/SHA256/Passthrough——UI 需探测 feature 状态，降级时隐藏国密选项。
- **CryptoGuard 签名**：`set_sign_enabled` 可运行时切，但需确认是否有对应 HTTP API（当前只在代码内 `set_`，可能需补端点）。
