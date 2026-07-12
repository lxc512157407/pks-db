# PKS-DB 故障排查指南

本文档提供 PKS-DB 常见问题的诊断和解决方案。

---

## 目录

- [启动问题](#启动问题)
- [连接问题](#连接问题)
- [性能问题](#性能问题)
- [数据问题](#数据问题)
- [内存问题](#内存问题)
- [安全问题](#安全问题)

---

## 启动问题

### 问题：数据库无法启动

**症状**：
```bash
$ pks-db --data-dir ./data
Error: Failed to start database
```

**可能原因和解决方案**：

#### 1. 数据目录权限问题
```bash
# 检查目录权限
ls -la ./data

# 解决方案：修复权限
chmod 755 ./data
chown $USER:$USER ./data
```

#### 2. 端口被占用
```bash
# 错误信息
Error: Address already in use (os error 98)

# 解决方案：更换端口
pks-db --data-dir ./data --bind 0.0.0.0:8081
```

#### 3. 配置文件错误
```bash
# 检查配置文件语法
pks-db --config pks.toml --validate

# 查看详细日志
pks-db --log-level debug --data-dir ./data
```

#### 4. 依赖缺失
```bash
# 错误：libssl.so.1.1 not found

# 解决方案：安装依赖
sudo apt-get install libssl1.1
```

---

## 连接问题

### 问题：无法连接到数据库

**症状**：
```bash
curl http://localhost:8080
curl: (7) Failed to connect to localhost port 8080
```

**诊断步骤**：

#### 1. 检查服务状态
```bash
# 检查进程是否运行
ps aux | grep pks-db

# 检查端口监听
netstat -tln | grep 8080
```

#### 2. 检查防火墙
```bash
# 检查防火墙状态
sudo ufw status

# 临时关闭防火墙测试
sudo ufw disable
```

#### 3. 检查日志
```bash
# 查看日志文件
tail -f data/pks.log
```

---

## 性能问题

### 问题：查询速度慢

**症状**：
- 查询延迟超过 1 秒
- 吞用率持续 100%

**诊断步骤**：

#### 1. 检查系统资源
```bash
# CPU 使用率
top

# 内存使用
free -h

# 磁盘 I/O
iostat -x 1
```

#### 2. 启用性能监控
```json
{
  "operation": "metrics",
  "table": "_system"
}
```

#### 3. 优化建议
- 增加缓存大小
- 创建适当的索引
- 使用批量操作
- 调整 `ef_search` 参数

---

### 问题：内存占用高

**症状**：
- 内存使用率超过 80%
- OOM Killer 终止进程

**解决方案**：

#### 1. 限制缓存大小
```toml
[semantic_cache]
max_size_mb = 512  # 降低缓存大小
```

#### 2. 调整向量索引参数
```toml
[hnsw]
m = 16  # 降低连接数
ef_construction = 200
```

#### 3. 启用内存限制
```bash
ulimit -v 8388608  # 限制 800MB
```

---

## 数据问题

### 问题：数据丢失

**症状**：
- 查询返回空结果
- 数据不一致

**诊断步骤**：

#### 1. 检查数据目录
```bash
ls -la data/
```

#### 2. 检查 WAL 状态
```bash
# WAL 文件存在吗
ls -la data/wal/
```

#### 3. 检查备份
```bash
# 从备份恢复
pks-cli restore backup.tar.gz
```

---

### 问题：查询结果为空

**症状**：
```json
{"operation":"select","table":"users"}
{"status":"success","data":[]}
```

**可能原因**：

#### 1. 表名错误
```bash
# 列出所有表
pks-cli exec '{"operation":"list_tables"}'
```

#### 2. 过滤条件太严格
```json
// 检查过滤条件
{
  "operation": "select",
  "table": "users",
  "filter": {"age": {"$gt": 100}}
}

// 使用宽松条件
{
  "operation": "select",
  "table": "users"
}
```

---

## 内存问题

### 问题：内存泄漏

**症状**：
- 内存使用持续增长
- 长时间运行后变慢

**诊断步骤**：

#### 1. 监控内存
```bash
# 实时监控
watch -n 5 ps aux | grep pks-db
```

#### 2. 重启服务
```bash
# 优雅关闭
pks-cli shutdown

# 重新启动
pks-db --data-dir ./data
```

#### 3. 检查配置
```toml
[performance]
max_memory_mb = 2048  # 限制内存使用
```

---

## 安全问题

### 问题：认证失败

**症状**：
```json
{"error":"Authentication failed"}
```

**解决方案**：

#### 1. 检查 TLS 配置
```bash
# 检查证书
openssl x509 -in /etc/pks/tls/cert.pem -text -noout
```

#### 2. 验证访问控制
```toml
[security.access_control]
enabled = true
```

---

### 问题：SSRF 警告

**症状**：
```
Warning: Potential SSRF detected
```

**解决方案**：

#### 1. 配置 URL 白名单
```toml
[security]
allowed_urls = ["https://api.example.com"]
```

#### 2. 使用内网地址
```json
{
  "operation": "http_request",
  "url": "http://internal-service/api"
}
```

---

## 网络问题

### 问题：DNS 解析失败

**症状**：
```
Error: Failed to resolve hostname
```

**解决方案**：

#### 1. 检查 DNS 配置
```bash
cat /etc/resolv.conf
```

#### 2. 测试 DNS
```bash
nslookup google.com
```

---

## 数据迁移问题

### 问题：迁移失败

**症状**：
- 迁移工具无法连接
- 数据导入失败

**解决方案**：

#### 1. 检查版本兼容性
```bash
pks-db --version
```

#### 2. 验证数据格式
```bash
# 验证 JSON 格式
cat data.json | jq .
```

---

## Docker 问题

### 问题：容器无法启动

**症状**：
```bash
docker-compose up -d
# 容器反复重启
```

**解决方案**：

#### 1. 查看容器日志
```bash
docker-compose logs pks-db
```

#### 2. 检查卷权限
```bash
docker-compose down
docker volume rm pks-data
docker-compose up -d
```

#### 3. 重建镜像
```bash
docker-compose build --no-cache
```

---

## 配置问题

### 问题：配置不生效

**症状**：
- 修改配置后无效果
- 使用默认值

**解决方案**：

#### 1. 验证配置文件
```bash
# 验证配置语法
pks-db --config pks.toml --validate
```

#### 2. 检查环境变量
```bash
env | grep PKS_
```

#### 3. 查看当前配置
```json
{
  "operation": "info"
}
```

---

## GPU 问题

### 问题：GPU 加速不工作

**症状**：
```
Warning: CUDA not available
```

**诊断步骤**：

#### 1. 检查 GPU
```bash
nvidia-smi
```

#### 2. 检查 CUDA 版本
```bash
nvcc --version
```

#### 3. 禁用 GPU 功能
```bash
pks-db --no-gpu --data-dir ./data
```

---

## 获取更多帮助

### 收集诊断信息

```bash
# 收集系统信息
pks-cli exec '{"operation":"diag_system"}'

# 收集性能信息
pks-cli exec '{"operation":"diag_performance"}'

# 导出诊断日志
pks-cli exec '{"operation":"export_logs"}'
```

### 联系支持

- 📧 技术支持：support@pks-db.io
- 🐛 报告 Bug：[Issues](https://github.com/xxx/pks-db/issues)
- 💬 社区论坛：[Discussions](https://github.com/xxx/pks-db/discussions)

### 提交问题时请包含

1. **PKS-DB 版本**
   ```bash
   pks-db --version
   ```

2. **系统信息**
   ```bash
   uname -a
   ```

3. **日志文件**
   ```bash
   tail -n 100 data/pks.log
   ```

4. **配置文件**
   ```bash
   cat pks.toml
   ```

5. **复现步骤**
   - 如何重现问题
   - 期望行为 vs 实际行为

---

**最后更新**：2026-07-12  
**适用版本**：v0.8.3+