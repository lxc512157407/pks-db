# 安全与加密

本指南介绍 PKS-DB 的安全机制，包括 SM4-GCM 国密加密、沙箱模式（操作白名单与表级权限）、SSRF 防护、审计日志、敏感操作确认令牌以及 AI Agent 安全最佳实践。

!!! info "信创合规"
    PKS-DB 的加密层符合国密标准 **GM/T 0009**（SM4-GCM），适合信创场景和对数据安全有高要求的 AI Agent 应用。

---

## 1. 安全架构总览

```
┌──────────────────────────────────────────────────┐
│                AI Agent 请求                       │
├──────────────────────────────────────────────────┤
│  第1层: 沙箱模式 (操作白名单 + 表级权限 + QPS)     │
├──────────────────────────────────────────────────┤
│  第2层: 输入验证 (协议层验证 + 类型检查)           │
├──────────────────────────────────────────────────┤
│  第3层: 敏感操作确认 (confirm token)              │
├──────────────────────────────────────────────────┤
│  第4层: 数据加密 (SM4-GCM 透明加密)               │
├──────────────────────────────────────────────────┤
│  第5层: 审计日志 (全操作记录)                      │
└──────────────────────────────────────────────────┘
```

---

## 2. SM4-GCM 加密

PKS-DB 内置 SM4-GCM 国密加密，并新增行级 SecureRecord 安全封装。SecureRecord 在 Bitcask value 落盘前执行 SM3 摘要、SM2 签名、SM9 DEK 封装和 SM4-GCM 加密，读取时先 SM9 解封 DEK，再解密并重新校验摘要与签名。

SecureRecord 的默认后端是纯 Rust `gmcrypto-core` Provider；旧 `sm4-gcm = 0.1` 仅保留为 `internal` 兼容 Provider，不再作为默认 SecureRecord 后端。

**源码**: `crates/pks-bitcask/src/secure_record`、`crates/pks-crypto/src/crypto/sm4/gcm/`

### 2.1 加密原理

```
明文数据
    │
    ├── SM3 摘要
    ├── SM2 签名摘要
    ├── SM9 封装随机 DEK
    ├── SM4-GCM 使用 DEK 加密明文
    └── 随机 Nonce（每次加密不同）
    │
    ▼
SecureRecord v2: provider + ciphertext + sm3_hash + signature + wrapped_dek + sm9_user_id
```

### 2.2 标记敏感字段

在 Schema 中将敏感字段标记为 `sensitive: true`：

```python
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "name", "field_type": "string"},
        {"name": "phone", "field_type": "string", "sensitive": True},     # 自动加密
        {"name": "id_card", "field_type": "string", "sensitive": True},   # 自动加密
        {"name": "salary", "field_type": "f64", "sensitive": True},       # 自动加密
    ],
    "relations": {}
})
```

!!! tip "sensitive 的双重作用"
    - **写入时**：字段值自动用 SM4-GCM 加密后存储。
    - **读取时**：响应中自动脱敏（如 `138****5678`），除非有解密权限。

### 2.3 密钥管理

加密密钥通过环境变量配置：

```bash
# 设置 SM4 密钥（32 字节十六进制 = 16 字节密钥）
export PKSDB_SM4_KEY="0123456789abcdef0123456789abcdef"

# 启用 Bitcask 行级 SecureRecord 封装
export PKSDB_SECURE_RECORD=1

# 启用 PAX 持久化列块 ColumnChunkSecureRecord 封装
export PKSDB_SECURE_PAX=1

# 可选：稳定 SM9 主密钥（64 字节十六进制 = 32 字节私钥种子）
export PKSDB_SM9_MASTER_KEY="00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"

# 可选：SM9 用户标识，默认 pksdb-storage
export PKSDB_SM9_USER_ID="tenant-a"
```

