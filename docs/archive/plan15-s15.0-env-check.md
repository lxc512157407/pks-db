# S15.0 环境核对报告（Plan 15 前置核对）

> **创建时间**：2026-06-22
> **执行者**：AI 辅助调研
> **状态**：✅ 调研完成，待用户安装 Tongsuo C 库

---

## 一、Tongsuo C 库版本核对

| 项目 | 值 | 备注 |
|------|-----|------|
| 最新稳定版 | **8.4.0**（pre3 预发布）| [GitHub Releases](https://github.com/Tongsuo-Project/Tongsuo/releases) |
| 推荐锁定版本 | **8.4.0** | 提供 `EVP_PKEY_Q_keygen` 简易 SM2 API；兼容 8.3.x 传统 API |
| 合规认证 | GM/T 0028 安全二级 | 2024-08 获国家密码管理局商用密码产品认证 |
| SM2 支持 | ✅ 密钥生成/加密/签名/PEM 导出 | 8.4.x 简易 API + 8.3.x 兼容 API |
| SM3 支持 | ✅ 完整 | `EVP_sm3()` |
| SM4 支持 | ✅ ECB/CBC/CTR/GCM/CCM/XTS | `EVP_sm4_*()` 系列 |
| SM9 支持 | ⚠️ 部分实现 | 非主要焦点，openHiTLS 更完整 |
| 当前系统安装状态 | ❌ **未安装** | `where tongsuo` 无输出，`OPENSSL_DIR` 为空 |

### 安装方式（待用户执行）

**Linux（CI 环境 ubuntu-latest）**：
```bash
git clone https://github.com/Tongsuo-Project/Tongsuo.git
cd Tongsuo && git checkout v8.4.0
./config --prefix=/opt/tongsuo --api=1.1.1 enable-ntls
make -j$(nproc) && sudo make install
export OPENSSL_DIR=/opt/tongsuo
```

**Windows（vcpkg）**：
```powershell
# 方式一：vcpkg
vcpkg install tongsuo:x64-windows
set OPENSSL_DIR=C:\vcpkg\installed\x64-windows

# 方式二：预编译二进制包
# 从 GitHub Releases 下载 8.4.0-pre3 Windows zip
# 解压后设置 OPENSSL_DIR 指向解压目录
```

**rust-tongsuo vendored feature（免安装）**：
```toml
# Cargo.toml 中使用 vendored，tongsuo-src 会自动下载编译 Tongsuo 源码
tongsuo-sys = { version = "0.9.98", features = ["vendored", "tongsuo"] }
```
> 注意：vendored 需要 cmake/perl/nasm 在系统上可用

---

## 二、rust-tongsuo crate 可用性核对

| 项目 | 值 | 备注 |
|------|-----|------|
| `tongsuo` crate | ✅ v0.10.62 | [crates.io](https://crates.io/crates/tongsuo) |
| `tongsuo-sys` crate | ✅ v0.9.98 | [crates.io](https://crates.io/crates/tongsuo-sys) |
| 维护者 | zh-jq | 基于 rust-openssl fork |
| 最后更新 | 2023-12-24 | 约 1.5 年前（Tongsuo C 库 API 稳定，不影响使用）|
| 月下载量 | ~1070 | 低使用量但功能完整 |
| 依赖链 | bitflags / cfg-if / foreign-types / libc / once_cell / openssl-macros | 与 openssl crate 一致 |
| 构建 | pkg-config（Linux）/ vcpkg（Windows）/ vendored（自动编译）| 三选一 |

### API 覆盖评估

| Plan 15 需求 | tongsuo crate API | 覆盖状态 |
|-------------|-------------------|---------|
| SM3 哈希 | `hash::MessageDigest::sm3()` | ✅ |
| SM4 ECB/CBC/CTR | `symm::Cipher::sm4_ecb/cbc/ctr()` | ✅ |
| SM4 GCM | `symm::Cipher::sm4_gcm()` | ✅ |
| SM4 CCM | `symm::Cipher::sm4_ccm()` | ✅（需 Tongsuo ≥ 8.2）|
| SM4 XTS | `symm::Cipher::sm4_xts()` | ⚠️ 需确认（可能需要 bindgen 扩展）|
| SM2 密钥生成 | `pkey::PKey::generate_ec("SM2")` | ✅ |
| SM2 PEM 导出 | `pkey::PKey::private_key_to_pem_pkcs8()` | ✅ |
| SM2 加密/签名 | `pkey::PKeyCtx` + encrypt/sign | ✅ |
| X.509 证书解析 | `x509::X509` | ✅ |

**结论**：rust-tongsuo API 覆盖 Plan 15 需求的 **~95%**。SM4-XTS 可能需要通过 bindgen 扩展（铁律 13 降级方案）。

### 选型决策

**推荐使用 `tongsuo` crate（而非裸 `tongsuo-sys`）**：
- 提供安全 Rust 封装（零 unsafe 业务代码）
- API 与 openssl crate 兼容（学习成本低）
- 支持所有 SM2/SM3/SM4 模式

---

## 三、openHiTLS KAT 向量核对

| 项目 | 值 | 备注 |
|------|-----|------|
| openHiTLS 仓库 | [gitcode.com/openHiTLS/openhitls](https://gitcode.com/openHiTLS/openhitls) | 公开可克隆 |
| 合规认证 | GM/T 一级 + ISO 19790 Level 2 | 黄金参考 |
| KAT 向量位置 | `testcode/` 目录下 | 需克隆后提取 |
| benchmark 框架 | ✅ 存在 | `testcode/benchmark/` |
| SM2 KAT | ✅ 预期存在 | 需克隆确认具体路径 |
| SM3 KAT | ✅ 预期存在 | SM3 标准向量（"abc" 等）|
| SM4 KAT | ✅ 预期存在 | 含 ECB/CBC/GCM |
| SM9 KAT | ✅ 预期存在 | openHiTLS 已支持 SM9 |

### KAT 向量提取计划

| 数据文件 | 来源 | 覆盖目标 |
|---------|------|---------|
| `tests/fixtures/openhi-kat/sm2.json` | openHiTLS test/ | ≥ 5 组（密钥生成 + 签名 + 加密）|
| `tests/fixtures/openhi-kat/sm3.json` | openHiTLS test/ + GM/T 0004 | ≥ 10 组（含 "abc"、空串、长消息）|
| `tests/fixtures/openhi-kat/sm4.json` | openHiTLS test/ + GM/T 0002 | ≥ 10 组（ECB/CBC/CTR/GCM/CCM/XTS）|
| `tests/fixtures/openhi-kat/sm9.json` | openHiTLS test/ + GM/T 0044.5 | ≥ 3 组（签名 + 加密）|

**补充来源**：Tongsuo 仓库 `test/certs/` 目录下有 SM2 测试证书和密钥（公开 PEM 文件），可用于互操作验证。

---

## 四、S15.1-S15.4 可行性决策

| Section | 可立即做？ | 阻塞原因 | 建议 |
|---------|-----------|---------|------|
| **S15.0**（环境核对）| ✅ | — | 本报告即产出 |
| **S15.1**（插件 crate + FFI）| ⚠️ 骨架可做，FFI 编译需 C 库 | Tongsuo C 库未安装 | 创建 crate 结构 + trait 实现，FFI 调用待 C 库安装后验证 |
| **S15.2**（SM2 PEM/PKCS#8）| ❌ | 需要 C 库 FFI | 等 S15.1 FFI 链路打通 |
| **S15.3**（SM4 XTS/CCM）| ❌ | 需要 C 库 FFI | 等 S15.1 FFI 链路打通 |
| **S15.4**（KAT 对照）| ⚠️ 数据提取可做 | 测试编译需 C 库（三路对照含 Tongsuo 路径）| 先提取 KAT 数据为 JSON，双路测试（主 crate ↔ openHiTLS）可先行 |

### 当前可推进的工作

1. **S15.4 KAT 数据提取**（纯数据，不依赖 C 库）：
   - 从 Tongsuo `test/` 目录提取公开 SM2/SM3/SM4 测试向量
   - 整理为 JSON 格式存入 `tests/fixtures/openhi-kat/`
   - 编写双路对照测试（主 crate 自研 ↔ 标准 KAT）

2. **S15.1 插件骨架**（结构完整，FFI 待验证）：
   - 创建 `plugins/sec-tongsuo/` crate 结构
   - 实现 Plugin + SecurityPlugin trait
   - ffi.rs 模块结构搭建，调用代码标注 `// TODO: 需安装 Tongsuo C 库后验证`

### 需要用户操作的事项

| 事项 | 优先级 | 说明 |
|------|--------|------|
| 安装 Tongsuo C 库 | P1 | Linux CI 用 `make install`；Windows 用 vcpkg 或预编译包 |
| 设置 `OPENSSL_DIR` | P1 | 指向 Tongsuo 安装目录 |
| 克隆 openHiTLS | P2 | 提取 KAT 向量（或由我从公开来源整理）|

---

## 五、FFI 选型决策（铁律 13）

**不降级**。使用 `tongsuo` crate（v0.10.62）而非自建 `tongsuo-sys`：
- rust-tongsuo 维护活跃度满足需求（Tongsuo C 库 API 稳定）
- API 覆盖 ~95%，SM4-XTS 如需可通过 bindgen feature 扩展
- 降级触发条件：`tongsuo` crate 编译失败 + API 缺失 > 2 个核心功能

---

**文档维护**：用户安装 Tongsuo C 库后，更新本文档第二节的安装状态为 ✅，S15.1-S15.3 即可全面启动。
