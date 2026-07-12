# PKS-DB 快速开始指南

欢迎使用 PKS-DB！本指南将在 **5 分钟内**让您体验 PKS-DB 的核心功能。

---

## 📋 前提条件

- PKS-DB 已安装（参见 [安装指南](INSTALL.md)）
- 终端/命令行访问权限
- curl 或 HTTP 客户端

---

## 🚀 方式一：命令行快速启动

### 1. 启动数据库

```bash
# 创建数据目录
mkdir -p ~/pks-data

# 启动 PKS-DB
pks-db --data-dir ~/pks-data
```

**预期输出**：
```
🚀 PKS-DB v0.8.3 启动中...
📁 数据目录: /home/user/pks-data
🌐 HTTP 服务: http://localhost:8080
✅ 启动成功，按 Ctrl+C 停止
```

### 2. 新开终端，体验 CLI

```bash
# 插入数据
pks-cli exec '{"operation":"insert","table":"users","data":{"id":1,"name":"Alice","age":30}}'

# 预期输出：{"status":"success","rows_affected":1}

# 查询数据
pks-cli exec '{"operation":"select","table":"users"}'

# 预期输出：
# {"status":"success","data":[{"id":1,"name":"Alice","age":30}]}
```

---

## 🌐 方式二：HTTP API 快速体验

### 1. 启动数据库

```bash
pks-db --data-dir ~/pks-data
```

### 2. 使用 curl 操作

#### 插入数据

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "insert",
    "table": "users",
    "data": {
      "id": 1,
      "name": "Alice",
      "age": 30,
      "city": "北京"
    }
  }'
```

**响应**：
```json
{
  "status": "success",
  "rows_affected": 1
}
```

#### 查询数据

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "select",
    "table": "users"
  }'
```

**响应**：
```json
{
  "status": "success",
  "data": [
    {
      "id": 1,
      "name": "Alice",
      "age": 30,
      "city": "北京"
    }
  ]
}
```

#### 更新数据

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "update",
    "table": "users",
    "filter": {"id": 1},
    "data": {"age": 31}
  }'
```

#### 删除数据

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "delete",
    "table": "users",
    "filter": {"id": 1}
  }'
```

---

## 🔍 方式三：过滤查询

### 条件查询

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "select",
    "table": "users",
    "filter": {
      "age": {"$gt": 25}
    }
  }'
```

### 组合条件

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "select",
    "table": "users",
    "filter": {
      "age": {"$gte": 25, "$lte": 35},
      "city": "北京"
    }
  }'
```

---

## 🔎 方式四：向量搜索体验

### 1. 准备向量数据

```bash
# 插入带向量的文档
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "insert",
    "table": "docs",
    "data": {
      "id": 1,
      "title": "机器学习入门",
      "content": "介绍机器学习的基础知识",
      "embedding": [0.1, 0.2, 0.3, 0.4]
    }
  }'

curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "insert",
    "table": "docs",
    "data": {
      "id": 2,
      "title": "深度学习实战",
      "content": "深度学习的实际应用案例",
      "embedding": [0.2, 0.3, 0.4, 0.5]
    }
  }'
```

### 2. 向量搜索

```bash
curl -X POST http://localhost:8080 \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "vector_search",
    "table": "docs",
    "query_vector": [0.15, 0.25, 0.35, 0.45],
    "top_k": 2
  }'
```

---

## 📊 方式五：使用 pks-cli 工具

### 批量导入

```bash
# 创建 JSON 文件
cat > users.json << EOF
[
  {"id": 1, "name": "Alice", "age": 30},
  {"id": 2, "name": "Bob", "age": 25},
  {"id": 3, "name": "Charlie", "age": 35}
]
EOF

# 批量插入
pks-cli bulk-insert users users.json
```

### 执行查询文件

```bash
# 创建查询文件
cat > query.txt << EOF
{"operation":"select","table":"users","filter":{"age":{"$gt":28}}}
EOF

# 执行查询
pks-cli exec-file query.txt
```