!!! warning "密钥安全"
    - **不要**将密钥硬编码在代码中。
    - **不要**将密钥提交到版本控制。
    - 生产环境应使用密钥管理服务（如 HashiCorp Vault、KMS）。
    - 密钥泄露后所有加密数据可被解密。

### 2.4 SecureRecord 边界

当前 SecureRecord 已形成真实读写闭环：SM3 摘要、SM2 签名验签、SM9 DEK wrap/unwrap、SM4-GCM 加解密均被 Bitcask 写入/读取路径消费。

PAX/DSQP 的列存覆盖采用独立 `ColumnChunkSecureRecord`：仅封装 `.pax` 持久化文件中的列块字节，读取时自动解封为原始 `ColumnBlock`，不改变内存列式结构，不破坏列裁剪、投影扫描和过滤扫描。

### 2.5 加密性能开销

| 指标 | 数值 | 说明 |
|:---|:---|:---|
| 每条记录开销 | 28 bytes | nonce(12) + tag(16) |
| 加密延迟 | ~1-2µs/record | SM4-128 硬件加速 |
| 对写入吞吐影响 | < 5% | 批量加密开销摊薄 |

---

## 3. 沙箱模式（Sandbox）

沙箱模式为 AI Agent 提供操作级安全控制，防止 Agent 执行未授权操作。

**源码**: `crates/pks-storage/src/sandbox.rs`

### 3.1 控制维度

| 维度 | 说明 | 示例 |
|:---|:---|:---|
| 操作白名单 | 限制 Agent 可执行的操作 | 只允许 `query`，禁止 `delete` |
| 表级权限 | 限制 Agent 可访问的表 | 只能访问 `products`，不能访问 `users` |
| QPS 限制 | 防止 Agent 滥用 | 每 Agent 每秒最多 100 次请求 |
| 行级过滤 | 自动注入数据隔离条件 | Agent 只能看到自己的数据 |

### 3.2 操作白名单

限制 AI Agent 只能执行特定操作：

```python
# 沙箱配置：只允许查询和插入，禁止更新和删除
sandbox_config = {
    "allowed_operations": ["query", "insert"],
    "denied_operations": ["delete", "update", "transact", "backup", "restore"],
    "tables": ["products", "articles"]
}

# Agent 的请求受沙箱约束
db.execute({
    "operation": "query",
    "table": "products",
    "filters": {"category": "图书"}
})
# ✅ 允许：query 在白名单中

db.execute({
    "operation": "delete",
    "table": "products",
    "filters": {"id": 1}
})
# ❌ 拒绝：delete 不在白名单中
```

### 3.3 表级权限

```python
sandbox_config = {
    "allowed_operations": ["query"],
    "tables": ["products", "articles"],  # 只能访问这两张表
    # "users", "orders", "inventory" 等表不可访问
}

# Agent 尝试访问未授权的表
db.execute({"operation": "query", "table": "users"})
# ❌ 拒绝：表 'users' 不在允许列表中
```

!!! tip "多租户隔离"
    通过表级权限 + 行级过滤，可实现多租户数据隔离。每个 Agent 只能访问自己的数据表或数据行。

### 3.4 QPS 限制

```python
sandbox_config = {
    "allowed_operations": ["query"],
    "max_qps": 100,  # 每秒最多 100 次请求
    "max_concurrent": 10  # 最大并发 10
}
```

| 资源 | 默认限制 | 说明 |
|:---|:---|:---|
| 单 Agent QPS | 100 | 防止 Agent 耗尽资源 |
| 单次查询返回行数 | 10,000 | 防止超大结果集 |
| 向量维度上限 | 4,096 | 防止 DoS |
| 批量操作行数 | 10,000 | 防止超大写入 |

---

## 4. SSRF 防护

当 AI Agent 通过 `actuate` 操作调用外部服务时，SSRF 防护防止 Agent 访问内网。

### 4.1 内网地址拦截

