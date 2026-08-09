# PKS-DB 多阶段构建 Dockerfile
# 优化镜像大小并包含所有必要的依赖

# ================================
# 阶段 1: 构建阶段
# ================================
FROM rust:1.80-slim AS builder

# 安装构建依赖
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

# 设置工作目录
WORKDIR /build

# 复制 Cargo 配置（利用 Docker 缓存）
COPY Cargo.toml Cargo.lock ./
COPY src/ ./src/

# 构建发布版本
# 默认 features 包含 distributed / gpu / crypto-gm 等生产必需项
RUN cargo build --release

# ================================
# 阶段 2: 运行时镜像（最小化）
# ================================
FROM debian:bookworm-slim

# 安装运行时依赖
RUN apt-get update && apt-get install -y \
    ca-certificates \
    curl \
    libssl3 \
    && rm -rf /var/lib/apt/lists/*

# 创建非 root 用户
RUN groupadd -r pks && useradd -r -g pks pks

# 创建数据目录
RUN mkdir -p /data && chown -R pks:pks /data

# 从构建阶段复制二进制文件
COPY --from=builder /build/target/release/pks-db /usr/local/bin/pks-db

# 切换到非 root 用户
USER pks

# 设置数据目录环境变量
ENV PKS_DATA_DIR=/data

# 暴露默认端口
# 3000: HTTP API (MCP / DSQP / SQL)
EXPOSE 3000

# Phase 3b: K8s HEALTHCHECK（无 auth 的 /healthz）
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -f http://localhost:3000/healthz || exit 1

# 设置入口点
ENTRYPOINT ["/usr/local/bin/pks-db"]

# 默认参数：存储节点模式（持久化 + HTTP API）
# - 计算节点模式: --compute-node --server 0.0.0.0:3000
CMD ["--data-dir", "/data", "--server", "0.0.0.0:3000"]
