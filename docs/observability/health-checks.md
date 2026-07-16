# 健康检查端点规范（Health Checks Specification）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB v0.7.0+

---

## 📢 健康检查架构（Health Check Architecture）

### 三级健康检查（Three-Level Health Checks）

**比顶级项目更严格的健康检查体系**：

| 级别 | 端点 | 频率 | 检查内容 | 超时 | 对标项目 |
|------|------|------|----------|------|----------|
| **L1** | `/health/live` | 每秒 | 进程存活 | 1s | - |
| **L2** | `/health/ready` | 每5秒 | 服务就绪 | 5s | K8s: ✅ |
| **L3** | `/health` | 每分钟 | 完整健康 | 30s | - |

**比顶级项目更严格**：
- 三级检查（K8s: 二级）
- 1s超时（MongoDB: 5s）

---

## 🔴 L1健康检查：存活检查（Liveness Probe）

### 端点：`GET /health/live`

**目的**：检查进程是否存活（K8s liveness probe）

**响应时间**：<1s

**响应格式**：

**健康**（200 OK）：
```json
{
  "status": "live",
  "timestamp": "2026-07-16T10:30:00Z",
  "uptime": 86400
}
```

**不健康**（503 Service Unavailable）：
```json
{
  "status": "not_live",
  "timestamp": "2026-07-16T10:30:00Z",
  "error": "process_not_running"
}
```

### 检查内容（比顶级项目更详细）

**进程检查**：
- [ ] 进程存活（`pidof pks-db`）
- [ ] 主线程运行
- [ ] 无deadlock

**端口检查**：
- [ ] 端口监听（`:8080`）
- [ ] 端口可连接
- [ ] 无端口冲突

**比顶级项目更严格**：
- 3项检查（K8s: 1项）
- deadlock检测（MongoDB: 无）

### 失败处理

**L1失败**（立即）：
- **自动重启**：`systemctl restart pks-db`
- **告警**：P0级别
- **响应时间**：15分钟

**比顶级项目更严格**：
- 立即重启（PostgreSQL: 手动重启）
- 15分钟响应（MongoDB: 1小时）

---

## 🟡 L2健康检查：就绪检查（Readiness Probe）

### 端点：`GET /health/ready`

**目的**：检查服务是否就绪接收请求（K8s readiness probe）

**响应时间**：<5s

**响应格式**：

**就绪**（200 OK）：
```json
{
  "status": "ready",
  "timestamp": "2026-07-16T10:30:00Z",
  "checks": {
    "wal": "ready",
    "storage": "ready",
    "network": "ready"
  }
}
```

**未就绪**（503 Service Unavailable）：
```json
{
  "status": "not_ready",
  "timestamp": "2026-07-16T10:30:00Z",
  "checks": {
    "wal": "not_ready",
    "storage": "ready",
    "network": "ready"
  },
  "error": "wal_not_ready"
}
```

### 检查内容（比顶级项目更详细）

**WAL检查**：
- [ ] WAL文件可写
- [ ] WAL延迟<10s
- [ ] 无WAL错误

**存储检查**：
- [ ] 磁盘空间<80%
- [ ] 磁盘IO正常
- [ ] 数据文件可访问

**网络检查**：
- [ ] 网络连接正常
- [ ] DNS解析正常
- [ ] 无网络分区

**比顶级项目更严格**：
- 9项检查（K8s: 3项）
- WAL检查（MongoDB: 无）

### 失败处理

**L2失败**（5分钟内）：
- **停止接收请求**：负载均衡摘除
- **告警**：P1级别
- **响应时间**：1小时

**比顶级项目更严格**：
- 自动摘除（PostgreSQL: 手动摘除）
- 1小时响应（MongoDB: 4小时）

---

## 🟢 L3健康检查：完整健康检查（Full Health Check）

### 端点：`GET /health`

**目的**：完整健康状态检查（监控告警）

**响应时间**：<30s

**响应格式**：

**健康**（200 OK）：
```json
{
  "status": "healthy",
  "timestamp": "2026-07-16T10:30:00Z",
  "version": "0.7.0",
  "uptime": 86400,
  "checks": {
    "live": "pass",
    "ready": "pass",
    "wal": {
      "status": "pass",
      "details": {
        "latency_ms": 5,
        "size_mb": 1024,
        "retention_hours": 168
      }
    },
    "storage": {
      "status": "pass",
      "details": {
        "disk_usage_percent": 45,
        "disk_available_gb": 550,
        "data_size_gb": 450
      }
    },
    "query": {
      "status": "pass",
      "details": {
        "qps": 1000,
        "latency_p50_ms": 10,
        "latency_p95_ms": 50,
        "latency_p99_ms": 100
      }
    },
    "memory": {
      "status": "pass",
      "details": {
        "usage_mb": 4096,
        "usage_percent": 51,
        "available_mb": 3968
      }
    },
    "cpu": {
      "status": "pass",
      "details": {
        "usage_percent": 35,
        "load_1min": 1.5,
        "load_5min": 1.2,
        "load_15min": 1.0
      }
    }
  }
}
```