```python
# ❌ 被拦截的请求
db.execute({
    "operation": "actuate",
    "target": "service",
    "action": "http_request",
    "params": {"url": "http://192.168.1.1/admin"}
})
# 错误: 目标地址 '192.168.1.1' 为内网地址，已被安全策略拦截
# error_code: SSRF_BLOCKED
```

### 4.2 拦截规则

| 地址类型 | 是否拦截 | 示例 |
|:---|:---|:---|
| 内网 A 类 | ✅ 拦截 | `10.x.x.x` |
| 内网 B 类 | ✅ 拦截 | `172.16-31.x.x` |
| 内网 C 类 | ✅ 拦截 | `192.168.x.x` |
| 本地回环 | ✅ 拦截 | `127.x.x.x` / `localhost` |
| 外网地址 | ❌ 允许 | `https://api.example.com` |
| URL 重定向到内网 | ✅ 拦截 | 外网 302 → 内网 |

!!! warning "重定向攻击防护"
    SSRF 防护不仅检查初始 URL，还会跟踪重定向链。如果外网 URL 重定向到内网地址，请求会被拦截。

---

## 5. 审计日志

所有敏感操作（delete、actuate、admin）自动记录审计日志。

### 5.1 日志格式

```json
{
    "timestamp": "2026-06-13T10:30:00Z",
    "agent_id": "claude-session-abc",
    "operation": "delete",
    "table": "users",
    "filters": {"id": 42},
    "result": "success",
    "rows_affected": 1,
    "ip": "192.168.1.100",
    "trace_id": "trace-xyz-123"
}
```

### 5.2 审计覆盖范围

| 操作类型 | 是否审计 | 说明 |
|:---|:---|:---|
| `query` | ❌ | 读操作不审计（除非访问敏感字段） |
| `insert` | ❌ | 常规写入不审计 |
| `update` | ✅ | 数据修改审计 |
| `delete` | ✅ | 数据删除审计 |
| `actuate` | ✅ | 外部服务调用审计 |
| `backup`/`restore` | ✅ | 管理操作审计 |

!!! tip "trace_id 关联"
    每个请求可携带 `trace_id`，审计日志中会记录该 ID，便于分布式环境中追踪完整请求链路。

---

## 6. 敏感操作确认（Confirm Token）

破坏性操作需要二次确认，防止 AI Agent 误操作。

### 6.1 确认流程

```
第一次请求（无 confirm）
    │
    ▼
返回 confirm_required + confirm_token
    "确认删除表 temp_data？此操作不可恢复"
    │
    ▼
第二次请求（携带 confirm token）
    │
    ▼
执行操作
```

### 6.2 示例

```python
# 第一次请求：删除表
result = db.execute({
    "operation": "delete",
    "table": "temp_data",
    "filters": {}  # 删除全部
})
# 返回: {"confirm_required": True, "confirm_token": "abc123",
#        "message": "确认删除 temp_data 的全部数据？"}

# 第二次请求：携带确认令牌
result = db.execute({
    "operation": "delete",
    "table": "temp_data",
    "filters": {},
    "confirm": "abc123"
})
# 返回: {"status": "success", "rows_affected": 1000}
```

### 6.3 需要确认的操作

| 操作 | 触发条件 | 确认方式 |
|:---|:---|:---|
| `delete`（全表） | filters 为空或匹配全部 | confirm token |
| `backup` / `restore` | 总是需要 | confirm token |
| `actuate`（设备控制） | `target: "device"` | confirm token |

!!! info "幂等性保护"
    除了确认令牌，PKS-DB 还支持 `idempotency_key`（幂等键）。相同 key 的重复请求直接返回首次结果，防止网络重试导致重复操作。

---

## 7. 敏感数据脱敏

Schema 中标记 `sensitive: true` 的字段，查询响应自动脱敏：

```python
# Schema 定义
{"name": "phone", "field_type": "string", "sensitive": True}

# 插入完整数据
db.execute({"operation": "insert", "table": "users", "data": {"phone": "13812345678"}})

# 查询返回脱敏数据
result = db.execute({"operation": "query", "table": "users"})
# 返回: {"phone": "138****5678"}  ← 自动脱敏
```

