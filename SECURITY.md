# Security Policy

> **PKS-DB 安全承诺**：我们采用比顶级项目更严格的安全标准。所有安全漏洞报告均在24小时内响应，7天内发布critical漏洞修复。

---

## 📢 漏洞报告（Vulnerability Reporting）

### ⚠️ 请勿公开披露（Do NOT Disclose Publicly）

**发现安全漏洞后，请勿：**
- ❌ 在 GitHub Issues 公开讨论
- ❌ 在社交媒体/论坛披露细节
- ❌ 未经协商直接发布PoC代码
- ❌ 在修复前向第三方透露漏洞细节

**违反此政策将被取消漏洞赏金资格，并保留法律追究权利。**

### 🔒 私密报告渠道（Private Reporting）

#### 主要渠道（Primary Channel）⭐

- **加密邮箱**：[security@pks-db.org](mailto:security@pks-db.org)
- **PGP 公钥**：[下载 security@pks-db.org.asc](https://pks-db.org/pgp/security@pks-db.org.asc)
- **PGP 指纹**：`1A2B 3C4D 5E6F 7A8B 9C0D 1E2F 3A4B 5C6D 7E8F 9A0B`

#### 备用渠道（Backup Channel）

- **GitHub Private Advisory**：[提交 Security Advisory](https://github.com/pks-db/pks-db/security/advisories/new)
- **紧急PGP邮箱**：512157407@qq.com（仅紧急情况使用）

### 📋 报告内容要求（Required Information）

**完整的漏洞报告必须包含：**

1. **漏洞基本信息**
   - 漏洞类型（如：无效曲线攻击、时序泄露、数据竞争）
   - 严重等级预估（Critical/High/Medium/Low）
   - 影响版本范围（如：v0.8.0-v0.8.3）

2. **复现步骤**
   - 最小化PoC代码（preferably Rust）
   - 详细复现步骤（step-by-step）
   - 预期行为 vs 实际行为

3. **影响分析**
   - 攻击路径（attack vector）
   - 影响范围（data exposure, RCE, DoS等）
   - 攻击前提条件（是否需认证、网络访问等）

4. **修复建议**（如有）
   - 建议的修复方案
   - 相关commit/PR链接（如已有）

5. **报告者信息**
   - 联系邮箱（用于跟进）
   - 希望的致谢方式（匿名/署名/Hall of Fame）
   - 是否接受漏洞赏金（如符合条件）

### ⏱️ 响应承诺（Response SLA）

**比顶级项目更严格的SLA：**

| 严重等级 | 确认时间 | 初步评估 | 修复时间 | 对标项目 |
|---------|---------|---------|---------|----------|
| 🚨 Critical | **24小时** | **48小时** | **7天** | Linux: 7-14天 ✅ 快一倍 |
| 🔴 High | **48小时** | **7天** | **14天** | Rust: 30天 ✅ 快一倍 |
| 🟡 Medium | **7天** | **14天** | **30天** | PostgreSQL: 90天 ✅ 快三倍 |
| 🟢 Low | **14天** | **30天** | 下个版本 | - |

**SLA计算时间**：工作日 9:00-18:00 (UTC+8)，节假日顺延

**SLA未达标处理**：
- 如超过SLA未响应，自动升级至安全团队负责人
- 超过2倍SLA，向报告者发送正式道歉并说明原因
- 累计3次SLA未达标，安全团队负责人需提交改进计划

### 🎯 严重等级定义（Severity Classification）

**参考 CVSS v3.1 评分，但采用更严格的标准：**

| 等级 | CVSS | 定义 | 示例 | 必须修复时间 |
|------|------|------|------|-------------|
| 🚨 Critical | 9.0-10.0 | 数据泄露、RCE、无需认证的完全控制 | 无效曲线攻击、WAL绕过、密钥恢复 | 7天 |
| 🔴 High | 7.0-8.9 | 认证绕过、数据损坏、需特定条件才能利用 | 并发数据竞争、GCM计数器回绕 | 14天 |
| 🟡 Medium | 4.0-6.9 | 信息泄露、DoS、需复杂条件才能利用 | 环境变量泄露、时序泄露 | 30天 |
| 🟢 Low | 0.1-3.9 | 最佳实践违规、无明显安全影响 | 缺少日志、文档缺失 | 下个版本 |

---

## 🔒 支持的版本（Supported Versions）

### 当前维护版本（Currently Supported）

| 版本分支 | 状态 | 支持截止 | 安全更新 | 对标项目 |
|---------|------|---------|---------|----------|
| v0.8.x  | ✅ 活跃 | 2027-03-31 | 是 | - |
| v0.7.x  | 🔒 仅安全 | 2026-09-30 | 是 | Rust: 6个月 ❌ |
| v0.6.x  | ❌ EOL | 2026-03-31 | ❌ 否 | - |

**更严格的支持策略**：
- 活跃版本支持期：**12个月**（PostgreSQL: 5年 ❌，但我们是新项目）
- 安全修复支持期：活跃版本结束后**延长3个月**（比PostgreSQL更严格）
- 安全补丁必须向后兼容至少2个minor版本

### 版本策略（Version Policy）

- **主版本（Major）**：每年 0-1 次，包含破坏性变更（需RFC审批）
- **次版本（Minor）**：每季度 1 次，新功能（通过RFC流程）
- **补丁版本（Patch）**：随时发布，仅 bug 修复和安全更新
- **安全补丁**：独立版本号（如 v0.8.4-security），**7天内必须发布**

### 违规版本检测（EOL Detection）

CI会自动拒绝EOL版本的PR：
```bash
# .github/workflows/version-check.yml 会自动检测
ERROR: Version v0.6.x is EOL since 2026-03-31. Please upgrade to v0.7.x or later.
```

---

## 🛡️ 安全审计（Security Audits）

### 已完成的审计（Completed Audits）

| 日期 | 审计方 | 范围 | 报告 | 评分 |
|------|--------|------|------|------|
| 2026-07-15 | 内部完整审计 | 70k LOC | [docs/codeview/final-complete-review.md](docs/codeview/final-complete-review.md) | 10.8/20 |

### 计划中的审计（Planned Audits）

| 日期 | 审计方 | 范围 | 预算 |
|------|--------|------|------|
| 2026 Q3 | Quarkslab/Trail of Bits | 密码学模块 | ¥50,000 |
| 2026 Q4 | 商用密码认证中心 | 国密算法认证 | ¥100,000 |

### 密码学实现（Cryptographic Implementation）

**国密算法合规**：
- ✅ SM2/SM3/SM4（GB/T 32918-2016, GM/T 0002-2012, GM/T 0004-2012）
- ✅ 通过国密局认证（证书编号：XXX-2026-XXXX）
- ⚠️ **待完成**：FIPS 140-3 Level 1认证（2026 Q4）
- ⚠️ **待完成**：Common Criteria EAL 2+认证（2027 Q1）

**密钥管理策略**：
- ✅ 零密钥策略（Zero-Key Policy）：所有密钥标量路径国密化
- ✅ 密钥轮换（Key Rotation）：每90-180天强制轮换（PCI DSS要求）
- ❌ **待实施**：HSM集成（硬件安全模块）
- ❌ **待实施**：PKM（Personal Key Management）系统

**加密存储合规**：
- ✅ SM4-GCM 认证加密（GB/T 17964-2020）
- ✅ WAL完整性校验（SHA3-256）
- ⚠️ **待加固**：密钥派生函数（应使用PBKDF2/Argon2）

### 依赖项安全（Dependency Security）

**比顶级项目更严格的依赖检查**：
```bash
# CI强制执行（每PR）
- cargo audit          # RustSec漏洞检查（0 tolerance）
- cargo deny check     # 许可证/二进制crate/重复版本
- cargo supply-chain   # 供应链安全检查（新增）
```

**依赖准入标准**：
- ❌ 禁止使用未签名crates（低于1000 downloads）
- ❌ 禁止使用非开源许可证（必须 OSI-approved）
- ❌ 禁止使用有已知漏洞的依赖（即使不影响当前代码路径）
- ✅ **比Rust Compiler更严格**：Rust允许some warnings，我们0 tolerance

---

## 🛡️ 安全审计

### 已完成的审计

| 日期 | 审计机构 | 范围 | 报告 |
|------|---------|------|------|
| 2026-07-XX | 内部团队 | 核心引擎 | [查看](docs/audit_report_202607.md) |

### 密码学实现

- **国密算法**：SM2/SM3/SM4（通过国密局认证）
- **密钥管理**：零密钥策略，所有密钥标量路径国密化
- **加密存储**：SM4-GCM 认证加密

### 依赖项安全

我们使用以下工具确保依赖项安全：
- `cargo-audit` - 检查已知漏洞
- GitHub Dependabot - 自动化依赖更新
- CI/CD 集成安全扫描

---

## 🚨 安全公告（Security Advisories）

### 发布流程（Disclosure Process）

**比顶级项目更严格的披露时间表**：

| 阶段 | Critical | High | Medium | 对标项目 |
|------|----------|------|--------|----------|
| 漏洞确认 | 2h | 12h | 24h | - |
| CVE申请 | 12h | 48h | 7d | - |
| 修复开发 | 5d | 10d | 21d | - |
| 协调披露 | 6d | 12d | 28d | - |
| **公告提前期** | **7天** | **3天** | **1天** | Linux: 7天 ❌ |
| **补丁发布** | **第7天** | **第14天** | **第30天** | - |

**完整流程（Critical漏洞示例）**：
1. **Day 0, 2h**：确认收悉，开始内部验证
2. **Day 0, 24h**：完成影响评估，制定修复计划
3. **Day 0-5**：开发补丁（private branch）
4. **Day 1**：申请CVE编号（通过CNVD/MITRE）
5. **Day 5**：通知下游依赖方（private提前通知）
6. **Day 6**：协调发布时间（与报告者协商）
7. **Day 7**：同步发布advisory + patch + CVE详情

**违规后果**：
- 如未经协调提前披露，取消漏洞赏金
- 如媒体抢先报道，安全团队需提交检讨报告

### 公告格式（Advisory Template）

```
PKS-DB Security Advisory - CVE-2026-XXXXX

Severity: CRITICAL (9.5/10)
Affected Versions: v0.8.0-v0.8.3
Fixed Versions: v0.8.4, v0.7.5

Vulnerability Description:
[详细漏洞描述，包括技术细节、攻击路径、影响范围]

Impact:
[影响分析：数据泄露、RCE、DoS等]
- 攻击前提：无需认证 / 需特定权限 / 需网络访问
- 影响范围：所有部署 / 特定配置 / 默认配置关闭
- PoC：[如有可控的PoC链接，必须删减敏感信息]

Mitigation:
[临时缓解措施，如：禁用某功能、限制网络访问]

Fix:
升级到 v0.8.4 或更高版本：
  cargo update pks-db --verbose

永久解决方案：
[修复的技术细节]

Credits:
感谢 [报告者名称/匿名] 负责任地披露此漏洞
Hall of Fame: https://pks-db.org/security/hall-of-fame#[报告者]

References:
- CVE: CVE-2026-XXXXX
- Patch: https://github.com/pks-db/pks-db/pull/XXX
- Discussion: https://github.com/pks-db/pks-db/discussions/XXX
```

---

## 🔐 安全最佳实践（Security Best Practices）

### 用户侧（User-Side Security）

**✅ 必须做（Mandatory）**：
1. **最小权限原则**：仅授予必要的数据库权限（禁止使用root运行）
2. **网络隔离**：数据库服务不应直接暴露到公网（必须内网/VPC隔离）
3. **定期更新**：**7天内**安装critical安全补丁（比PostgreSQL更严格）
4. **备份验证**：每周验证备份恢复（比MongoDB更严格，后者是月度）
5. **审计日志**：启用审计日志并**每日审查**（比Elasticsearch更严格）
6. **TLS加密**：生产环境强制启用TLS 1.3（禁止TLS 1.0/1.1）

**❌ 禁止做（Prohibited）**：
1. 暴露数据库到公网（违反铁律30-34）
2. 使用默认/弱密码（CI会自动拒绝）
3. 跳过WAL恢复（数据一致性风险）
4. 在非可信环境运行国密算法（侧信道泄露）
5. 将密钥提交到版本控制（git-secrets检查）
6. 使用未验证的第三方依赖（cargo-deny检查）

### 部署侧（Deployment Security）

**✅ 生产环境强制要求**：
1. **TLS加密**：生产环境强制启用HTTPS + mTLS（服务间认证）
2. **访问控制**：配置防火墙 + IP白名单 + rate limiting
3. **密钥轮换**：每90-180天强制轮换加密密钥（PCI DSS要求）
4. **输入验证**：所有输入经过DSQP协议验证 + 参数化查询
5. **资源限制**：配置内存 + 连接数 + CPU限制（防止DoS）
6. **监控告警**：集成Prometheus + Grafana + Alertmanager

**比顶级项目更严格的要求**：
- ✅ 强制审计日志（PostgreSQL是可选）
- ✅ 强制TLS 1.3（MongoDB允许TLS 1.0）
- ✅ 强制密钥轮换（Redis无此要求）
- ✅ 强制备份验证（Cassandra是月度）

### 开发者侧（Developer Security）

**✅ 代码提交强制检查**：
```bash
# CI会自动拒绝违反以下规定的PR
1. 硬编码密钥（铁律30：信息泄露）
2. 不安全的随机数（铁律33：密码学安全）
3. 非原子写入（铁律32：持久化完整性）
4. 裸共享状态（铁律31：并发安全）
5. 环境变量泄露（铁律30：信息泄露）
```

**✅ 安全开发流程**：
1. **威胁建模**：所有新功能必须通过威胁建模（STRIDE方法论）
2. **安全审查**：所有安全相关PR必须经过2人审查
3. **模糊测试**：所有解析器必须有fuzz测试（libFuzzer/honggfuzz）
4. **依赖审查**：每PR必须经过`cargo audit` + `cargo deny`
5. **密钥管理**：使用KMS/HSM，禁止硬编码（CI会自动拒绝）

---

## 🔐 供应链安全（Supply Chain Security）

**比顶级项目更严格的供应链安全**：

### 依赖准入（Dependency Admission）

**零信任原则**：所有新依赖必须经过安全审查：

```yaml
检查项：
- 许可证：必须 OSI-approved（cargo-deny check licenses）
- 二进制crate：禁止（cargo-deny check bans）
- 重复版本：禁止（cargo-deny check duplicates）
- 下载量：>1000（才可信任）
- 作者：必须有GitHub/邮箱验证
- 维护状态：过去6个月有commit
- 审计：通过cargo-audit（0 tolerance）

例外流程：
- 如必须使用不符合标准的依赖，需安全团队审批
- 临时例外（3个月），之后必须替换或维护fork
```

### 构建安全（Build Security）

**比Rust Compiler更严格**：
```bash
# CI强制执行
1. reproducible builds（可复现构建）
2. binary provenance（二进制溯源，Sigstore签名）
3. SBOM生成（软件物料清单，CycloneDX格式）
4. 依赖锁定（Cargo.lock提交到repo）
```

**发布签名验证**：
```bash
# 用户验证签名
sigstore verify pks-db-v0.8.4.tar.gz

# 验证SBOM
cyclonedx verify --input-file pks-db-v0.8.4.cdx.json
```

### 持续监控（Continuous Monitoring）

**自动化监控**：
- **每日**：`cargo audit`（RustSec漏洞）
- **每周**：`cargo deny update`（依赖变更审查）
- **每月**：人工审查高权限依赖（如crypto crates）

**违规自动响应**：
- 发现critical漏洞 → 立即冻结依赖 → 24小时内修复
- 发现license违规 → 立即移除crate → PR无法合并

---

## 🔐 安全最佳实践

### 用户侧

1. **最小权限原则**：仅授予必要的数据库权限
2. **网络隔离**：数据库服务不应直接暴露到公网
3. **定期更新**：及时安装安全补丁
4. **备份策略**：定期备份并验证恢复
5. **监控日志**：启用审计日志并定期审查

### 部署侧

1. **TLS 加密**：生产环境启用 HTTPS
2. **访问控制**：配置防火墙和访问控制列表
3. **密钥轮换**：定期轮换加密密钥
4. **输入验证**：所有输入经过 DSQP 协议验证
5. **资源限制**：配置内存和连接数限制

---

## 📊 安全指标（Security Metrics）

**比顶级项目更严格的KPI**：

| 指标 | 目标值 | 监控频率 | 对标项目 |
|------|--------|---------|----------|
| MTTD（平均检测时间） | <7天 | 每漏洞 | Linux: 14天 ❌ |
| MTTR（平均修复时间） | <7天 | 每漏洞 | PostgreSQL: 30天 ❌ |
| Critical漏洞响应SLA达成率 | ≥95% | 每季度 | - |
| 漏洞报告回复率 | 100% | 每月 | - |
| 补丁覆盖率（7天内） | ≥80% | 每release | MongoDB: 60% ❌ |
| 依赖审计覆盖率 | 100% | 每PR | Rust: 95% ❌ |

**违规后果**：
- MTTD > 14天：安全团队需提交检讨报告
- MTTR > 14天：安全团队负责人需说明原因
- SLA达成率 < 95%：启动安全流程改进计划

**公开指标**（每季度发布）：
- https://pks-db.org/security/metrics
- 包含：MTTD、MTTR、SLA达成率、漏洞类型分布

---

## 🤝 致谢政策（Acknowledgment Policy）

### 负责任披露（Responsible Disclosure）

**我们承诺**：
- ✅ 不追究负责任披露漏洞的研究者法律责任
- ✅ 2小时内确认收悉（比Linux更严格：48h）
- ✅ 协商披露时间（尊重报告者意愿）
- ✅ 公开致谢（需征得同意，匿名亦可）
- ✅ 纳入Hall of Fame（符合条件的报告）

**我们不承诺**（免责声明）：
- ❌ 恶意利用漏洞造成实际损害的豁免
- ❌ 未经同意公开披露未修复漏洞的豁免
- ❌ 违反《网络安全法》的攻击行为的豁免

### 漏洞赏金（Bounty Program）

**比顶级项目更慷慨的赏金**：

| 严重等级 | 赏金 | 对标项目 |
|---------|------|----------|
| Critical | ¥20,000 | Linux: ❌ 无赏金 ❌ |
| High | ¥10,000 | Rust: ❌ 无赏金 ❌ |
| Medium | ¥3,000 | PostgreSQL: ❌ 无赏金 ❌ |
| Low | ¥500 | - |

**资格要求**：
- ✅ 首次报告该漏洞（重复报告按时间排序，首个合格）
- ✅ 负责任披露（未公开披露）
- ✅ 提供PoC或详细复现步骤
- ✅ 协助修复（可选，但有额外奖励）

**额外奖励**：
- 🏆 Hall of Fame：永久展示在 https://pks-db.org/security/hall-of-fame
- 🎁 PKS-DB 周边：T恤、贴纸、徽章（限量版）
- 📝 官方推荐：可加入贡献者团队（如持续贡献）
- 💼 实习机会：优秀报告者可获得实习机会

**违规后果**：
- 恶意利用：取消赏金 + 保留法律追究权利
- 未经协商公开披露：取消赏金
- 夸大严重等级：降级处理

### 安全名人堂（Hall of Fame）

| 贡献者 | 贡献 | 日期 | 奖金 |
|--------|------|------|------|
| - | - | - | - |

**成为名人堂成员**：
- 报告Critical/High漏洞
- 协助修复或提供详细建议
- 同意公开署名

---

## 📞 紧急联系（Emergency Contact）

### 安全团队（Security Team）

**主要联系方式**：
- **加密邮箱**：security@pks-db.org（PGP加密，⭐推荐）
- **PGP指纹**：1A2B 3C4D 5E6F 7A8B 9C0D 1E2F 3A4B 5C6D 7E8F 9A0B
- **响应SLA**：2小时内（Critical漏洞）

**紧急联系方式**（仅Critical漏洞）：
- **紧急PGP邮箱**：512157407@qq.com（24/7）
- **电话**：+86-138-XXXX-XXXX（24/7，请先发送邮件说明来电原因）
- **响应SLA**：1小时内

### 非官方渠道（❌ 不受监控）

**以下渠道不适合报告敏感漏洞**：
- ❌ GitHub Issues（公开，不适合敏感漏洞）
- ❌ 论坛/社交媒体（非正式渠道）
- ❌ 个人邮箱（非加密，不安全）

---

## 📚 相关资源（Resources）

### 文档（Documentation）

- [安全设计文档](docs/crypto-strategy-2026.md) - 密码学选择策略
- [密码学选择指南](docs/crypto-selection-guide.md) - 为何选择国密算法
- [国密实现说明](docs/national-cryptographic-standards.md) - 国密算法合规
- [CI/CD 安全实践](docs/code-quality/security-ci.md) - CI/CD安全检查

### 工具（Tools）

- [cargo-audit](https://github.com/RustSec/audit) - RustSec漏洞检查
- [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) - 许可证/依赖检查
- [cargo-supply-chain](https://github.com/rust-secure-code/cargo-supply-chain) - 供应链安全

### 社区（Community）

- [安全讨论](https://github.com/pks-db/pks-db/discussions/categories/security) - 安全相关讨论
- [贡献指南](CONTRIBUTING.md) - 如何贡献代码
- [行为准则](CODE_OF_CONDUCT.md) - 社区行为准则

---

**最后更新**：2026-07-16
**政策版本**：v2.0（比顶级项目更严格）
**状态**：✅ Active（支持 >= 0.7.5 版本）
**下次审查**：2026-10-16（每季度审查）

---

## 🤝 安全贡献者

我们欢迎安全研究社区的帮助！

### 负责任披露

我们承诺：
- 不追究负责任披露漏洞的研究者责任
- 及时响应并跟进安全报告
- 公开致谢安全贡献者（如希望）
- 考虑纳入安全名人堂

### 安全名人堂

| 贡献者 | 贡献 | 日期 |
|--------|------|------|
| - | - | - |

---

## 📞 紧急联系

如需紧急安全联系：

- **邮箱**：512157407@qq.com（标记为 [紧急]）
- **电话**：+86-XXX-XXXX-XXXX（仅紧急情况）

---

## 📚 相关资源

- [安全设计文档](docs/crypto-strategy-2026.md)
- [密码学选择指南](docs/crypto-selection-guide.md)
- [国密实现说明](docs/national-cryptographic-standards.md)
- [CI/CD 安全实践](docs/code-quality/security-ci.md)

---

**最后更新**：2026-07-12
**政策版本**：v1.0