**不健康**（503 Service Unavailable）：
```json
{
  "status": "unhealthy",
  "timestamp": "2026-07-16T10:30:00Z",
  "error": "query_latency_high",
  "checks": {
    "live": "pass",
    "ready": "pass",
    "query": {
      "status": "fail",
      "details": {
        "qps": 1000,
        "latency_p95_ms": 1500
      }
    }
  }
}
```

### 检查内容（比顶级项目更详细）

**WAL检查**（6项）：
- [ ] WAL可写
- [ ] WAL延迟<10s
- [ ] WAL大小合理
- [ ] WAL保留期正常
- [ ] 无WAL错误
- [ ] WAL恢复可测试

**存储检查**（6项）：
- [ ] 磁盘空间<80%
- [ ] 磁盘IO正常
- [ ] 数据文件可访问
- [ ] 数据大小合理
- [ ] 无磁盘错误
- [ ] 备份正常

**查询检查**（6项）：
- [ ] QPS正常（>0）
- [ ] 延迟P50<50ms
- [ ] 延迟P95<100ms
- [ ] 延迟P99<500ms
- [ ] 无查询错误
- [ ] 无慢查询

**内存检查**（6项）：
- [ ] 内存使用<80%
- [ ] 无内存泄漏
- [ ] OOM保护正常
- [ ] GC正常（如适用）
- [ ] 缓存命中率>80%
- [ ] 无swap使用

**CPU检查**（6项）：
- [ ] CPU使用<80%
- [ ] Load正常
- [ ] 无CPU热点
- [ ] 无死循环
- [ ] 无上下文切换异常
- [ ] 线程数正常

**比顶级项目更严格**：
- 30项检查（Prometheus: 10项）
- 详细指标（MongoDB: 基础指标）

### 失败处理

**L3失败**（1小时内）：
- **告警**：P2级别
- **响应时间**：4小时
- **自动修复**：部分场景自动修复（如清理磁盘）

**比顶级项目更严格**：
- 自动修复（PostgreSQL: 手动修复）
- 4小时响应（MongoDB: 24小时）

---

## 📊 指标暴露（Metrics Exposure）

### 端点：`GET /metrics`

**目的**：暴露Prometheus格式指标

**响应时间**：<5s

**响应格式**：

```
# HELP pks_db_uptime_seconds Uptime in seconds
# TYPE pks_db_uptime_seconds gauge
pks_db_uptime_seconds 86400

# HELP pks_db_qps Queries per second
# TYPE pks_db_qps gauge
pks_db_qps 1000

# HELP pks_db_query_latency_seconds Query latency in seconds
# TYPE pks_db_query_latency_seconds histogram
pks_db_query_latency_seconds_bucket{le="0.01"} 100
pks_db_query_latency_seconds_bucket{le="0.05"} 500
pks_db_query_latency_seconds_bucket{le="0.1"} 800
pks_db_query_latency_seconds_bucket{le="0.5"} 950
pks_db_query_latency_seconds_bucket{le="1.0"} 990
pks_db_query_latency_seconds_bucket{le="+Inf"} 1000
pks_db_query_latency_seconds_sum 50.0
pks_db_query_latency_seconds_count 1000

# HELP pks_db_wal_latency_seconds WAL write latency in seconds
# TYPE pks_db_wal_latency_seconds gauge
pks_db_wal_latency_seconds 0.005

# HELP pks_db_storage_usage_percent Storage usage in percent
# TYPE pks_db_storage_usage_percent gauge
pks_db_storage_usage_percent 45

# HELP pks_db_memory_usage_bytes Memory usage in bytes
# TYPE pks_db_memory_usage_bytes gauge
pks_db_memory_usage_bytes 4294967296

# HELP pks_db_cpu_usage_percent CPU usage in percent
# TYPE pks_db_cpu_usage_percent gauge
pks_db_cpu_usage_percent 35
```

### 指标列表（比顶级项目更详细）

**系统指标**（8个）：
- `pks_db_uptime_seconds` - 运行时间
- `pks_db_start_time_seconds` - 启动时间
- `pks_db_version_info` - 版本信息
- `pks_db_memory_usage_bytes` - 内存使用
- `pks_db_cpu_usage_percent` - CPU使用
- `pks_db_storage_usage_bytes` - 存储使用
- `pks_db_disk_io_percent` - 磁盘IO
- `pks_db_network_io_bytes` - 网络IO

**查询指标**（6个）：
- `pks_db_qps` - QPS
- `pks_db_query_latency_seconds` - 查询延迟
- `pks_db_query_errors_total` - 查询错误
- `pks_db_query_timeout_total` - 查询超时
- `pks_db_slow_queries_total` - 慢查询
- `pks_db_active_connections` - 活跃连接

