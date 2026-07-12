# PKS-DB 生产环境最佳实践

本文档提供 PKS-DB 在生产环境中的最佳实践建议，确保高性能、高可用和数据安全。

---

## 目录

- [部署最佳实践](#部署最佳实践)
- [性能优化](#性能优化)
- [高可用配置](#高可用配置)
- [安全加固](#安全加固)
- [监控和运维](#监控和运维)
- [备份和恢复](#备份和恢复)
- [常见陷阱](#常见陷阱)

---

## 部署最佳实践

### 1. 硬件选择

#### 推荐配置

| 负载级别 | CPU | 内存 | 磁盘 | 网络 |
|---------|-----|------|------|------|
| **小型** (< 1K QPS) | 4核 | 4GB | SSD 100GB | 1Gbps |
| **中型** (1K-10K QPS) | 8核 | 16GB | SSD 500GB | 10Gbps |
| **大型** (> 10K QPS) | 16核+ | 64GB+ | NVMe 1TB+ | 25Gbps+ |

#### 磁盘选择

- ✅ **推荐**：NVMe SSD（IOPS > 100K）
- ⚠️ **可用**：SATA SSD（IOPS > 10K）
- ❌ **不推荐**：HDD（随机性能差）

### 2. 操作系统配置

#### Linux 内核参数

```bash
# /etc/sysctl.conf
fs.file-max = 1000000
net.core.somaxconn = 65535
net.ipv4.tcp_max_syn_backlog = 8192
vm.swappiness = 10
```

#### 文件描述符限制

```bash
# /etc/security/limits.conf
pks soft nofile 65535
pks hard nofile 65535
pks soft nproc 65535
pks hard nproc 65535
```

### 3. 网络配置

#### 防火墙规则

```bash
# 仅允许必要端口
ufw allow 8080/tcp  # PKS-DB HTTP
ufw allow 22/tcp    # SSH
ufw enable
```

#### 反向代理（Nginx）

```nginx
upstream pks_db {
    least_conn;
    server 127.0.0.1:8080 max_fails=3 fail_timeout=30s;
    server 127.0.0.1:8081 max_fails=3 fail_timeout=30s;
}

server {
    listen 443 ssl http2;
    server_name pks-db.example.com;

    ssl_certificate /etc/nginx/ssl/cert.pem;
    ssl_certificate_key /etc/nginx/ssl/key.pem;

    location / {
        proxy_pass http://pks_db;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
    }
}
```

---

## 性能优化

### 1. 配置优化

#### 生产配置关键参数

```toml
[bitcask]
# 性能优先的同步策略
sync_strategy = "every_n_bytes"
sync_bytes = 1048576  # 1MB

# Group Commit 优化
group_commit_size = 1000
group_commit_timeout_ms = 5

# 文件句柄
max_open_files = 10000

[hnsw]
# 高召回率配置
m = 64
ef_construction = 400
ef_search = 200

[semantic_cache]
# 大缓存
max_size_mb = 10240
ttl_seconds = 7200
```

### 2. 索引策略

#### 合理创建索引

```json
// ✅ 好的索引：高选择性字段
{
  "operation": "create_index",
  "table": "users",
  "fields": ["user_id"]
}

// ❌ 避免：低选择性字段
{
  "operation": "create_index",
  "table": "users",
  "fields": ["gender"]  // 只有男/女，选择性低
}
```

#### 复合索引

```json
{
  "operation": "create_index",
  "table": "orders",
  "fields": ["user_id", "created_at"]
}
```

### 3. 查询优化

#### 避免全表扫描

```json
// ❌ 差：全表扫描
{
  "operation": "select",
  "table": "users"
}

// ✅ 好：使用索引过滤
{
  "operation": "select",
  "table": "users",
  "filter": {"user_id": 123}
}
```

#### 使用投影

```json
// ✅ 好：只查询需要的字段
{
  "operation": "select",
  "table": "users",
  "fields": ["name", "email"],
  "filter": {"status": "active"}
}
```

### 4. 批处理

#### 批量插入

```bash
# ✅ 好：批量插入
pks-cli bulk-insert users users.json

# ❌ 差：逐条插入
for user in users; do
  pks-cli insert users user.json
done
```

#### 批量查询

```json
{
  "operation": "select",
  "table": "users",
  "filter": {"user_id": {"$in": [1, 2, 3, 4, 5]}}
}
```

---

## 高可用配置

### 1. 主从复制

#### 配置主节点

```toml
[replication]
role = "master"
replication_enabled = true
replication_port = 7000
```

#### 配置从节点

```toml
[replication]
role = "slave"
master_host = "master.example.com"
master_port = 7000
read_only = true
```

### 2. 负载均衡

#### 健康检查

```json
GET /health
```

**响应**：
```json
{
  "status": "healthy",
  "uptime": 86400,
  "connections": 100,
  "latency_ms": 5
}
```

### 3. 故障转移

#### 自动故障转移

```bash
# 使用 HAProxy 或 Consul
# 当主节点故障时自动切换
```

---

## 安全加固

### 1. TLS 加密

#### 生成证书

```bash
# 生成私钥
openssl genrsa -out pks-key.pem 2048

# 生成证书签名请求
openssl req -new -key pks-key.pem -out pks-csr.pem

# 自签名证书（测试用）
openssl x509 -req -days 365 -in pks-csr.pem -signkey pks-key.pem -out pks-cert.pem
```

#### 配置 TLS

```toml
[security]
tls_enabled = true
tls_cert = "/etc/pks/tls/cert.pem"
tls_key = "/etc/pks/tls/key.pem"
tls_min_version = "1.2"
tls_ciphers = "HIGH:!aNULL:!MD5"
```

### 2. 访问控制

#### IP 白名单

```toml
[security.access_control]
enabled = true
[ip_whitelist]
allowed = ["10.0.0.0/8", "172.16.0.0/12"]
```

### 3. 审计日志

```toml
[security]
audit_enabled = true
audit_log_path = "/var/log/pks-db/audit.log"
audit_log_rotation = "daily"
audit_log_retention_days = 90
```

---

## 监控和运维

### 1. 关键指标

#### 性能指标

- **QPS**：每秒查询数
- **延迟**：P50/P95/P99 延迟
- **命中率**：缓存命中率
- **连接数**：当前连接数

#### 资源指标

- **CPU 使用率**：< 80%
- **内存使用率**：< 85%
- **磁盘 I/O**：IOPS、吞吐量
- **网络流量**：入站/出站

### 2. Prometheus 集成

#### 配置 Exporter

```yaml
# prometheus.yml
scrape_configs:
  - job_name: 'pks-db'
    static_configs:
      - targets: ['localhost:9090']
    scrape_interval: 15s
```

### 3. 告警规则

```yaml
groups:
  - name: pks_db_alerts
    rules:
      - alert: HighCPU
        expr: pks_cpu_usage > 0.8
        for: 5m
        annotations:
          summary: "CPU 使用率过高"

      - alert: HighLatency
        expr: pks_latency_p99 > 1000
        for: 5m
        annotations:
          summary: "查询延迟过高"
```

---

## 备份和恢复

### 1. 备份策略

#### 全量备份

```bash
# 每日全量备份
pks-cli backup /backup/pks-db-$(date +%Y%m%d).tar.gz
```

#### 增量备份

```bash
# 每小时增量备份
pks-cli backup-incremental /backup/inc-$(date +%Y%m%d-%H).tar.gz
```

### 2. 自动化备份

#### Cron 任务

```bash
# /etc/cron.d/pks-db-backup
0 2 * * * pks pks-cli backup /backup/daily-$(date +\%Y\%m\%d).tar.gz
0 2 * * 0 pks pks-cli backup /backup/weekly-$(date +\%Y\%m\%d).tar.gz --full
```

### 3. 恢复流程

#### 从备份恢复

```bash
# 1. 停止服务
pks-cli shutdown

# 2. 恢复数据
pks-cli restore /backup/pks-db-20260712.tar.gz

# 3. 启动服务
pks-db --data-dir /var/lib/pks-db
```

---

## 常见陷阱

### 1. 避免的操作

❌ **不要**：
- 在生产环境使用 `sync_strategy = "always"`
- 禁用所有索引
- 使用 root 用户运行
- 忽略日志监控
- 跳过备份测试

✅ **应该**：
- 使用 `sync_strategy = "every_n_bytes"`
- 合理创建索引
- 使用专用用户运行
- 配置日志监控
- 定期测试备份

### 2. 常见错误

#### 错误：连接池耗尽

```bash
# 症状：新连接被拒绝
# 解决：增加 max_connections
```

#### 错误：内存溢出

```bash
# 症状：OOM Killer
# 解决：限制缓存大小
```

#### 错误：磁盘满

```bash
# 症状：写入失败
# 解决：配置 WAL 轮换和日志清理
```

---

## 下一步

- [监控指南](docs/MONITORING.md)
- [故障排查](docs/TROUBLESHOOTING.md)
- [迁移指南](docs/MIGRATION.md)

---

**最后更新**：2026-07-12
**适用版本**：v0.8.3+