---

## 🐳 方式六：Docker 快速体验

### 1. 使用 Docker Compose

```bash
# 启动服务
docker-compose up -d

# 查看日志
docker-compose logs -f

# 测试连接
curl http://localhost:8080/health
```

### 2. 使用 Docker

```bash
docker run -d \
  --name pks-db \
  -p 8080:8080 \
  -v ~/pks-data:/data \
  pksdb/pks-db:latest

# 进入容器
docker exec -it pks-db bash

# 在容器内操作
pks-cli exec '{"operation":"select","table":"users"}'
```

---

## 💡 常用操作示例

### 创建表

```bash
pks-cli exec '{
  "operation": "create_table",
  "table": "products",
  "schema": {
    "id": "i64",
    "name": "string",
    "price": "f64",
    "in_stock": "bool"
  }
}'
```

### 显示所有表

```bash
pks-cli exec '{"operation":"list_tables"}'
```

### 获取表信息

```bash
pks-cli exec '{"operation":"describe_table","table":"users"}'
```

### 统计数据

```bash
pks-cli exec '{"operation":"count","table":"users"}'
```

### 聚合查询

```bash
pks-cli exec '{
  "operation": "aggregate",
  "table": "users",
  "group_by": "city",
  "aggregations": {
    "avg_age": {"$avg": "age"},
    "count": {"$count": "*"}
  }
}'
```

---

## 🎯 下一步学习

恭喜您已完成快速开始！现在可以：

### 📖 深入学习

1. **阅读完整文档**
   - [用户手册](docs/USER_GUIDE.md) - 所有功能详解
   - [API 参考](docs/API_REFERENCE.md) - 完整 API 文档
   - [最佳实践](docs/BEST_PRACTICES.md) - 生产环境建议

2. **查看示例代码**
   - [examples/](examples/) - 完整的应用示例
   - [examples/basic_operations.rs](examples/basic_operations.rs) - 基础操作
   - [examples/hybrid_search.rs](examples/hybrid_search.rs) - 混合搜索

3. **配置优化**
   - 复制配置模板：`cp config/pks.toml.example ~/pks.toml`
   - 根据需求调整配置
   - 启动时指定配置：`pks-db --config ~/pks.toml`

### 🚀 生产部署

- 阅读 [生产部署指南](docs/DEPLOYMENT.md)
- 使用 Docker Compose 部署
- 配置监控和告警
- 启用 TLS 加密

### 🤝 参与社区

- 提交 [Issue](https://github.com/xxx/pks-db/issues)
- 贡献代码：查看 [CONTRIBUTING.md](CONTRIBUTING.md)
- 加入讨论：[Gitee](https://gitee.com/lxc.com/pks-db)

---

## ❓ 常见问题

**Q: 如何停止数据库？**
```bash
# 方式一：Ctrl+C（前台运行时）
# 方式二：pks-cli shutdown
```

**Q: 数据存储在哪里？**
```bash
# 默认在启动时指定的 --data-dir 目录
# 查看实际路径
pks-cli exec '{"operation":"info"}'
```

**Q: 如何查看日志？**
```bash
# 日志输出到标准输出和日志文件
tail -f ~/pks-data/pks.log
```

**Q: 忘记密码怎么办？**
```bash
# PKS-DB 默认无认证，生产环境请配置 TLS
# 参见 docs/SECURITY.md
```

---

## 📞 获取帮助

- 💬 查看更多：[FAQ](FAQ.md)
- 🐛 报告问题：[Issues](https://github.com/xxx/pks-db/issues)
- 📧 邮件支持：support@pks-db.io
- 💬 社区论坛：[Discussions](https://github.com/xxx/pks-db/discussions)

---

**最后更新**：2026-07-12
**适用版本**：v0.8.3+

祝您使用愉快！🎉