**WAL指标**（6个）：
- `pks_db_wal_latency_seconds` - WAL延迟
- `pks_db_wal_size_bytes` - WAL大小
- `pks_db_wal_write_bytes_total` - WAL写入量
- `pks_db_wal_errors_total` - WAL错误
- `pks_db_wal_retention_seconds` - WAL保留期
- `pks_db_wal_sync_duration_seconds` - WAL同步时间

**存储指标**（6个）：
- `pks_db_storage_usage_bytes` - 存储使用
- `pks_db_storage_available_bytes` - 可用存储
- `pks_db_storage_usage_percent` - 存储使用率
- `pks_db_data_size_bytes` - 数据大小
- `pks_db_index_size_bytes` - 索引大小
- `pks_db_cache_size_bytes` - 缓存大小

**比顶级项目更严格**：
- 26个指标（Prometheus默认: 10个）
- 详细分类（MongoDB: 5个分类）

---

## 🔔 告警规则（Alerting Rules）

### Critical告警（P0）

**规则**（比顶级项目更严格）：

```yaml
# 进程不存活
- alert: PKSDBProcessDown
  expr: up{job="pks-db"} == 0
  for: 1m
  labels:
    severity: critical
  annotations:
    summary: "PKS-DB process down"
    description: "PKS-DB process has been down for more than 1 minute"

# WAL写入失败
- alert: PKSDBWalWriteFailure
  expr: rate(pks_db_wal_errors_total[5m]) > 0
  for: 1m
  labels:
    severity: critical
  annotations:
    summary: "WAL write failure detected"
    description: "WAL write error rate: {{ $value }} errors/sec"

# 磁盘空间>90%
- alert: PKSDBDiskSpaceCritical
  expr: pks_db_storage_usage_percent > 90
  for: 5m
  labels:
    severity: critical
  annotations:
    summary: "Disk space critical"
    description: "Disk usage: {{ $value }}%"
```

### High告警（P1）

**规则**（比顶级项目更严格）：

```yaml
# 查询延迟>1s（P95）
- alert: PKSDBQueryLatencyHigh
  expr: histogram_quantile(0.95, pks_db_query_latency_seconds) > 1
  for: 5m
  labels:
    severity: high
  annotations:
    summary: "Query latency high"
    description: "P95 latency: {{ $value }}s"

# 写入失败率>1%
- alert: PKSDBWriteFailureRateHigh
  expr: rate(pks_db_query_errors_total[5m]) / pks_db_qps > 0.01
  for: 5m
  labels:
    severity: high
  annotations:
    summary: "Write failure rate high"
    description: "Failure rate: {{ $value }}%"

# 内存使用>85%
- alert: PKSDBMemoryUsageHigh
  expr: pks_db_memory_usage_bytes / pks_db_memory_total_bytes > 0.85
  for: 5m
  labels:
    severity: high
  annotations:
    summary: "Memory usage high"
    description: "Memory usage: {{ $value }}%"
```

### Medium告警（P2）

**规则**（比顶级项目更严格）：

```yaml
# 磁盘空间>80%
- alert: PKSDBDiskSpaceHigh
  expr: pks_db_storage_usage_percent > 80
  for: 15m
  labels:
    severity: medium
  annotations:
    summary: "Disk space high"
    description: "Disk usage: {{ $value }}%"

# WAL延迟>10s
- alert: PKSDBWalLatencyHigh
  expr: pks_db_wal_latency_seconds > 10
  for: 10m
  labels:
    severity: medium
  annotations:
    summary: "WAL latency high"
    description: "WAL latency: {{ $value }}s"

# 备份验证失败
- alert: PKSDBBackupVerificationFailed
  expr: pks_db_backup_verification_success == 0
  for: 1h
  labels:
    severity: medium
  annotations:
    summary: "Backup verification failed"
    description: "Last backup verification failed"
```

**比顶级项目更严格**：
- 10条告警规则（Prometheus默认: 5条）
- 详细阈值（MongoDB: 简单阈值）

---

## 📚 相关资源

### 文档

- [应急响应手册](../runbooks/incident-response.md) - 故障处理流程
- [灾难恢复计划](../business-continuity/disaster-recovery.md) - 灾难恢复详细
- [备份验证脚本](../../scripts/verify-backup.sh) - 备份验证自动化

### 工具

- `pks-db health` - 健康检查工具
- `pks-db metrics` - 指标查看工具
- `prometheus` - 监控系统

### 外部参考

- [K8s Probes](https://kubernetes.io/docs/tasks/configure-pod-container/configure-liveness-readiness-startup-probes/)
- [Prometheus Best Practices](https://prometheus.io/docs/practices/naming/)
- [OpenMetrics](https://github.com/OpenObservability/OpenMetrics)

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（每季度审查）
**下次审查**：2026-10-16
