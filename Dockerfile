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
COPY pks-db.* ./

# 构建发布版本
# --release: 优化编译
# --features: 启用 GPU 支持（可根据需要禁用）
RUN cargo build --release --features gpu

# ================================
# 阶段 2: 运行时镜像（最小化）
# ================================
FROM debian:bookworm-slim

# 安装运行时依赖
RUN apt-get update && apt-get install -y \
    ca-certificates \
    libssl3 \
    && rm -rf /var/lib/apt/lists/*

# 创建非 root 用户
RUN groupadd -r pks && useradd -r -g pks pks

# 创建数据目录
RUN mkdir -p /data && chown -R pks:pks /data

# 从构建阶段复制二进制文件
COPY --from=builder /build/target/release/pks-db /usr/local/bin/pks-db
COPY --from=builder /build/target/release/pks-cli /usr/local/bin/pks-cli

# 切换到非 root 用户
USER pks

# 设置数据目录环境变量
ENV PKS_DATA_DIR=/data

# 暴露默认端口
# 8080: HTTP API
# 8443: HTTPS (如果启用)
EXPOSE 8080

# 健康检查
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD pks-cli ping || exit 1

# 设置入口点
ENTRYPOINT ["/usr/local/bin/pks-db"]

# 默认参数
# --data-dir: 数据目录
# --bind: 监听地址
# --log-level: 日志级别
CMD ["--data-dir", "/data", "--bind", "0.0.0.0:8080", "--log-level", "info"]
