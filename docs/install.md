# 安装指南

本指南介绍如何在不同平台上安装、编译和运行 PKS-DB。

---

## 📋 系统要求

| 平台 | 最低要求 | 推荐配置 |
|:---|:---|:---|
| **Linux** | Ubuntu 20.04+, CentOS 8+ | Ubuntu 22.04+, 4GB+ RAM |
| **Windows** | Windows 10+ | Windows 11, 8GB+ RAM |
| **macOS** | macOS 11+ | macOS 13+, Apple Silicon |

### 构建依赖

| 工具 | 版本要求 | 说明 |
|:---|:---|:---|
| **Rust** | 1.82+ (Edition 2024) | 必须 |
| **Cargo** | 与 Rust 对应 | Rust 自带 |
| **Git** | 任意 | 克隆源码 |

---

## 🚀 快速安装

### 方式一：源码编译（推荐）

```bash
# 1. 克隆源码
git clone https://gitee.com/lxc.com/pks-db.git
cd pks-db

# 2. 编译（Release 模式）
cargo build --release

# 3. 验证编译结果
ls target/release/
# Linux:   libpks_db.so
# macOS:   libpks_db.dylib
# Windows: pks_db.dll
```

### 方式二：Cargo 直接运行

```bash
# 运行 CLI
cargo run --release -- --help

# 启动 MCP 服务
cargo run --release -- --mcp
```

---

## 📦 平台特定说明

### Linux

```bash
# Ubuntu/Debian 依赖安装
sudo apt update && sudo apt install -y build-essential

# 编译
cargo build --release

# 安装到系统（可选）
sudo cp target/release/libpks_db.so /usr/local/lib/
sudo cp target/release/pks-db /usr/local/bin/
```

### Windows (MSVC)

```powershell
# 安装 Visual Studio Build Tools (含 C++ 工具链)
# 下载：https://visualstudio.microsoft.com/downloads/

# 使用 PowerShell 编译
cargo build --release

# 验证 DLL 存在
Test-Path target\release\pks_db.dll
```

### macOS

```bash
# 安装 Xcode Command Line Tools
xcode-select --install

# 编译（注意：macOS 默认禁用 GPU feature）
cargo build --release

# Apple Silicon 优化编译
RUSTFLAGS="-C target-cpu=native" cargo build --release
```

---

## ⚙️ 编译选项

### Feature 开关

PKS-DB 支持多种编译 feature，按需启用：

| Feature | 说明 | 默认 |
|:---|:---|:---|
| `default` | 基础功能 + GPU | ✅ |
| `gpu` | GPU 加速（Vulkan） | ✅ |
| `http-server` | HTTP MCP 服务 | ❌ |
| `neon` | ARM NEON 向量加速 | ❌ |
| `remote-embed` | 远程 Embedding API 支持 | ❌ |
| `sec-xinchuang` | 信创合规门控 | ❌ |
| `full` | 全部功能启用（`http-server` + `remote-embed` + `sec-xinchuang`） | ❌ |

### 常用编译组合

```bash
# 最小化编译（仅核心功能，无 GPU）
cargo build --release --no-default-features

# 启用 HTTP MCP 服务
cargo build --release --features http-server

# 全部功能（用于生产环境）
cargo build --release --features full

# 信创合规
cargo build --release --features sec-xinchuang
```

### 性能优化编译

```bash
# 针对本机 CPU 优化
RUSTFLAGS="-C target-cpu=native" cargo build --release

# 启用 LTO（链接时优化，编译更慢但运行更快）
# 已在 Cargo.toml 中默认配置，无需额外参数
cargo build --release
```

---

## 🐍 Python SDK 安装

PKS-DB Python SDK **零依赖**，不需要 pip install，只需要编译后的动态库。

```python
# 1. 将编译好的动态库放在 Python 可访问路径
#    Linux: libpks_db.so
#    Windows: pks_db.dll
#    macOS: libpks_db.dylib

# 2. 复制 SDK 代码
cp -r sdk/python/pksdb /path/to/your/project/

# 3. 在代码中使用
from pksdb import PksDb

db = PksDb()  # 自动查找同目录下的动态库
```

---

## ✅ 验证安装

### 运行测试套件

```bash
# 运行全部测试
cargo test --all

# 仅运行库测试（推荐）
cargo test --lib

# 运行集成测试
cargo test --test '*'

# 运行特定模块测试
cargo test --lib bitcask
```

### 运行基准测试

```bash
# 全部基准测试
cargo bench

# 特定基准测试
cargo bench --bench benchmark
```

### 检查 Clippy（代码质量）

```bash
# 运行 Clippy 检查
cargo clippy --all-targets -- -D warnings

# 通过表示代码质量达标
```

---

## 🛠️ 常见安装问题

### Q: Windows 编译报错 "link.exe not found"

**A**: 安装 Visual Studio Build Tools，选择 "Desktop development with C++" 工作负载。

### Q: macOS 编译 GPU 相关报错

**A**: macOS 没有原生 Vulkan 支持，GPU feature 默认禁用，使用 `--no-default-features` 编译：
```bash
cargo build --release --no-default-features
```

### Q: Linux 编译时提示 "could not find system library"

**A**: 安装基础构建工具：
```bash
# Ubuntu/Debian
sudo apt install build-essential pkg-config libssl-dev

# CentOS/RHEL
sudo yum groupinstall "Development Tools"
```

### Q: 编译特别慢怎么办

**A**: 首次编译会下载全部依赖，约 300+ crate。后续编译使用增量编译会快很多。也可以使用 sccache 加速：
```bash
cargo install sccache
RUSTC_WRAPPER=sccache cargo build --release
```

### Q: test failed to run: exit code: 0xc0000135

**A**: Windows 测试运行时需要 DLL 在正确路径。可以：
```powershell
# 在项目根目录运行测试
cargo test --lib
```

---

## 📁 输出文件说明

编译完成后，`target/release/` 目录下包含：

| 文件 | 平台 | 说明 |
|:---|:---|:---|
| `pks-db` | Linux/macOS | CLI 可执行文件 |
| `pks-db.exe` | Windows | CLI 可执行文件 |
| `libpks_db.so` | Linux | 动态链接库（C ABI） |
| `libpks_db.dylib` | macOS | 动态链接库 |
| `pks_db.dll` | Windows | 动态链接库 |
| `pks_db.dll.lib` | Windows | 导入库（C++ 链接用） |

---

## 🐳 Docker 安装（可选）

```dockerfile
# Dockerfile 示例
FROM rust:1.75-slim as builder
WORKDIR /app
COPY . .
RUN cargo build --release --no-default-features

FROM debian:bullseye-slim
COPY --from=builder /app/target/release/libpks_db.so /usr/local/lib/
COPY --from=builder /app/target/release/pks-db /usr/local/bin/
CMD ["pks-db", "--mcp"]
```

---

## 📚 下一步

- 👉 [快速开始](getting-started.md) - 学习核心概念
- 👉 [Hello World 教程](hello-world.md) - 3 分钟上手
- 👉 [Rust API 指南](guides/rust-api.md) - Rust 开发指南
- 👉 [Python SDK 指南](guides/python-sdk.md) - Python 集成指南
