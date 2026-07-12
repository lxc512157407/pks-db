# PKS-DB 安装指南

本文档提供 PKS-DB 的详细安装说明，涵盖各种平台和安装方式。

---

## 目录

- [系统要求](#系统要求)
- [安装方式](#安装方式)
  - [二进制安装（推荐）](#二进制安装推荐)
  - [Cargo 安装](#cargo-安装)
  - [Docker 安装](#docker-安装)
  - [源码编译安装](#源码编译安装)
- [平台特定说明](#平台特定说明)
- [验证安装](#验证安装)
- [卸载](#卸载)
- [故障排查](#故障排查)

---

## 系统要求

### 最低要求

| 组件 | 要求 |
|------|------|
| **操作系统** | Linux (Ubuntu 20.04+, CentOS 8+, Debian 11+), macOS 12+, Windows 10+ |
| **CPU** | x86_64 / ARM64，支持 AVX2 或 NEON 指令集 |
| **内存** | 512MB RAM |
| **磁盘** | 100MB 可用空间（不含数据） |

### 推荐配置（生产环境）

| 组件 | 要求 |
|------|------|
| **操作系统** | Linux (Ubuntu 22.04+, CentOS 9+) |
| **CPU** | 4 核心以上，支持 AVX2 |
| **内存** | 4GB+ RAM |
| **磁盘** | SSD，10GB+ 可用空间 |
| **网络** | 1Gbps 网络接口 |

### 可选依赖

| 功能 | 依赖 | 说明 |
|------|------|------|
| **GPU 加速** | NVIDIA GPU + CUDA 11.0+ | 向量计算加速 |
| **TLS 支持** | OpenSSL 1.1.1+ | 加密连接 |
| **国密算法** | 支持 SM2/SM3/SM4 的硬件 | 性能优化 |

---

## 安装方式

### 二进制安装（推荐）

最简单快速的安装方式，适合大多数用户。

#### Linux / macOS

```bash
# 1. 下载最新版本
wget https://github.com/xxx/pks-db/releases/download/v0.8.3/pks-db-linux-amd64.tar.gz

# 2. 解压
tar xzf pks-db-linux-amd64.tar.gz

# 3. 安装到系统路径
sudo mv pks-db /usr/local/bin/
sudo mv pks-cli /usr/local/bin/

# 4. 验证安装
pks-db --version
```

#### ARM64 / Apple Silicon

```bash
# ARM64 版本
wget https://github.com/xxx/pks-db/releases/download/v0.8.3/pks-db-linux-arm64.tar.gz
tar xzf pks-db-linux-arm64.tar.gz
sudo mv pks-db /usr/local/bin/
```

#### Windows

```powershell
# 1. 下载 zip 文件
# https://github.com/xxx/pks-db/releases/download/v0.8.3/pks-db-windows-amd64.zip

# 2. 解压到目标目录
# 3. 添加到系统 PATH
```

---

### Cargo 安装

通过 Rust 包管理器安装，适合 Rust 开发者。

```bash
# 1. 安装 Rust（如果尚未安装）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# 2. 安装 PKS-DB
cargo install pks-db

# 3. 验证安装
pks-db --version
```

**启用特定功能**：

```bash
# 启用 GPU 支持
cargo install pks-db --features gpu

# 启用所有功能
cargo install pks-db --features full
```

---

### Docker 安装

最隔离的安装方式，适合容器化部署。

```bash
# 1. 拉取镜像
docker pull pksdb/pks-db:latest

# 2. 运行容器
docker run -d \
  --name pks-db \
  -p 8080:8080 \
  -v pks-data:/data \
  pksdb/pks-db:latest

# 3. 验证运行
curl http://localhost:8080/health
```

**使用 Docker Compose**：

```bash
# 1. 克隆仓库
git clone https://github.com/xxx/pks-db.git
cd pks-db

# 2. 启动服务
docker-compose up -d

# 3. 查看日志
docker-compose logs -f
```

---

### 源码编译安装

适合需要自定义编译或参与开发。

#### 前置依赖

**Ubuntu/Debian**：
```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential \
  pkg-config \
  libssl-dev \
  protobuf-compiler \
  git
```

**macOS**：
```bash
brew install openssl protobuf
```

**Windows**：
需要安装 [Visual Studio C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)。

#### 编译步骤

```bash
# 1. 克隆仓库
git clone https://github.com/xxx/pks-db.git
cd pks-db

# 2. 编译发布版本
cargo build --release

# 3. 安装
sudo cp target/release/pks-db /usr/local/bin/
sudo cp target/release/pks-cli /usr/local/bin/

# 4. 验证
pks-db --version
```

**启用 GPU 支持**：
```bash
cargo build --release --features gpu
```

---

## 平台特定说明

### Linux

```bash
# 创建专用用户
sudo useradd -r -s /bin/false pks

# 创建数据目录
sudo mkdir -p /var/lib/pks-db
sudo chown pks:pks /var/lib/pks-db

# 启动服务
sudo -u pks pks-db --data-dir /var/lib/pks-db
```

### macOS

```bash
# 安装到用户目录
mkdir -p ~/bin
cp pks-db ~/bin/
export PATH=$PATH:~/bin

# 或使用 Homebrew
brew install pks-db
```

### Windows

确保将 PKS-DB 添加到系统 PATH：

1. 右键"此电脑" → 属性 → 高级系统设置
2. 环境变量 → 系统变量 → Path → 编辑
3. 添加 PKS-DB 安装目录
4. 重启命令提示符

---

## 验证安装

```bash
# 检查版本
pks-db --version

# 预期输出：
# PKS-DB v0.8.3 (2024-07-12)
# Rust 1.80.0

# 检查帮助
pks-db --help

# 运行简单测试
pks-db --data-dir /tmp/pks-test &
PID=$!
sleep 2

# 插入测试数据
curl -X POST http://localhost:8080 \
  -d '{"operation":"insert","table":"test","data":{"id":1,"name":"test"}}'

# 查询数据
curl -X POST http://localhost:8080 \
  -d '{"operation":"select","table":"test"}'

# 清理
kill $PID
```

---

## 卸载

### 二进制安装

```bash
# 停止服务
sudo systemctl stop pks-db

# 删除二进制文件
sudo rm /usr/local/bin/pks-db
sudo rm /usr/local/bin/pks-cli

# 删除数据（可选）
sudo rm -rf /var/lib/pks-db
```

### Cargo 安装

```bash
cargo uninstall pks-db
```

### Docker

```bash
# 停止并删除容器
docker stop pks-db
docker rm pks-db

# 删除镜像
docker rmi pksdb/pks-db:latest

# 删除数据卷
docker volume rm pks-data
```

---

## 故障排查

### 端口已被占用

```bash
# 错误信息
Error: Address already in use (os error 98)

# 解决方案：更换端口
pks-db --bind 0.0.0.0:8081
```

### 权限不足

```bash
# 错误信息
Error: Permission denied (os error 13)

# 解决方案：使用 sudo 或修改目录权限
sudo pks-db --data-dir /var/lib/pks-db
# 或
sudo chown -R $USER:$USER /var/lib/pks-db
```

### 缺少依赖库

```bash
# 错误信息
Error: libssl.so.1.1: cannot open shared object file

# 解决方案：安装依赖
sudo apt-get install libssl1.1
```

### GPU 加速失败

```bash
# 错误信息
Error: CUDA not available

# 解决方案：禁用 GPU 功能
pks-db --no-gpu
```

### 更多帮助

- 查看 [FAQ](FAQ.md)
- 提交 [Issue](https://github.com/xxx/pks-db/issues)
- 加入社区讨论

---

## 下一步

安装完成后，请阅读：

1. [快速开始指南](QUICKSTART.md) - 5 分钟体验 PKS-DB
2. [用户手册](docs/USER_GUIDE.md) - 深入了解各项功能
3. [配置参考](config/pks.toml.example) - 优化配置
4. [示例代码](examples/) - 实际应用示例

---

**最后更新**：2026-07-12
**适用版本**：v0.8.3+