| 字段类型 | 脱敏规则 | 示例 |
|:---|:---|:---|
| 手机号 | 保留前3后4 | `138****5678` |
| 身份证 | 保留前6后4 | `110101********1234` |
| 邮箱 | 保留首字符和域名 | `z****@example.com` |
| 金额 | 替换为区间 | `****` |

---

## 8. AI Agent 安全最佳实践

### 8.1 最小权限原则

```python
# ✅ 推荐：给 Agent 最小权限
sandbox_config = {
    "allowed_operations": ["query"],  # 只读
    "tables": ["products", "articles"],              # 只访问必要表
    "max_qps": 50                                    # 限制频率
}

# ❌ 危险：给 Agent 全部权限
sandbox_config = {
    "allowed_operations": ["*"],  # 允许所有操作（包括 delete）
    "tables": ["*"]               # 允许访问所有表
}
```

### 8.2 输入验证

```python
# DSQP 协议层自动验证：
# - operation 必须是合法值
# - table 必须是已注册的表
# - filters 中的字段必须存在
# - data 中的类型必须匹配（自动转换安全类型）

# 可使用 dry_run 预校验
result = db.execute({
    "operation": "query",
    "table": "users",
    "filters": {"age": {">": 20}},
    "dry_run": True  # 只验证不执行
})
```

### 8.3 选择性字段暴露

```python
# ✅ 只返回必要字段（最小暴露原则）
db.execute({
    "operation": "query",
    "table": "users",
    "select": ["id", "name"]  # 不返回 phone/email/password
})

# ❌ 返回所有字段（暴露敏感信息）
db.execute({"operation": "query", "table": "users"})
```

### 8.4 传输加密

```
所有 DSQP 通信应通过 TLS 1.2+ 加密
HTTP 模式强制 HTTPS
stdio 模式建议在受信任环境中使用
```

### 8.5 安全检查清单

!!! tip "AI Agent 安全检查清单"
    - [ ] 敏感字段标记 `sensitive: true`
    - [ ] 配置 SM4 密钥（环境变量 `PKSDB_SM4_KEY`）
    - [ ] 为每个 Agent 配置沙箱（操作白名单 + 表级权限）
    - [ ] 设置 QPS 限制（防止资源耗尽）
    - [ ] 破坏性操作启用 confirm token
    - [ ] 关键操作携带 `idempotency_key`（防重复）
    - [ ] 查询使用 `select` 限制返回字段（最小暴露）
    - [ ] `actuate` 操作配置 SSRF 防护
    - [ ] 启用审计日志记录敏感操作
    - [ ] 传输层使用 TLS 1.2+

---

## 9. 国密算法支持

除了 SM4 加密，PKS-DB 还内置了完整的国密算法套件：

**源码**: `src/crypto/`

| 算法 | 用途 | 源码位置 |
|:---|:---|:---|
| SM2 | 非对称加密/数字签名 | `crates/pks-crypto/src/crypto/sm2` |
| SM3 | 密码杂凑（哈希） | `crates/pks-crypto/src/crypto/sm3` |
| SM4 | 对称加密（GCM 模式） | `crates/pks-crypto/src/crypto/sm4/` |
| SM9 | 标识加密（IBC） | `crates/pks-crypto/src/crypto/sm9` |

!!! info "信创合规场景"
    国密算法套件使 PKS-DB 适用于政府、金融等信创合规场景。SM4-GCM 满足 GM/T 0009 标准，SM2/SM3 满足 GM/T 0003/0004 标准。

---

## 下一步

- [Schema 定义](schema.md) — `sensitive` 字段属性的配置
- [性能调优](performance.md) — 加密对性能的影响评估
- [AI Agent 记忆系统案例](../examples/ai-agent.md) — Agent 记忆中的安全考量
