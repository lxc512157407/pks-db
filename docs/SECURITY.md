# 安全政策

## 安全声明

PKS-DB 是一款面向 AI Agent 的嵌入式数据库，安全是我们的核心设计原则。我们内置了多种安全机制，包括：

- **SM4-GCM 国密加密** - 数据加密保护
- **协议层验证** - 防止 SQL 注入（零 SQL 设计）
- **表级权限控制** - 最小暴露原则
- **审计日志** - 危险操作完整记录
- **安全沙箱** - 外部调用白名单机制

---

## 报告漏洞

如果你发现了安全漏洞，请**不要**在公开的 GitHub Issue 中报告。

### 🔒 私密报告渠道

请通过以下方式私密报告：

**方式一：加密邮件（推荐）**
```
收件人：security@pks-db.io
主题：[Security Vulnerability] 简要描述

请在邮件中包含：
1. 漏洞类型（例如：缓冲区溢出、权限绕过、注入攻击等）
2. 复现步骤（完整的 PoC 代码）
3. 受影响版本
4. 你建议的修复方式（如有）
```

**方式二：GitHub Security Advisories**
- 访问：https://gitee.com/lxc.com/pks-db/security/advisories
- 点击 "New draft security advisory"
- 按照模板填写漏洞信息

### ✅ 报告内容模板

```markdown
## 漏洞摘要
[简要描述漏洞是什么]

## 复现步骤
1. [步骤 1]
2. [步骤 2]
3. [步骤 3]

## PoC 代码
```rust
// 请提供可复现的最小代码
```

## 影响范围
- 受影响版本：[例如: v0.8.0 到 v0.8.2]
- 影响组件：[例如: storage/sm4_encrypt.rs]
- 可能的攻击场景：

## 建议修复
[你建议的修复方式]
```

---

## 漏洞处理流程

### 🕐 时间承诺

| 阶段 | 目标时间 | 说明 |
|:---|:---|:---|
| **确认收到** | 24 小时内 | 邮件确认收到报告 |
| **初步评估** | 48 小时内 | 漏洞等级划分 |
| **修复开发** | 严重: 7 天 / 一般: 30 天 | 根据复杂度调整 |
| **公开披露** | 修复发布后 7 天 | 发布安全公告 |

### 📊 漏洞等级划分

| 等级 | 定义 | 示例 |
|:---|:---|:---|
| **🔴 Critical** | 远程代码执行、权限完全绕过 | 加密可被完全绕过、任意代码执行 |
| **🟠 High** | 权限提升、数据泄露 | 越权访问任意表、内存泄露敏感数据 |
| **🟡 Medium** | 普通安全问题 | 竞争条件、拒绝服务、非核心功能漏洞 |
| **🟢 Low** | 低影响问题 | 信息泄露、配置不当、日志敏感信息 |

---

## 安全公告

所有已修复的安全漏洞都会在 [Security Advisories](https://gitee.com/lxc.com/pks-db/security/advisories) 页面发布公告，包含：

- 漏洞编号（CVE ID，如适用）
- 影响版本范围
- 修复版本
- 升级指导
- 漏洞发现者（如同意公开）

---

## 支持的版本

我们只对以下版本提供安全更新：

| 版本 | 支持状态 | 说明 |
|:---|:---|:---|
| **v0.8.x** | ✅ 完全支持 | 当前稳定版本 |
| **v0.7.x** | ⚠️ 安全修复只支持严重漏洞 | |
| **< v0.7** | ❌ 不再支持 | 请尽快升级 |

---

## 安全最佳实践

### 生产环境部署

1. **始终使用 Release 版本**
   ```bash
   cargo build --release  # 不要用 dev 版本
   ```

2. **启用字段级加密**
   ```json
   {
     "table": "users",
     "encrypt_fields": ["email", "phone"],
     "operation": "insert"
   }
   ```

3. **配置表级权限白名单**
   ```toml
   [security]
   allowed_tables = ["users", "orders", "logs"]
   forbidden_operations = ["drop_table", "delete_all"]
   ```

4. **启用审计日志**
   ```toml
   [audit]
   enabled = true
   log_path = "/var/log/pks-db/audit.log"
   sensitive_operations = ["delete", "admin", "actuate"]
   ```

### 开发安全

1. **不要在代码中硬编码密钥**
   ```rust
   // ❌ 错误
   const SECRET_KEY: &str = "my-secret-key-123";

   // ✅ 正确
   let key = std::env::var("PKS_ENCRYPTION_KEY")?;
   ```

2. **敏感数据内存清零**
   ```rust
   use zeroize::Zeroize;

   let mut secret = get_secret();
   // 使用后立即清零
   secret.zeroize();
   ```

3. **输入验证**
   ```rust
   // 所有外部输入必须验证
   let table_name = validate_table_name(request.table)?;
   ```

---

## 加密算法声明

PKS-DB 使用以下经过验证的加密算法：

| 算法 | 标准 | 用途 | 实现位置 |
|:---|:---|:---|:---|
| **SM4-GCM** | GB/T 32907-2016 | 数据加密 | `src/storage/sm4_encrypt.rs` |
| **SM2** | GB/T 32918-2016 | 数字签名 | `src/crypto/sm2/` |
| **SM3** | GB/T 32905-2016 | 哈希校验 | `src/crypto/sm3/` |
| **SM9** | GB/T 38635-2020 | 标识密码 | `src/crypto/sm9/` |

所有加密实现均已通过：
- ✅ 国密标准测试向量验证
- ✅ 常量时间实现（防时序攻击）
- ✅ Dudect 时序泄露检测
- ✅ 865+ 个测试用例覆盖

---

## 安全特性路线图

### 已实现 ✅
- [x] SM4-GCM 字段级加密
- [x] 零 SQL 设计（协议层验证）
- [x] 审计日志框架
- [x] 常量时间密码学实现
- [x] Dudect 时序泄露自动化检测

### 开发中 🚧
- [ ] 透明数据加密（TDE）
- [ ] 细粒度列级权限
- [ ] 操作时间水印
- [ ] 密钥轮换机制

### 规划中 📋
- [ ] 国密二级认证
- [ ] 硬件安全模块（HSM）支持
- [ ] 联邦学习隐私计算

---

## 致谢

感谢以下安全研究员的贡献：

- [待添加]

---

## 信任 PKS-DB 的安全

如果你有任何安全相关的问题，请随时联系 security@pks-db.io。

---

*最后更新：2026 年 6 月*
